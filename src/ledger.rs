//! Ledger adapter: the only place that knows the rex-ledger on-disk format.
//!
//! Versioned interface, defined in docs/LEDGER-SCHEMA.md. The real sibling
//! (rex-ledger, docs/DESIGN.md and hooks/ledger.sh) writes
//! `<dir>/commands/YYYY-MM-DD.jsonl` with `ts` in epoch milliseconds; this
//! adapter reads that layout, plus the top-level files our own fixtures use.
//! Reading a REAL ledger produced by a running hook is still UNTESTED: only a
//! line copied from the sibling's docs is in `tests/fixtures/ledger_real.jsonl`.

use crate::history::{Entry, Source};
use serde::Deserialize;
use std::path::Path;

/// Highest `v` this adapter understands. Records with a larger `v` are skipped
/// and counted, never guessed at.
pub const SUPPORTED_SCHEMA: u32 = 1;

#[derive(Deserialize)]
struct Record {
    v: Option<u32>,
    kind: Option<String>,
    ts: Option<f64>,
    // `command` / `rex_block` are spellings seen in an early probe of the ledger hook
    // output; accepted as aliases.
    #[serde(alias = "command")]
    cmd: Option<String>,
    cwd: Option<String>,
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
    let Ok(r) = serde_json::from_slice::<Record>(line) else { return Parsed::Invalid };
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
        Some(text) => Parsed::Entry(Entry { text, ts: r.ts.map(normalize_ts), cwd: r.cwd, source: Source::Ledger }),
        None => Parsed::Ignored,
    }
}

#[derive(Debug, Default)]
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

fn read_jsonl_files(dir: &Path, out: &mut LedgerRead) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    files.sort();
    for f in files {
        if let Ok(text) = std::fs::read(&f) {
            parse_text(&text, out);
        }
    }
}

/// The directories whose `*.jsonl` files hold command records: the real
/// ledger's `<dir>/commands/`, then `<dir>` itself (older flat layout).
pub fn command_dirs(dir: &Path) -> [std::path::PathBuf; 2] {
    [dir.join("commands"), dir.to_path_buf()]
}

/// Read command records from `<dir>/commands/*.jsonl` and `<dir>/*.jsonl`.
/// A missing directory is not an error: the ledger plugin may not be installed.
/// `snippets/` is never read.
pub fn read_dir(dir: &Path) -> LedgerRead {
    let mut out = LedgerRead::default();
    for d in command_dirs(dir) {
        read_jsonl_files(&d, &mut out);
    }
    out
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

    #[test]
    fn missing_dir_is_empty() {
        assert!(read_dir(Path::new("/nonexistent/rex-ledger")).entries.is_empty());
    }
}
