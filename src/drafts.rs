//! Unsent drafts kept on disk: saving one, listing them, taking one back.
//!
//! A draft lands here when the pane closes with text in the editor, or when an
//! external editor's text was not sent (see `editor::DraftFile`).

use crate::editor::DraftFile;
use crate::history::{Entry, History, Source};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Most drafts listed, newest first.
const MAX_LISTED: usize = 200;
/// How long after it was saved a draft is worth a mention at startup.
const RECENT: Duration = Duration::from_secs(24 * 60 * 60);

/// Saved drafts, newest first. `files[i]` holds `list.entries[i]`.
#[derive(Default)]
pub struct Saved {
    files: Vec<PathBuf>,
    /// As a `History`, so drafts are searched the way history is.
    pub list: History,
}

impl Saved {
    pub fn load(dir: &Path) -> Self {
        let mut saved = Self::default();
        for (path, time) in files(dir) {
            let Some(text) = read(&path) else { continue };
            let ts = time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs_f64());
            saved.files.push(path);
            saved.list.entries.push(Entry { text, ts, cwd: None, source: Source::Composer });
            if saved.files.len() == MAX_LISTED {
                break;
            }
        }
        saved
    }

    pub fn path_of(&self, entry: &Entry) -> Option<&Path> {
        self.list.entries.iter().position(|e| e == entry).map(|i| self.files[i].as_path())
    }
}

/// Write `text` as a new private file in `dir`.
pub fn save(dir: &Path, text: &str) -> Result<PathBuf> {
    let draft = DraftFile::create_in(dir)?;
    std::fs::write(draft.path(), text).with_context(|| format!("writing {}", draft.path().display()))?;
    Ok(draft.keep())
}

/// Read a draft and remove its file. None when it is gone: another composer may
/// have taken it since it was listed, and only one of them can remove the file.
pub fn take(path: &Path) -> std::io::Result<Option<String>> {
    let Some(text) = read(path) else { return Ok(None) };
    match std::fs::remove_file(path) {
        Ok(()) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether a draft was saved recently enough to mention.
pub fn any_recent(dir: &Path) -> bool {
    let recent = |time: &SystemTime| time.elapsed().map_or(true, |age| age < RECENT);
    files(dir).iter().take_while(|(_, time)| recent(time)).any(|(path, _)| read(path).is_some())
}

/// Draft files that no editor has open, newest first.
fn files(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(dir) = std::fs::read_dir(dir) else { return vec![] };
    let mut found: Vec<_> = dir
        .flatten()
        .filter(|f| f.file_name().to_str().is_some_and(is_free))
        // Not followed: only a regular file is a draft of ours.
        .filter_map(|f| f.metadata().ok().filter(|m| m.is_file()).and_then(|m| Some((f.path(), m.modified().ok()?))))
        .collect();
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    found
}

/// `saved-*.md` was given up by its composer. `draft-<pid>-*.md` belongs to an
/// external editor while that composer runs; after that (the pane was closed
/// mid-edit, or an older version kept it) it is free too.
fn is_free(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".md") else { return false };
    if stem.starts_with("saved-") {
        return true;
    }
    let pid = stem.strip_prefix("draft-").and_then(|rest| rest.split('-').next()?.parse().ok());
    pid.is_some_and(|pid| !crate::pid_alive(pid))
}

/// The text of a draft, or None when it is blank or unreadable.
fn read(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    // As in `deliver_draft`: a byte order mark is not part of the text.
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw).replace("\r\n", "\n").replace('\r', "\n");
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap()
    }

    fn put(dir: &Path, name: &str, text: &str, age: u64) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        path
    }

    fn texts(dir: &Path) -> Vec<String> {
        Saved::load(dir).list.entries.into_iter().map(|e| e.text).collect()
    }

    #[test]
    fn lists_newest_first_and_skips_what_is_not_a_free_draft() {
        let dir = scratch();
        let d = dir.path();
        put(d, "saved-1-1-0.md", "older", 60);
        put(d, "saved-1-2-0.md", "\u{feff}newer\r\nline", 5);
        put(d, "draft-999999999-1-0.md", "owner is gone", 30);
        put(d, &format!("draft-{}-1-0.md", std::process::id()), "open in an editor", 1);
        put(d, "saved-1-3-0.md", " \n", 1);
        put(d, "notes.md", "not a draft", 1);
        std::fs::create_dir(d.join("saved-dir.md")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("notes.md"), d.join("saved-link.md")).unwrap();
        assert_eq!(texts(d), ["newer\nline", "owner is gone", "older"]);
        assert!(texts(&d.join("missing")).is_empty());
    }

    #[test]
    fn a_saved_draft_can_be_taken_exactly_once() {
        let dir = scratch();
        let path = save(dir.path(), "keep me").unwrap();
        let saved = Saved::load(dir.path());
        assert_eq!(saved.path_of(&saved.list.entries[0]), Some(path.as_path()));
        assert_eq!(take(&path).unwrap().as_deref(), Some("keep me"));
        assert_eq!(take(&path).unwrap(), None);
        assert!(texts(dir.path()).is_empty());
    }

    #[test]
    fn only_a_recent_draft_with_text_is_worth_a_mention() {
        let dir = scratch();
        assert!(!any_recent(dir.path()));
        put(dir.path(), "saved-1-1-0.md", "old", RECENT.as_secs() + 60);
        put(dir.path(), "saved-1-2-0.md", " ", 1);
        assert!(!any_recent(dir.path()));
        put(dir.path(), "saved-1-3-0.md", "new", 10);
        assert!(any_recent(dir.path()));
    }
}
