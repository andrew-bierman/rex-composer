//! History sources, merge, and fuzzy search.
//!
//! Sources, newest information first:
//!  1. the composer's own submissions (JSONL in the plugin data dir), because
//!     shell history files never see prompts sent to agents;
//!  2. the rex-ledger command records (via `ledger.rs`);
//!  3. shell history files: bash, zsh (extended format) and fish.
//!
//! Fuzzy matching uses `nucleo-matcher` (the matcher behind helix's pickers).

use crate::ledger;
use crate::target::Kind;
use directories::{BaseDirs, ProjectDirs};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Composer,
    Ledger,
    Shell,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub text: String,
    /// Unix seconds, when the source records one.
    pub ts: Option<f64>,
    pub cwd: Option<String>,
    pub source: Source,
}

// ---- shell history file formats -------------------------------------------

/// bash: one command per line; with HISTTIMEFORMAT, a `#<unix ts>` line
/// precedes each command. Multi-line commands are stored split by bash.
pub fn parse_bash(text: &str) -> Vec<Entry> {
    let mut ts = None;
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(n) = line.strip_prefix('#').and_then(|r| r.parse::<f64>().ok()) {
            ts = Some(n);
        } else if !line.trim().is_empty() {
            out.push(Entry { text: line.to_string(), ts: ts.take(), cwd: None, source: Source::Shell });
        }
    }
    out
}

/// zsh: `: <ts>:<duration>;<cmd>` (EXTENDED_HISTORY) or a bare line. A line
/// ending in a backslash continues on the next one (a multi-line command).
pub fn parse_zsh(text: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut continuing = false;
    for line in text.lines() {
        if continuing {
            let last = out.last_mut().expect("continuation has a head");
            let body = line.strip_suffix('\\');
            last.text.push('\n');
            last.text.push_str(body.unwrap_or(line));
            continuing = body.is_some();
            continue;
        }
        let (ts, cmd) = match line.strip_prefix(": ").and_then(|r| r.split_once(';')) {
            Some((meta, cmd)) => (meta.split(':').next().and_then(|t| t.trim().parse().ok()), cmd),
            None => (None, line),
        };
        if cmd.trim().is_empty() {
            continue;
        }
        continuing = cmd.ends_with('\\');
        let text = cmd.strip_suffix('\\').unwrap_or(cmd).to_string();
        out.push(Entry { text, ts, cwd: None, source: Source::Shell });
    }
    out
}

/// fish: a YAML-like list of `- cmd: ...` with `  when: <ts>`. In `cmd`,
/// `\n` is a newline and `\\` a backslash.
pub fn parse_fish(text: &str) -> Vec<Entry> {
    fn unescape(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        }
        out
    }
    let mut out: Vec<Entry> = Vec::new();
    for line in text.lines() {
        if let Some(c) = line.strip_prefix("- cmd: ") {
            out.push(Entry { text: unescape(c), ts: None, cwd: None, source: Source::Shell });
        } else if let (Some(w), Some(last)) = (line.strip_prefix("  when: "), out.last_mut()) {
            last.ts = w.trim().parse().ok();
        }
    }
    out
}

// ---- composer's own history -----------------------------------------------

#[derive(Serialize, Deserialize)]
struct Saved {
    v: u32,
    ts: f64,
    text: String,
    cwd: Option<String>,
}

pub fn read_own(path: &Path) -> Vec<Entry> {
    // Parse per line from bytes: one torn or non-UTF-8 line must not hide the rest.
    let Ok(bytes) = std::fs::read(path) else { return vec![] };
    bytes
        .split(|&b| b == b'\n')
        .filter_map(|l| serde_json::from_slice::<Saved>(l).ok())
        .map(|s| Entry { text: s.text, ts: Some(s.ts), cwd: s.cwd, source: Source::Composer })
        .collect()
}

/// Whether a send goes into the composer's own history. Sends are recorded in
/// plaintext, so the default is conservative: nothing for targets that are
/// neither a shell nor an agent (a password or token prompt looks like
/// "running" or "unknown"), nothing for a shell with bracketed paste off (a
/// `bash -c` script reading a password looks like a prompt otherwise), and nothing for text that starts with a space
/// (like bash's HISTCONTROL=ignorespace) or when `--no-history` is given.
pub fn should_record(text: &str, kind: &Kind, bracketed_paste: bool, enabled: bool) -> bool {
    let known = match kind {
        Kind::Shell => bracketed_paste,
        Kind::Agent(_) => true,
        Kind::Other | Kind::Unknown => false,
    };
    enabled && known && !text.starts_with([' ', '\t'])
}

#[cfg(unix)]
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(not(unix))]
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Open for append, owner-only (0600) on unix. A file left by an older
/// version with looser permissions is tightened.
fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    // Read access lets `append_own` see whether the last line was torn.
    o.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        o.mode(0o600);
        let f = o.open(path)?;
        if f.metadata()?.permissions().mode() & 0o077 != 0 {
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(f)
    }
    #[cfg(not(unix))]
    o.open(path)
}

pub fn append_own(path: &Path, text: &str, cwd: Option<&str>) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        private_dir(dir)?;
    }
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let rec = Saved { v: 1, ts, text: text.to_string(), cwd: cwd.map(str::to_string) };
    let mut f = open_private_append(path)?;
    let line = serde_json::to_string(&rec).expect("serializable");
    let torn = ends_mid_line(&mut f)?;
    f.write_all(&record_bytes(&line, torn))
}

/// One record as a single buffer, so one `O_APPEND` write keeps composers that
/// send at the same time from interleaving. After a torn last line it starts on
/// a fresh line, or both records would be unreadable.
fn record_bytes(line: &str, after_torn_line: bool) -> Vec<u8> {
    format!("{}{line}\n", if after_torn_line { "\n" } else { "" }).into_bytes()
}

fn ends_mid_line(f: &mut std::fs::File) -> std::io::Result<bool> {
    if f.metadata()?.len() == 0 {
        return Ok(false);
    }
    let mut last = [0u8];
    f.seek(SeekFrom::End(-1))?;
    f.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

// ---- locations -------------------------------------------------------------

/// Where each source lives; all overridable so tests and users can redirect.
#[derive(Debug, Clone)]
pub struct Paths {
    pub own: PathBuf,
    pub ledger_dir: PathBuf,
    pub shell_files: Vec<PathBuf>,
}

impl Paths {
    pub fn defaults() -> Self {
        let own = ProjectDirs::from("", "", "rex-composer")
            .map(|d| d.data_dir().join("history.jsonl"))
            .unwrap_or_else(|| PathBuf::from("rex-composer-history.jsonl"));
        let base = BaseDirs::new();
        let home = base.as_ref().map(|b| b.home_dir().to_path_buf()).unwrap_or_default();
        let xdg_data = xdg_data_home_with(
            std::env::var_os("XDG_DATA_HOME").as_deref(),
            &home,
            base.as_ref().map(|b| b.data_dir()),
        );
        let ledger_dir = default_ledger_dir_with(std::env::var_os("REX_LEDGER_DIR").as_deref(), &xdg_data);
        let shell_files =
            vec![home.join(".bash_history"), home.join(".zsh_history"), xdg_data.join("fish/fish_history")];
        Self { own, ledger_dir, shell_files }
    }
}

fn xdg_data_home_with(
    xdg_data_home: Option<&std::ffi::OsStr>,
    home: &Path,
    platform_data_dir: Option<&Path>,
) -> PathBuf {
    if let Some(d) = xdg_data_home.filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    #[cfg(unix)]
    if !home.as_os_str().is_empty() {
        return home.join(".local/share");
    }
    platform_data_dir.map(Path::to_path_buf).unwrap_or_else(|| home.join(".local/share"))
}

fn default_ledger_dir_with(rex_ledger_dir: Option<&std::ffi::OsStr>, xdg_data: &Path) -> PathBuf {
    if let Some(d) = rex_ledger_dir.filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    xdg_data.join("rex-ledger")
}

/// Undo zsh's "metafied" storage: it writes some bytes (0x83..=0xA2, which occur
/// in the UTF-8 for `à`, `—` and most emoji) as 0x83 followed by the byte XOR 0x20.
fn unmetafy(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut it = bytes.iter().copied();
    while let Some(b) = it.next() {
        match b {
            0x83 => out.extend(it.next().map(|n| n ^ 0x20)),
            _ => out.push(b),
        }
    }
    out
}

fn parse_shell_file(path: &Path) -> Vec<Entry> {
    let Ok(bytes) = std::fs::read(path) else { return vec![] };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let bytes = if name.contains("zsh") { unmetafy(&bytes) } else { bytes };
    // Anything still not UTF-8 was not UTF-8 in the shell either.
    let text = String::from_utf8_lossy(&bytes);
    match name {
        n if n.contains("zsh") => parse_zsh(&text),
        n if n.contains("fish") => parse_fish(&text),
        _ => parse_bash(&text),
    }
}

// ---- merged history --------------------------------------------------------

#[derive(Debug, Default)]
pub struct History {
    /// Newest first, deduplicated by text.
    pub entries: Vec<Entry>,
    pub ledger_skipped: usize,
}

impl History {
    pub fn load(paths: &Paths) -> Self {
        let led = ledger::read_dir(&paths.ledger_dir);
        let mut all = read_own(&paths.own);
        all.extend(led.entries);
        // File order is oldest to newest; `merge` uses it as the tie-break for
        // entries without a timestamp.
        all.extend(paths.shell_files.iter().flat_map(|p| parse_shell_file(p)));
        Self { entries: merge(all), ledger_skipped: led.skipped }
    }

    /// Rank entries for `query`. Empty query keeps recency order. Entries from
    /// the target's cwd get a bonus (rank-only, never hides anything).
    pub fn search(&self, query: &str, cwd: Option<&str>) -> Vec<&Entry> {
        let same_cwd = |e: &Entry| cwd.is_some() && e.cwd.as_deref() == cwd;
        let mut scored: Vec<(u32, usize, &Entry)> = if query.trim().is_empty() {
            self.entries.iter().enumerate().map(|(i, e)| (0, i, e)).collect()
        } else {
            let mut matcher = Matcher::new(Config::DEFAULT);
            let pat = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
            let mut buf = Vec::new();
            self.entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| pat.score(Utf32Str::new(&e.text, &mut buf), &mut matcher).map(|s| (s, i, e)))
                .collect()
        };
        let bonus = |e: &Entry| if same_cwd(e) { 40u32 } else { 0 };
        scored.sort_by(|a, b| b.0.saturating_add(bonus(b.2)).cmp(&a.0.saturating_add(bonus(a.2))).then(a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, e)| e).collect()
    }
}

/// Order newest first and drop older duplicates. Timestamped entries sort by
/// time; untimestamped ones (bash without HISTTIMEFORMAT) follow, latest file
/// line first.
fn merge(all: Vec<Entry>) -> Vec<Entry> {
    let mut indexed: Vec<(usize, Entry)> = all.into_iter().enumerate().collect();
    indexed.sort_by(|(ia, a), (ib, b)| match (a.ts, b.ts) {
        (Some(x), Some(y)) => y.total_cmp(&x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => ib.cmp(ia),
    });
    let mut seen = HashSet::new();
    indexed.into_iter().map(|(_, e)| e).filter(|e| seen.insert(e.text.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bash_with_and_without_timestamps() {
        let e = parse_bash(include_str!("../tests/fixtures/bash_history"));
        assert_eq!(e.len(), 4);
        assert_eq!(e[0].ts, None);
        assert_eq!(e[1].text, "cd ~/Code");
        assert_eq!(e[1].ts, Some(1795498100.0));
    }

    #[test]
    fn zsh_extended_and_continuation() {
        let e = parse_zsh(include_str!("../tests/fixtures/zsh_history"));
        assert_eq!(e.len(), 4);
        assert_eq!(e[1].text, "echo one \ntwo");
        assert_eq!(e[2].ts, Some(1795498120.0));
        assert_eq!(e[3].text, "plain line");
    }

    #[test]
    fn fish_unescapes_newlines() {
        let e = parse_fish(include_str!("../tests/fixtures/fish_history"));
        assert_eq!(e.len(), 3);
        assert_eq!(e[1].text, "echo a\nb");
        assert_eq!(e[1].ts, Some(1795498110.0));
    }

    fn entry(text: &str, ts: Option<f64>, cwd: Option<&str>) -> Entry {
        Entry { text: text.into(), ts, cwd: cwd.map(Into::into), source: Source::Ledger }
    }

    #[test]
    fn merge_dedupes_keeping_newest() {
        let m = merge(vec![
            entry("ls", Some(1.0), None),
            entry("pwd", Some(3.0), None),
            entry("ls", Some(2.0), None),
            entry("old", None, None),
        ]);
        let t: Vec<_> = m.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(t, ["pwd", "ls", "old"]);
    }

    #[test]
    fn fuzzy_search_ranks_and_filters() {
        let h = History {
            entries: vec![
                entry("git status", Some(3.0), None),
                entry("cargo test", Some(2.0), None),
                entry("echo hi", Some(1.0), None),
            ],
            ledger_skipped: 0,
        };
        let r = h.search("git", None);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].text, "git status");
        assert_eq!(h.search("", None).len(), 3);
    }

    #[test]
    fn same_cwd_is_boosted_when_query_is_empty() {
        let h = History {
            entries: vec![entry("a", Some(3.0), Some("/x")), entry("b", Some(2.0), Some("/y"))],
            ledger_skipped: 0,
        };
        assert_eq!(h.search("", Some("/y"))[0].text, "b");
    }

    #[test]
    fn own_history_round_trips() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let p = dir.path().join("sub/history.jsonl");
        append_own(&p, "line one\nline two", Some("/w")).unwrap();
        let e = read_own(&p);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].text, "line one\nline two");
        assert_eq!(e[0].cwd.as_deref(), Some("/w"));
        assert_eq!(e[0].source, Source::Composer);
    }

    #[cfg(unix)]
    #[test]
    fn own_history_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let p = dir.path().join("data/history.jsonl");
        append_own(&p, "secret", None).unwrap();
        let mode = |q: &Path| std::fs::metadata(q).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p), 0o600);
        assert_eq!(mode(p.parent().unwrap()), 0o700);
        // an older, world-readable file is tightened on the next write
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        append_own(&p, "more", None).unwrap();
        assert_eq!(mode(&p), 0o600);
    }

    #[test]
    fn one_bad_line_does_not_hide_or_swallow_other_records() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let p = dir.path().join("history.jsonl");
        // An older record, then a write cut off inside a multi-byte character.
        std::fs::write(&p, b"{\"v\":1,\"ts\":1.0,\"text\":\"old\",\"cwd\":null}\n{\"v\":1,\"text\":\"\xe2\x80")
            .unwrap();
        append_own(&p, "new", None).unwrap();
        append_own(&p, "newer", None).unwrap();
        let texts: Vec<_> = read_own(&p).into_iter().map(|e| e.text).collect();
        assert_eq!(texts, ["old", "new", "newer"]);
        assert_eq!(record_bytes("{}", false), b"{}\n", "the newline is part of the same write");
    }

    #[test]
    fn zsh_metafied_bytes_are_decoded() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let p = dir.path().join(".zsh_history");
        // `à` is C3 A0 and `—` is E2 80 94; zsh stores A0 as 83 80 and 94 as 83 B4.
        std::fs::write(&p, b": 10:0;cd voil\xc3\x83\x80 \xe2\x80\x83\xb4 x\n").unwrap();
        assert_eq!(parse_shell_file(&p)[0].text, "cd voil\u{e0} \u{2014} x");
        assert_eq!(unmetafy(b"plain\x83"), b"plain", "a truncated escape is dropped");
    }

    #[test]
    fn record_policy() {
        let agent = Kind::Agent("claude".into());
        assert!(should_record("ls", &Kind::Shell, true, true));
        assert!(should_record("fix it", &agent, false, true));
        assert!(!should_record("ls", &Kind::Shell, true, false), "--no-history");
        assert!(!should_record("hunter2", &Kind::Other, true, true), "password prompts look like running programs");
        assert!(!should_record("hunter2", &Kind::Unknown, true, true));
        assert!(!should_record("hunter2", &Kind::Shell, false, true), "read -s inside bash -c");
        assert!(!should_record(" export TOKEN=x", &Kind::Shell, true, true), "leading space opts out");
    }

    #[test]
    fn default_ledger_prefers_env_then_xdg_then_local_share() {
        use std::ffi::OsStr;
        let home = Path::new("/Users/u");
        let mac_app_support = Path::new("/Users/u/Library/Application Support");
        let xdg = xdg_data_home_with(None, home, Some(mac_app_support));
        #[cfg(unix)]
        assert_eq!(xdg, PathBuf::from("/Users/u/.local/share"));
        assert_eq!(default_ledger_dir_with(None, &xdg), PathBuf::from("/Users/u/.local/share/rex-ledger"));
        assert_eq!(default_ledger_dir_with(Some(OsStr::new("/custom/ledger")), &xdg), PathBuf::from("/custom/ledger"));
        let custom_xdg = xdg_data_home_with(Some(OsStr::new("/xdg/data")), home, Some(mac_app_support));
        assert_eq!(custom_xdg, PathBuf::from("/xdg/data"));
        assert_eq!(default_ledger_dir_with(None, &custom_xdg), PathBuf::from("/xdg/data/rex-ledger"));
    }

    #[test]
    fn load_tolerates_corrupt_own_history_non_utf8_shell_and_spaced_quoted_paths() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let weird = dir.path().join("dir with 'spaces' & \"quotes\"");
        std::fs::create_dir_all(&weird).unwrap();
        let own = weird.join("history.jsonl");
        let zsh = weird.join(".zsh_history");
        std::fs::write(&own, "not json\n{\"v\":1,\"ts\":10.0,\"text\":\"ok-own\",\"cwd\":null}\n").unwrap();
        std::fs::write(&zsh, b": 20:0;echo \xff\xfe\n: 30:0;echo valid-zsh\n").unwrap();
        let paths = Paths { own, ledger_dir: weird.join("missing-ledger"), shell_files: vec![zsh] };
        let h = History::load(&paths);
        assert!(h.entries.iter().any(|e| e.text == "ok-own"));
        assert!(h.entries.iter().any(|e| e.text == "echo valid-zsh"));
        assert!(!h.search("valid-zsh", Some(&weird.to_string_lossy())).is_empty());
    }
}
