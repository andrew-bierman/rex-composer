//! Ledger adapter: the only place that knows the rex-ledger on-disk format.
//!
//! Versioned interface, defined in docs/LEDGER-SCHEMA.md. The sibling
//! rex-ledger repo had no DESIGN.md at build time, so this is OUR contract,
//! to be reconciled with theirs later; only this file should need to change.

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
    // `command` / `rex_block` are spellings seen in the ledger spike probe
    // output (~/.cache/rex-ledger-spike/direct.jsonl); accepted as aliases.
    #[serde(alias = "command")]
    cmd: Option<String>,
    cwd: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Entry(Entry),
    /// Valid JSON but not something we show (other kind, empty command).
    Ignored,
    /// Newer schema version than SUPPORTED_SCHEMA.
    TooNew,
    Invalid,
}

pub fn parse_line(line: &str) -> Parsed {
    let Ok(r) = serde_json::from_str::<Record>(line) else { return Parsed::Invalid };
    if r.v.unwrap_or(1) > SUPPORTED_SCHEMA {
        return Parsed::TooNew;
    }
    // A record without `kind` is treated as a command record.
    if !matches!(r.kind.as_deref(), None | Some("command")) {
        return Parsed::Ignored;
    }
    match r.cmd.filter(|c| !c.trim().is_empty()) {
        Some(text) => Parsed::Entry(Entry { text, ts: r.ts, cwd: r.cwd, source: Source::Ledger }),
        None => Parsed::Ignored,
    }
}

#[derive(Debug, Default)]
pub struct LedgerRead {
    pub entries: Vec<Entry>,
    pub skipped: usize,
}

pub fn parse_text(text: &str, out: &mut LedgerRead) {
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match parse_line(line) {
            Parsed::Entry(e) => out.entries.push(e),
            Parsed::Ignored => {}
            Parsed::TooNew | Parsed::Invalid => out.skipped += 1,
        }
    }
}

/// Read every `*.jsonl` file in `dir`. A missing directory is not an error:
/// the ledger plugin may simply not be installed.
pub fn read_dir(dir: &Path) -> LedgerRead {
    let mut out = LedgerRead::default();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    let mut files: Vec<_> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    files.sort();
    for f in files {
        if let Ok(text) = std::fs::read_to_string(&f) {
            parse_text(&text, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_parses_commands_and_counts_skips() {
        let mut out = LedgerRead::default();
        parse_text(include_str!("../tests/fixtures/ledger.jsonl"), &mut out);
        let cmds: Vec<_> = out.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(cmds, ["cargo test", "git status", "echo old-alias", "fix the flaky test\nthen rerun it"]);
        // one v:2 record + one garbage line
        assert_eq!(out.skipped, 2);
        assert_eq!(out.entries[0].cwd.as_deref(), Some("/home/u/Code/demo"));
    }

    #[test]
    fn kindless_record_is_a_command_and_other_kinds_are_ignored() {
        assert!(matches!(parse_line(r#"{"cmd":"ls"}"#), Parsed::Entry(_)));
        assert_eq!(parse_line(r#"{"kind":"process_changed","name":"bash"}"#), Parsed::Ignored);
        assert_eq!(parse_line(r#"{"kind":"command","cmd":"  "}"#), Parsed::Ignored);
    }

    #[test]
    fn missing_dir_is_empty() {
        assert!(read_dir(Path::new("/nonexistent/rex-ledger")).entries.is_empty());
    }
}
