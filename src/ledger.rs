//! Ledger adapter: the only place that knows the rex-ledger on-disk format.
//!
//! Versioned interface, defined in docs/LEDGER-SCHEMA.md. The real sibling
//! (rex-ledger, docs/DESIGN.md and hooks/ledger.sh) writes
//! `<dir>/commands/YYYY-MM-DD.jsonl` with `ts` in epoch milliseconds; this
//! adapter reads that layout, plus the top-level files our own fixtures use.
//! Reading a REAL ledger produced by a running hook is still UNTESTED: only a
//! line copied from the sibling's docs is in `tests/fixtures/ledger_real.jsonl`.

use crate::history::{CACHE_RACY_WINDOW, Entry, FileStamp, MAX_CACHED_FILES, Source, regular_file_stamp};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

/// Highest `v` this adapter understands. Records with a larger `v` are skipped
/// and counted, never guessed at.
pub const SUPPORTED_SCHEMA: u32 = 1;

#[derive(Deserialize)]
struct Record<'a> {
    v: Option<u32>,
    #[serde(borrow)]
    kind: Option<Cow<'a, str>>,
    ts: Option<f64>,
    // `command` / `rex_block` are spellings seen in an early probe of the ledger hook
    // output; accepted as aliases.
    #[serde(borrow, alias = "command")]
    cmd: Option<Cow<'a, str>>,
    #[serde(borrow)]
    cwd: Option<Cow<'a, str>>,
    /// The hook cut `cmd` to fit its line limit.
    #[serde(default)]
    trunc: bool,
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Entry(Entry),
    /// Valid JSON but not something we show (other kind, empty command).
    Ignored,
    /// Newer schema version than SUPPORTED_SCHEMA.
    TooNew,
    /// Only the start of the command was logged. Recalling it could run half a command.
    Truncated,
    Invalid,
}

/// Epoch milliseconds above this are certainly not seconds (1e11 s is year
/// 5138; 1e11 ms is 1973). The real ledger writes ms, our older fixtures s.
const MS_THRESHOLD: f64 = 1e11;

/// Unix seconds from a `ts` that may be seconds or milliseconds.
pub fn normalize_ts(ts: f64) -> f64 {
    if ts > MS_THRESHOLD { ts / 1000.0 } else { ts }
}

pub fn parse_line(line: &[u8]) -> Parsed {
    let Ok(r) = serde_json::from_slice::<Record<'_>>(line) else { return Parsed::Invalid };
    if r.v.unwrap_or(1) > SUPPORTED_SCHEMA {
        return Parsed::TooNew;
    }
    // A record without `kind` is treated as a command record.
    if !matches!(r.kind.as_deref(), None | Some("command")) {
        return Parsed::Ignored;
    }
    if r.trunc {
        return Parsed::Truncated;
    }
    match r.cmd.filter(|c| !c.trim().is_empty()) {
        Some(text) => Parsed::Entry(Entry {
            text: text.into_owned(),
            ts: r.ts.filter(|t| t.is_finite()).map(normalize_ts),
            cwd: r.cwd.map(Cow::into_owned),
            source: Source::Ledger,
        }),
        None => Parsed::Ignored,
    }
}

#[derive(Debug, Default, Clone)]
pub struct LedgerRead {
    pub entries: Vec<Entry>,
    pub skipped: usize,
}

/// Takes bytes so that one non-UTF-8 line is skipped alone, not with its whole file.
pub fn parse_text(text: &[u8], out: &mut LedgerRead) {
    for line in text.split(|&b| b == b'\n').filter(|l| !l.trim_ascii().is_empty()) {
        match parse_line(line) {
            Parsed::Entry(e) => out.entries.push(e),
            Parsed::Ignored => {}
            Parsed::TooNew | Parsed::Truncated | Parsed::Invalid => out.skipped += 1,
        }
    }
}

#[derive(Debug, Default)]
struct LedgerCache {
    files: HashMap<PathBuf, (FileStamp, LedgerRead)>,
    #[cfg(test)]
    hits: usize,
}

fn global_ledger_cache() -> &'static Mutex<LedgerCache> {
    static CACHE: OnceLock<Mutex<LedgerCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(LedgerCache::default()))
}

fn read_jsonl_files(dir: &Path, out: &mut LedgerRead, cache: &mut LedgerCache, racy_window: Duration) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    files.sort();
    let now = SystemTime::now();
    for f in files {
        // A directory, FIFO or dangling link named `*.jsonl` is not a ledger
        // file; opening a FIFO would wait for a writer that may never come.
        let Some(stamp) = regular_file_stamp(&f) else {
            cache.files.remove(&f);
            continue;
        };
        if stamp.is_clean(now, racy_window)
            && let Some((cached_stamp, cached)) = cache.files.get(&f)
            && *cached_stamp == stamp
        {
            #[cfg(test)]
            {
                cache.hits += 1;
            }
            out.entries.extend(cached.entries.iter().cloned());
            out.skipped += cached.skipped;
            continue;
        }
        match std::fs::read(&f) {
            Ok(text) => {
                let mut parsed = LedgerRead::default();
                parse_text(&text, &mut parsed);
                out.entries.extend(parsed.entries.iter().cloned());
                out.skipped += parsed.skipped;
                if cache.files.len() >= MAX_CACHED_FILES && !cache.files.contains_key(&f) {
                    cache.files.clear();
                }
                cache.files.insert(f, (stamp, parsed));
            }
            // A ledger file that cannot be read is counted, not silently missing.
            Err(_) => {
                cache.files.remove(&f);
                out.skipped += 1;
            }
        }
    }
}

/// The directories whose `*.jsonl` files hold command records: the real
/// ledger's `<dir>/commands/`, then `<dir>` itself (older flat layout).
pub fn command_dirs(dir: &Path) -> [std::path::PathBuf; 2] {
    [dir.join("commands"), dir.to_path_buf()]
}

fn read_dir_with_cache(dir: &Path, cache: &mut LedgerCache, racy_window: Duration) -> LedgerRead {
    let mut out = LedgerRead::default();
    for d in command_dirs(dir) {
        read_jsonl_files(&d, &mut out, cache, racy_window);
    }
    out
}

/// Read command records from `<dir>/commands/*.jsonl` and `<dir>/*.jsonl`.
/// A missing directory is not an error: the ledger plugin may not be installed.
/// `snippets/` is never read.
pub fn read_dir(dir: &Path) -> LedgerRead {
    let mut cache = global_ledger_cache().lock().unwrap_or_else(PoisonError::into_inner);
    read_dir_with_cache(dir, &mut cache, CACHE_RACY_WINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_parses_commands_and_counts_skips() {
        let mut out = LedgerRead::default();
        parse_text(include_bytes!("../tests/fixtures/ledger.jsonl"), &mut out);
        let cmds: Vec<_> = out.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(cmds, ["cargo test", "git status", "echo old-alias", "fix the flaky test\nthen rerun it"]);
        // one v:2 record + one garbage line
        assert_eq!(out.skipped, 2);
        assert_eq!(out.entries[0].cwd.as_deref(), Some("/home/u/Code/demo"));
    }

    #[test]
    fn real_ledger_line_has_ms_ts_and_snippets_are_ignored() {
        let mut out = LedgerRead::default();
        parse_text(include_bytes!("../tests/fixtures/ledger_real.jsonl"), &mut out);
        assert_eq!(out.skipped, 0);
        assert_eq!(out.entries.len(), 1, "the snippet record is not a command");
        let e = &out.entries[0];
        assert_eq!(e.text, "sleep 1; cd /var/tmp");
        assert_eq!(e.cwd.as_deref(), Some("/var/tmp"));
        assert_eq!(e.ts, Some(1795499300.562));
    }

    #[test]
    fn seconds_and_milliseconds_normalise_to_seconds() {
        assert_eq!(normalize_ts(1795499300.5), 1795499300.5);
        assert_eq!(normalize_ts(1795499300562.0), 1795499300.562);
    }

    #[test]
    fn reads_commands_subdir_and_top_level_but_not_snippets() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        for sub in ["commands", "snippets"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let real = include_str!("../tests/fixtures/ledger_real.jsonl");
        std::fs::write(dir.path().join("commands/2026-11-24.jsonl"), real).unwrap();
        std::fs::write(dir.path().join("snippets/2026-11-24.jsonl"), r#"{"v":1,"cmd":"from snippets dir"}"#).unwrap();
        std::fs::write(dir.path().join("flat.jsonl"), r#"{"v":1,"cmd":"flat","ts":1795499000}"#).unwrap();
        let got = read_dir(dir.path());
        let cmds: Vec<_> = got.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(cmds, ["sleep 1; cd /var/tmp", "flat"]);
    }

    #[test]
    fn kindless_record_is_a_command_and_other_kinds_are_ignored() {
        assert!(matches!(parse_line(br#"{"cmd":"ls"}"#), Parsed::Entry(_)));
        assert_eq!(parse_line(br#"{"kind":"process_changed","name":"bash"}"#), Parsed::Ignored);
        assert_eq!(parse_line(br#"{"kind":"command","cmd":"  "}"#), Parsed::Ignored);
    }

    #[test]
    fn truncated_and_non_utf8_records_are_skipped_and_counted_alone() {
        let mut out = LedgerRead::default();
        parse_text(
            b"{\"cmd\":\"one\",\"trunc\":false}\n{\"cmd\":\"bad \xff\"}\n{\"cmd\":\"rm -rf /a\",\"trunc\":true}\n{\"cmd\":\"two\"}\n",
            &mut out,
        );
        let cmds: Vec<_> = out.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(cmds, ["one", "two"]);
        assert_eq!(out.skipped, 2);
    }

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn odd_directory_entries_neither_block_nor_hide_the_real_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let commands = dir.path().join("commands");
        std::fs::create_dir_all(&commands).unwrap();
        std::fs::write(commands.join("a.jsonl"), "{\"cmd\":\"from-a\",\"ts\":1}\n").unwrap();
        let fifo = commands.join("b.jsonl");
        let have_fifo = std::process::Command::new("mkfifo").arg(&fifo).status().is_ok_and(|s| s.success());
        std::fs::create_dir(commands.join("c.jsonl")).unwrap();
        std::os::unix::fs::symlink(commands.join("gone"), commands.join("d.jsonl")).unwrap();
        let elsewhere = dir.path().join("elsewhere.txt");
        std::fs::write(&elsewhere, "{\"cmd\":\"from-symlink\",\"ts\":2}\n").unwrap();
        std::os::unix::fs::symlink(&elsewhere, commands.join("e.jsonl")).unwrap();
        let locked = commands.join("f.jsonl");
        std::fs::write(&locked, "{\"cmd\":\"from-locked\",\"ts\":3}\n").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let locked_is_unreadable = std::fs::read(&locked).is_err(); // not so for root
        std::fs::write(commands.join("g.jsonl"), "{\"cmd\":\"from-g\",\"ts\":4}\n").unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let root = dir.path().to_path_buf();
        std::thread::spawn(move || tx.send(read_dir(&root)));
        let got = match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(got) => got,
            Err(_) => {
                // A writer end gives the stuck reader its end of file.
                let _ = std::fs::OpenOptions::new().write(true).open(&fifo);
                panic!("read_dir blocked on a FIFO named like a ledger file");
            }
        };
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cmds: Vec<_> = got.entries.iter().map(|e| e.text.as_str()).collect();
        if locked_is_unreadable {
            assert_eq!(cmds, ["from-a", "from-symlink", "from-g"]);
            assert_eq!(got.skipped, 1, "a ledger file that cannot be read is counted, not silently missing");
        } else {
            assert_eq!(cmds, ["from-a", "from-symlink", "from-locked", "from-g"]);
        }
        assert!(have_fifo || !fifo.exists());
    }

    #[test]
    fn hostile_lines_are_skipped_without_taking_the_reader_down() {
        let deep = format!("{{\"cmd\":\"deep\",\"x\":{}{}}}", "[".repeat(100_000), "]".repeat(100_000));
        let huge = format!("{{\"cmd\":\"{}\"}}", "y".repeat(8 << 20));
        let text = [
            "\u{feff}{\"cmd\":\"after-bom\"}",
            "{\"cmd\":\"crlf\",\"ts\":1}\r",
            &deep,
            &huge,
            "{\"cmd\":\"lone \\ud83d surrogate\"}",
            "{\"cmd\":\"nul \\u0000 inside\"}",
            "{\"cmd\":\"dup\",\"cmd\":\"dup\"}",
            "{\"cmd\":\"neg-v\",\"v\":-1}",
            "{\"cmd\":\"str-ts\",\"ts\":\"1795498210\"}",
            "{\"cmd\":\"big-ts\",\"ts\":1e999}",
            "{\"cmd\":[\"not\",\"a\",\"string\"]}",
            "[]",
            "null",
            "{\"cmd\":\"torn",
            "{\"cmd\":\"last\"}",
        ]
        .join("\n");
        let mut out = LedgerRead::default();
        parse_text(text.as_bytes(), &mut out);
        let cmds: Vec<_> =
            out.entries.iter().map(|e| if e.text.len() > 40 { "<huge>" } else { e.text.as_str() }).collect();
        assert_eq!(cmds, ["crlf", "deep", "<huge>", "nul \0 inside", "last"]);
        assert_eq!(out.entries.len() + out.skipped, 15, "every other line is counted as skipped");
    }

    #[test]
    fn a_reader_racing_the_hook_never_sees_part_of_a_command() {
        use std::io::Write;
        let dir = tmp();
        let commands = dir.path().join("commands");
        std::fs::create_dir_all(&commands).unwrap();
        let file = commands.join("2026-12-25.jsonl");
        let cmd = |i: usize| format!("echo {i} {}", "\u{e9}z ".repeat(i % 700));
        const N: usize = 1500;
        let writer = {
            let file = file.clone();
            std::thread::spawn(move || {
                for i in 0..N {
                    // The hook's way: open, one `printf '%s\n' >>file`, close.
                    let line = format!(
                        "{}\n",
                        serde_json::json!({"v":1,"kind":"command","ts":1798194531000u64 + i as u64,"cmd":cmd(i),"trunc":false})
                    );
                    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&file).unwrap();
                    f.write_all(line.as_bytes()).unwrap();
                }
            })
        };
        let mut seen = 0;
        while !writer.is_finished() {
            let got = read_dir(dir.path());
            assert!(got.skipped <= 1, "at most the line being written is unreadable");
            for (i, e) in got.entries.iter().enumerate() {
                assert_eq!(e.text, cmd(i), "a record is whole or absent");
            }
            seen = seen.max(got.entries.len());
        }
        writer.join().unwrap();
        let got = read_dir(dir.path());
        assert_eq!((got.entries.len(), got.skipped), (N, 0));
        assert!(seen <= N);
    }

    /// Reads a ledger written by the sibling's real hook in a real interactive
    /// bash. Runs only when `REX_LEDGER_HOOK` names `rex-ledger/hooks/ledger.sh`.
    #[cfg(unix)]
    #[test]
    fn ledger_written_by_the_real_hook_is_read() {
        use std::io::Write;
        let Some(hook) = std::env::var_os("REX_LEDGER_HOOK").filter(|h| Path::new(h).is_file()) else {
            eprintln!("skipped: set REX_LEDGER_HOOK to rex-ledger's hooks/ledger.sh");
            return;
        };
        let dir = tmp();
        let (home, led, rc) = (dir.path().join("home"), dir.path().join("led"), dir.path().join("rc"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(&rc, format!("source {}\n", shlex::try_quote(&hook.to_string_lossy()).unwrap())).unwrap();
        let long = format!("printf %s {} >/dev/null", "x".repeat(3000));
        let script = [
            "echo plain",
            r#"echo "quo\"te" 'single' \\ back"#,
            "echo h\u{e9}llo \u{2014} \u{1f389}",
            "printf 'a\\tb\\n' | cat",
            &long,
            "cd /",
            "true",
            "exit",
        ]
        .join("\n");
        let mut bash = std::process::Command::new("bash")
            .arg("--rcfile")
            .arg(&rc)
            .arg("-i")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "dumb")
            .env("LANG", "C.UTF-8")
            .env("REX_LEDGER_DIR", &led)
            .current_dir(dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        bash.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        bash.wait().unwrap();
        let got = read_dir(&led);
        let cmds: Vec<_> = got.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(
            cmds,
            [
                "echo plain",
                r#"echo "quo\"te" 'single' \\ back"#,
                "echo h\u{e9}llo \u{2014} \u{1f389}",
                "printf 'a\\tb\\n' | cat",
                "cd /",
                "true",
            ]
        );
        assert_eq!(got.skipped, 1, "the 3000-byte command was cut by the hook and is not offered");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        for e in &got.entries {
            assert!((now - e.ts.unwrap()).abs() < 3600.0, "ms timestamps read as seconds: {:?}", e.ts);
        }
        assert_eq!(got.entries[0].cwd.as_deref(), dir.path().canonicalize().unwrap().to_str());
        assert_eq!(got.entries[4].cwd.as_deref(), Some("/"), "cwd is where the command left the shell");
    }

    #[test]
    fn missing_dir_is_empty() {
        assert!(read_dir(Path::new("/nonexistent/rex-ledger")).entries.is_empty());
    }

    #[test]
    fn ledger_cache_reuses_unchanged_daily_files_and_reloads_modified() {
        use std::io::Write;
        let dir = tmp();
        let commands = dir.path().join("commands");
        std::fs::create_dir_all(&commands).unwrap();
        let old = commands.join("2026-12-01.jsonl");
        let today = commands.join("2026-12-02.jsonl");
        std::fs::write(&old, "{\"v\":1,\"kind\":\"command\",\"cmd\":\"old-cmd\",\"ts\":10}\nnot-json\n").unwrap();
        std::fs::write(&today, "{\"v\":1,\"kind\":\"command\",\"cmd\":\"today-1\",\"ts\":20}\n").unwrap();

        let mut cache = LedgerCache::default();
        let r1 = read_dir_with_cache(dir.path(), &mut cache, Duration::ZERO);
        assert_eq!(cache.hits, 0);
        assert_eq!(r1.entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["old-cmd", "today-1"]);
        assert_eq!(r1.skipped, 1);

        let r2 = read_dir_with_cache(dir.path(), &mut cache, Duration::ZERO);
        assert_eq!(cache.hits, 2);
        assert_eq!(r2.entries, r1.entries);
        assert_eq!(r2.skipped, 1);

        let mut f = std::fs::OpenOptions::new().append(true).open(&today).unwrap();
        writeln!(f, "{{\"v\":1,\"kind\":\"command\",\"cmd\":\"today-2\",\"ts\":30}}").unwrap();
        drop(f);

        let r3 = read_dir_with_cache(dir.path(), &mut cache, Duration::ZERO);
        assert_eq!(cache.hits, 3, "only the unchanged older file stayed cached");
        assert_eq!(r3.entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["old-cmd", "today-1", "today-2"]);
        assert_eq!(r3.skipped, 1);
    }
}
