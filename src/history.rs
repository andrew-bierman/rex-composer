//! History sources, merge, and fuzzy search.
//!
//! Sources, newest information first:
//!  1. the composer's own submissions (JSONL in the plugin data dir), because
//!     shell history files never see prompts sent to agents;
//!  2. the rex-ledger command records (via `ledger.rs`);
//!  3. shell history files: bash, zsh (extended format) and fish.
//!
//! Fuzzy matching uses `nucleo-matcher` (the matcher behind helix's pickers).

use crate::app::MAX_RESULTS;
use crate::ledger;
use crate::target::Kind;
use directories::{BaseDirs, ProjectDirs};
use nucleo_matcher::pattern::{Atom, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

/// In order of preference when the same command has the same time in two sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

fn unix_time_trimmed(s: &str) -> Option<f64> {
    unix_time(s.trim())
}

/// A Unix time written as plain digits. `f64` reads a run of 310 or more digits
/// as infinity, and an infinite time would sort first for good.
fn unix_time(digits: &str) -> Option<f64> {
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse::<f64>().ok())
        .flatten()
        .filter(|t| t.is_finite())
}

/// bash: one command per line; with HISTTIMEFORMAT, a `#<unix ts>` line
/// precedes each command. Multi-line commands are stored split by bash.
pub fn parse_bash(text: &str) -> Vec<Entry> {
    // Digits only, as bash writes it. `#inf`, `#nan` or `#-5` typed as a comment
    // would parse as a number too, and an infinite time sorts first for good.
    // A stamp too long for a float is still a stamp line, just without a time.
    let stamp = |line: &str| {
        let digits = line.strip_prefix('#').filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))?;
        Some(unix_time(digits))
    };
    let mut ts = None;
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(n) = stamp(line) {
            ts = n;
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
        // Only `: <digits>:<digits>;` is the extended prefix. Without
        // EXTENDED_HISTORY a command such as `: > log; make` is stored bare and
        // must not lose everything up to its first semicolon.
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let extended = line.strip_prefix(": ").and_then(|r| r.split_once(';')).filter(|(meta, _)| {
            meta.split_once(':').is_some_and(|(start, elapsed)| digits(start.trim()) && digits(elapsed))
        });
        let (ts, cmd) = match extended {
            Some((meta, cmd)) => (meta.split(':').next().and_then(unix_time_trimmed), cmd),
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
        if !s.contains('\\') {
            return s.to_owned();
        }
        let mut out = String::with_capacity(s.len());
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
            // Digits only, as in `parse_bash`: `f64` also reads `inf` and `NaN`.
            last.ts = unix_time(w.trim());
        }
    }
    // After the loop, so a blank entry's `when:` line cannot land on the one before it.
    out.retain(|e| !e.text.trim().is_empty());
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

/// Minimum age before a file's parsed entries may be served from cache,
/// preventing racy-mtime misses when a file is rewritten twice within one
/// filesystem timestamp tick.
pub(crate) const CACHE_RACY_WINDOW: Duration = Duration::from_secs(2);

/// Upper bound on cached files per process-wide source cache.
pub(crate) const MAX_CACHED_FILES: usize = 512;

/// Lightweight file identity used to skip re-reading unchanged history files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
}

impl FileStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                len: meta.len(),
                modified: meta.modified().ok(),
                dev: meta.dev(),
                ino: meta.ino(),
                ctime: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
            }
        }
        #[cfg(not(unix))]
        {
            Self { len: meta.len(), modified: meta.modified().ok() }
        }
    }

    /// True when the file's mtime is older than `racy_window` relative to `now`,
    /// so an in-place same-length overwrite in the same timer tick cannot slip by.
    pub(crate) fn is_clean(self, now: SystemTime, racy_window: Duration) -> bool {
        if racy_window.is_zero() {
            return true;
        }
        self.modified.and_then(|m| now.duration_since(m).ok()).is_some_and(|age| age >= racy_window)
    }
}

/// Metadata stamp for a regular file (or symlink to one), or `None` for missing
/// paths, directories, FIFOs, devices, or unreadable metadata.
pub(crate) fn regular_file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| FileStamp::from_metadata(&meta))
}

/// The bytes of a regular file; `None` for anything else or unreadable.
#[cfg(test)]
fn read_regular(path: &Path) -> Option<Vec<u8>> {
    regular_file_stamp(path)?;
    std::fs::read(path).ok()
}

#[cfg(test)]
pub fn read_own(path: &Path) -> Vec<Entry> {
    // Parse per line from bytes: one torn or non-UTF-8 line must not hide the rest.
    let Some(bytes) = read_regular(path) else { return vec![] };
    parse_own_bytes(&bytes)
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
        let meta = f.metadata()?;
        // Only a regular file: a history file pointed at /dev/null must not
        // fail on, or as root change, the mode of the device.
        if meta.is_file() && meta.permissions().mode() & 0o077 != 0 {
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

fn unmetafy_owned(bytes: Vec<u8>) -> Vec<u8> {
    if !bytes.contains(&0x83) {
        return bytes;
    }
    unmetafy(&bytes)
}

fn parse_shell_bytes(path: &Path, bytes: Vec<u8>) -> Vec<Entry> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let bytes = if name.contains("zsh") { unmetafy_owned(bytes) } else { bytes };
    // Anything still not UTF-8 was not UTF-8 in the shell either.
    let text = String::from_utf8_lossy(&bytes);
    match name {
        n if n.contains("zsh") => parse_zsh(&text),
        n if n.contains("fish") => parse_fish(&text),
        _ => parse_bash(&text),
    }
}

#[cfg(test)]
fn parse_shell_file(path: &Path) -> Vec<Entry> {
    let Some(bytes) = read_regular(path) else { return vec![] };
    parse_shell_bytes(path, bytes)
}

fn parse_own_bytes(bytes: &[u8]) -> Vec<Entry> {
    bytes
        .split(|&b| b == b'\n')
        .filter_map(|l| serde_json::from_slice::<Saved>(l).ok())
        .map(|s| Entry { text: s.text, ts: Some(s.ts), cwd: s.cwd, source: Source::Composer })
        .collect()
}

#[derive(Debug, Default)]
struct SourceCache {
    files: HashMap<PathBuf, (FileStamp, Vec<Entry>)>,
    #[cfg(test)]
    hits: usize,
}

impl SourceCache {
    fn read_cached(
        &mut self,
        path: &Path,
        racy_window: Duration,
        parse: impl FnOnce(Vec<u8>) -> Vec<Entry>,
    ) -> Vec<Entry> {
        let Some(stamp) = regular_file_stamp(path) else {
            self.files.remove(path);
            return vec![];
        };
        let now = SystemTime::now();
        if stamp.is_clean(now, racy_window)
            && let Some((cached_stamp, entries)) = self.files.get(path)
            && *cached_stamp == stamp
        {
            #[cfg(test)]
            {
                self.hits += 1;
            }
            return entries.clone();
        }
        let Ok(bytes) = std::fs::read(path) else {
            self.files.remove(path);
            return vec![];
        };
        let entries = parse(bytes);
        if self.files.len() >= MAX_CACHED_FILES && !self.files.contains_key(path) {
            self.files.clear();
        }
        self.files.insert(path.to_path_buf(), (stamp, entries.clone()));
        entries
    }
}

fn global_source_cache() -> &'static Mutex<SourceCache> {
    static CACHE: OnceLock<Mutex<SourceCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SourceCache::default()))
}

// ---- merged history --------------------------------------------------------

const CWD_BONUS: u32 = 40;
/// Cap retained UTF-32 scratch buffer so one giant entry does not pin megabytes.
const MAX_SCRATCH_CHARS: usize = 16 * 1024;

struct SearchScratch {
    matcher: Matcher,
    buf: Vec<char>,
}

thread_local! {
    static SEARCH_SCRATCH: RefCell<SearchScratch> = RefCell::new(SearchScratch {
        matcher: Matcher::new(Config::DEFAULT),
        buf: Vec::new(),
    });
}

#[derive(Debug, Default)]
pub struct History {
    /// Newest first, deduplicated by text.
    pub entries: Vec<Entry>,
    pub ledger_skipped: usize,
    /// The queries that led to the last one, each narrowing the one before.
    typed: RefCell<Vec<Step>>,
}

/// A query and what it matched. The next character typed searches only these
/// entries, and Backspace finds the previous answer still here.
#[derive(Debug)]
struct Step {
    query: String,
    /// How many entries there were to search.
    searched: usize,
    /// The query's words.
    atoms: Vec<Atom>,
    hits: Vec<Hit>,
}

/// A matching entry. Its score is the sum over the words of the query, so typing
/// the last word leaves the score of the ones before it alone.
#[derive(Debug, Clone, Copy)]
struct Hit {
    /// Position in `History::entries`.
    entry: usize,
    before: u32,
    last: u32,
}

/// Bounds the memory held for one long query.
const MAX_STEPS: usize = 32;

impl History {
    pub fn load(paths: &Paths) -> Self {
        let mut cache = global_source_cache().lock().unwrap_or_else(PoisonError::into_inner);
        Self::load_with_cache(paths, &mut cache, CACHE_RACY_WINDOW)
    }

    fn load_with_cache(paths: &Paths, cache: &mut SourceCache, racy_window: Duration) -> Self {
        let led = ledger::read_dir(&paths.ledger_dir);
        let mut all = cache.read_cached(&paths.own, racy_window, |b| parse_own_bytes(&b));
        all.extend(led.entries);
        // File order is oldest to newest; `merge` uses it as the tie-break for
        // entries without a timestamp.
        for p in &paths.shell_files {
            all.extend(cache.read_cached(p, racy_window, |b| parse_shell_bytes(p, b)));
        }
        Self { entries: merge(all), ledger_skipped: led.skipped, ..Self::default() }
    }

    /// The best `MAX_RESULTS` entries for `query`. An empty query returns them all,
    /// in recency order. Entries from the target's cwd rank higher.
    pub fn search(&self, query: &str, cwd: Option<&str>) -> Vec<&Entry> {
        if query.trim().is_empty() {
            self.typed.borrow_mut().clear();
            let Some(cwd) = cwd else {
                return self.entries.iter().collect();
            };
            let mut same = Vec::with_capacity(self.entries.len());
            let mut other = Vec::new();
            for e in &self.entries {
                if e.cwd.as_deref() == Some(cwd) {
                    same.push(e);
                } else {
                    other.push(e);
                }
            }
            same.extend(other);
            return same;
        }
        let mut typed = self.typed.borrow_mut();
        // `entries` is public: positions in a list of another length mean nothing.
        if typed.last().is_some_and(|s| s.searched != self.entries.len()) {
            typed.clear();
        }
        while typed.last().is_some_and(|s| s.query != query && !narrows(&s.query, query)) {
            typed.pop();
        }
        if typed.last().is_none_or(|s| s.query != query) {
            let step = self.step(query, typed.last());
            if typed.len() == MAX_STEPS {
                typed.remove(0);
            }
            typed.push(step);
        }
        let hits = typed.last().map_or(&[][..], |s| &s.hits);
        let mut ranked: Vec<(u32, usize)> = hits
            .iter()
            .map(|h| {
                let bonus = if cwd.is_some() && self.entries[h.entry].cwd.as_deref() == cwd { CWD_BONUS } else { 0 };
                ((h.before + h.last).saturating_add(bonus), h.entry)
            })
            .collect();
        let best_first = |a: &(u32, usize), b: &(u32, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
        // Only what is shown needs sorting, not every match.
        if ranked.len() > MAX_RESULTS {
            ranked.select_nth_unstable_by(MAX_RESULTS, best_first);
            ranked.truncate(MAX_RESULTS);
        }
        ranked.sort_unstable_by(best_first);
        ranked.into_iter().map(|(_, i)| &self.entries[i]).collect()
    }

    /// Score every entry that matches `query`. After `earlier`, a query this one
    /// narrows, look only at its hits and score only the words that changed.
    fn step(&self, query: &str, earlier: Option<&Step>) -> Step {
        let atoms = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart).atoms;
        let (last, before) = atoms.split_last().map_or((None, &[][..]), |(last, before)| (Some(last), before));
        let hits = SEARCH_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let SearchScratch { matcher, buf } = &mut *scratch;
            let mut total = |entry: usize, atoms: &[Atom]| {
                if atoms.is_empty() {
                    return Some(0);
                }
                let text = Utf32Str::new(&self.entries[entry].text, buf);
                atoms.iter().try_fold(0, |sum, atom| Some(sum + u32::from(atom.score(text, matcher)?)))
            };
            let last = last.map_or(&[][..], std::slice::from_ref);
            let hits = match earlier {
                // Only a space was added.
                Some(e) if e.atoms == atoms => e.hits.clone(),
                Some(e) => {
                    let new_word = e.atoms == before;
                    let same_word = e.atoms.split_last().is_some_and(|(_, words)| words == before);
                    let rescore = |h: &Hit| {
                        let before = match () {
                            _ if new_word => h.before + h.last,
                            _ if same_word => h.before,
                            _ => total(h.entry, before)?,
                        };
                        Some(Hit { entry: h.entry, before, last: total(h.entry, last)? })
                    };
                    e.hits.iter().filter_map(rescore).collect()
                }
                None => (0..self.entries.len())
                    .filter_map(|entry| Some(Hit { entry, before: total(entry, before)?, last: total(entry, last)? }))
                    .collect(),
            };
            if buf.capacity() > MAX_SCRATCH_CHARS {
                buf.clear();
                buf.shrink_to(MAX_SCRATCH_CHARS);
            }
            hits
        });
        Step { query: query.to_string(), searched: self.entries.len(), atoms, hits }
    }
}

/// Whether everything `longer` matches is also matched by `shorter`, so a search
/// for `longer` can skip the entries `shorter` ruled out. True for text typed onto
/// the end of a plain query. Not with fzf syntax: `!ab` matches more than `!a`,
/// and `ab$` does not lead to `ab$c`. Beyond ASCII, one more character can change
/// the one before it, so those queries search everything.
fn narrows(shorter: &str, longer: &str) -> bool {
    longer.starts_with(shorter)
        && longer.bytes().all(|b| b.is_ascii() && !matches!(b, b'!' | b'^' | b'\'' | b'$' | b'\\'))
}

struct EntryMeta {
    index: usize,
    ts: Option<f64>,
    cwd: Option<String>,
    source: Source,
}

fn cmp_meta(a: &EntryMeta, b: &EntryMeta) -> std::cmp::Ordering {
    match (a.ts, b.ts) {
        (Some(x), Some(y)) => y.total_cmp(&x).then(a.source.cmp(&b.source)).then(b.index.cmp(&a.index)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.index.cmp(&a.index),
    }
}

/// Order newest first and drop older duplicates. Timestamped entries sort by
/// time, and within one source the later line wins a tie: shells stamp whole
/// seconds. Untimestamped ones (bash without HISTTIMEFORMAT) follow, latest
/// file line first.
fn merge(all: Vec<Entry>) -> Vec<Entry> {
    let mut best: HashMap<String, EntryMeta> = HashMap::with_capacity(all.len().min(4096));
    for (index, e) in all.into_iter().enumerate() {
        let meta = EntryMeta { index, ts: e.ts, cwd: e.cwd, source: e.source };
        match best.entry(e.text) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(meta);
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                if cmp_meta(&meta, slot.get()) == std::cmp::Ordering::Less {
                    slot.insert(meta);
                }
            }
        }
    }
    let mut unique: Vec<(String, EntryMeta)> = best.into_iter().collect();
    unique.sort_unstable_by(|(_, a), (_, b)| cmp_meta(a, b));
    unique.into_iter().map(|(text, meta)| Entry { text, ts: meta.ts, cwd: meta.cwd, source: meta.source }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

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

    #[test]
    fn a_run_of_digits_too_long_for_a_float_is_not_a_time() {
        // `f64::parse` reads 310 digits as infinity, which sorts before everything for good.
        let huge = "9".repeat(400);
        let bash = parse_bash(&format!("#{huge}\nls\n#100\npwd\n"));
        assert_eq!(bash.iter().map(|e| e.ts).collect::<Vec<_>>(), [None, Some(100.0)]);
        let zsh = parse_zsh(&format!(": {huge}:0;ls\n: 100:0;pwd\n"));
        assert_eq!(zsh.iter().map(|e| e.ts).collect::<Vec<_>>(), [None, Some(100.0)]);
        let fish = parse_fish(&format!("- cmd: ls\n  when: {huge}\n- cmd: pwd\n  when: 100\n"));
        assert_eq!(fish.iter().map(|e| e.ts).collect::<Vec<_>>(), [None, Some(100.0)]);
        let all = [bash, zsh, fish].concat();
        assert!(merge(all).iter().all(|e| e.ts.is_none_or(f64::is_finite)));
    }

    #[test]
    fn fish_only_takes_a_plain_unix_time_as_when() {
        // `f64::parse` also reads these, and an infinite or NaN time sorts first for good.
        let text = "- cmd: a\n  when: inf\n- cmd: b\n  when: NaN\n- cmd: c\n  when: -5\n- cmd: d\n  when: 1795498110\n";
        let e = parse_fish(text);
        let when: Vec<_> = e.iter().map(|e| e.ts).collect();
        assert_eq!(when, [None, None, None, Some(1795498110.0)]);
    }

    #[test]
    fn fish_skips_blank_commands_like_bash_and_zsh() {
        let text = "- cmd: a\n  when: 10\n- cmd: \n  when: 20\n- cmd:    \n  when: 30\n- cmd: b\n  when: 40\n";
        let e = parse_fish(text);
        let got: Vec<_> = e.iter().map(|e| (e.text.as_str(), e.ts)).collect();
        assert_eq!(got, [("a", Some(10.0)), ("b", Some(40.0))]);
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
    fn commands_from_the_same_second_keep_newest_first() {
        // Shells stamp whole seconds, so commands run together share one.
        let dir = tmp();
        let bash = dir.path().join(".bash_history");
        std::fs::write(&bash, "#100\nolder\n#200\nfirst\n#200\nsecond\n#200\nthird\n").unwrap();
        let own = dir.path().join("own.jsonl");
        std::fs::write(&own, "{\"v\":1,\"ts\":200.0,\"text\":\"third\",\"cwd\":\"/w\"}\n").unwrap();
        let h = History::load(&Paths { own, ledger_dir: dir.path().join("none"), shell_files: vec![bash] });
        let t: Vec<_> = h.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(t, ["third", "second", "first", "older"]);
        assert_eq!(h.entries[0].cwd.as_deref(), Some("/w"), "on a tie the richer source is kept");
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
            ..History::default()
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
            ..History::default()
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

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap()
    }

    /// Run `f` on another thread and fail if it is still going after `limit`.
    /// `unblock` runs on a timeout so a stuck reader does not outlive the test.
    #[cfg(unix)]
    fn within<T: Send + 'static>(
        limit: std::time::Duration,
        f: impl FnOnce() -> T + Send + 'static,
        unblock: impl FnOnce(),
    ) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(f()));
        match rx.recv_timeout(limit) {
            Ok(v) => v,
            Err(_) => {
                unblock();
                panic!("still blocked after {limit:?}");
            }
        }
    }

    #[cfg(unix)]
    fn mkfifo(path: &Path) -> bool {
        std::process::Command::new("mkfifo").arg(path).status().is_ok_and(|s| s.success())
    }

    #[cfg(unix)]
    #[test]
    fn history_file_that_is_a_device_is_written_without_chmod() {
        use std::os::unix::fs::PermissionsExt;
        // `ln -s /dev/null history.jsonl` and `--history-file /dev/null` are the
        // usual ways to keep a history file empty.
        let dir = tmp();
        let link = dir.path().join("history.jsonl");
        std::os::unix::fs::symlink("/dev/null", &link).unwrap();
        let before = std::fs::metadata("/dev/null").unwrap().permissions().mode();
        append_own(&link, "echo discarded", None).expect("a device takes the write");
        append_own(Path::new("/dev/null"), "echo discarded", None).expect("a device takes the write");
        assert_eq!(std::fs::metadata("/dev/null").unwrap().permissions().mode(), before);
        assert!(read_own(&link).is_empty());
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is not replaced");
    }

    #[cfg(unix)]
    #[test]
    fn fifo_sources_do_not_block_the_load() {
        let dir = tmp();
        let own = dir.path().join("history.jsonl");
        let bash = dir.path().join(".bash_history");
        let zsh = dir.path().join(".zsh_history");
        let real = dir.path().join("real_history");
        if !(mkfifo(&own) && mkfifo(&bash) && mkfifo(&zsh)) {
            eprintln!("skipped: mkfifo is not available");
            return;
        }
        std::fs::write(&real, "echo from-a-regular-file\n").unwrap();
        let paths = Paths { own, ledger_dir: dir.path().join("ledger"), shell_files: vec![bash, zsh, real] };
        let fifos = [paths.own.clone(), paths.shell_files[0].clone(), paths.shell_files[1].clone()];
        let p = paths.clone();
        let h = within(
            std::time::Duration::from_secs(5),
            move || History::load(&p),
            || {
                for f in &fifos {
                    // A writer end gives the stuck reader its end of file.
                    let _ = std::fs::OpenOptions::new().write(true).open(f);
                }
            },
        );
        let texts: Vec<_> = h.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["echo from-a-regular-file"]);
    }

    #[test]
    fn bash_comment_that_reads_as_a_float_is_a_command_not_a_timestamp() {
        // Typed as comments at a prompt; bash only takes `#<digits>` as a time.
        let e =
            parse_bash("#1795498100\necho timed\n#inf\necho after-inf\n#nan\necho after-nan\n#1e400\n#-5\necho x\n");
        let got: Vec<_> = e.iter().map(|e| (e.text.as_str(), e.ts)).collect();
        assert_eq!(
            got,
            [
                ("echo timed", Some(1795498100.0)),
                ("#inf", None),
                ("echo after-inf", None),
                ("#nan", None),
                ("echo after-nan", None),
                ("#1e400", None),
                ("#-5", None),
                ("echo x", None),
            ]
        );
        // End to end: the entry after `#inf` used to sort above every real one, for good.
        let dir = tmp();
        let bash = dir.path().join(".bash_history");
        std::fs::write(&bash, "#inf\necho pinned-forever\n#1795498100\necho real-newest\n").unwrap();
        let paths =
            Paths { own: dir.path().join("none.jsonl"), ledger_dir: dir.path().join("none"), shell_files: vec![bash] };
        assert_eq!(History::load(&paths).entries[0].text, "echo real-newest");
    }

    #[test]
    fn zsh_command_starting_with_a_colon_keeps_its_text() {
        // The first two are what a zsh without EXTENDED_HISTORY writes for these commands.
        let e = parse_zsh(
            ": > build.log; make\n: ${EDITOR:=vi}; echo $EDITOR\n: 1795498100:0;: > build.log; make\n: inf:0;x\n",
        );
        let got: Vec<_> = e.iter().map(|e| (e.text.as_str(), e.ts)).collect();
        assert_eq!(
            got,
            [
                (": > build.log; make", None),
                (": ${EDITOR:=vi}; echo $EDITOR", None),
                (": > build.log; make", Some(1795498100.0)),
                (": inf:0;x", None),
            ]
        );
    }

    #[test]
    fn search_survives_queries_made_of_pattern_syntax() {
        let h = History {
            entries: vec![
                entry("git status", Some(3.0), Some("/x")),
                entry("", Some(2.5), None),
                entry("echo 'a' !b ^c $d \\e", Some(2.0), None),
                entry("multi\nline\n\u{1f389} \u{e0}\u{301}", Some(1.0), None),
            ],
            ledger_skipped: 0,
            ..History::default()
        };
        for q in [
            "!",
            "^",
            "$",
            "'",
            "\\",
            "^$",
            "!^",
            "'!",
            " ! ",
            "!!",
            "^^git",
            "git$",
            "\\ ",
            "\u{301}",
            "\0",
            "a b !c ^d e$",
        ] {
            let r = h.search(q, Some("/x"));
            assert!(r.len() <= h.entries.len(), "{q:?}");
        }
        assert_eq!(h.search("^git", None)[0].text, "git status");
    }

    #[test]
    fn append_recovers_from_a_last_record_cut_at_any_byte() {
        let dir = tmp();
        let p = dir.path().join("history.jsonl");
        append_own(&p, "keep-1", Some("/a")).unwrap();
        append_own(&p, "keep-2 \u{e0} \u{2014} \u{1f389} \"q\" \\ \n second line\ttab", Some("/b \u{e9}")).unwrap();
        let whole = std::fs::read(&p).unwrap();
        let first_len = whole.iter().position(|&b| b == b'\n').unwrap() + 1;
        // Every way a crash, a full disk or a kill can leave the second record,
        // then a tail of NUL bytes as a journalled file system may leave it.
        let mut cases: Vec<Vec<u8>> = (first_len..whole.len()).map(|cut| whole[..cut].to_vec()).collect();
        cases.push([&whole[..whole.len() - 7], &[0u8; 4096][..]].concat());
        cases.push([&whole[..], &[0u8; 512][..]].concat());
        for (i, bytes) in cases.iter().enumerate() {
            std::fs::write(&p, bytes).unwrap();
            append_own(&p, "after-crash", None).unwrap();
            let texts: Vec<_> = read_own(&p).into_iter().map(|e| e.text).collect();
            assert_eq!(texts.first().map(String::as_str), Some("keep-1"), "case {i}");
            assert_eq!(texts.last().map(String::as_str), Some("after-crash"), "case {i}");
            assert!(texts.len() == 2 || (texts.len() == 3 && texts[1].starts_with("keep-2")), "case {i}: {texts:?}");
        }
    }

    const WORKERS: usize = 6;
    const PER_WORKER: usize = 120;

    fn worker_text(worker: usize, i: usize) -> String {
        // From a few bytes to well past PIPE_BUF and a page, with a newline and
        // multi-byte characters so a split write would show.
        let pad = "\u{e9}x\n".repeat((i * 37 + worker * 11) % 3000);
        format!("w{worker}:{i}:{pad}:end")
    }

    /// Not a test of its own: `processes_appending_at_once_never_tear_a_record`
    /// re-runs this test binary with these variables set, once per worker.
    #[test]
    #[ignore = "helper process for processes_appending_at_once_never_tear_a_record"]
    fn append_worker() {
        let (Ok(path), Ok(worker)) = (std::env::var("PERSIST_APPEND_FILE"), std::env::var("PERSIST_APPEND_WORKER"))
        else {
            return;
        };
        let worker: usize = worker.parse().unwrap();
        for i in 0..PER_WORKER {
            append_own(Path::new(&path), &worker_text(worker, i), Some("/w")).unwrap();
        }
    }

    #[test]
    fn processes_appending_at_once_never_tear_a_record() {
        let dir = tmp();
        let p = dir.path().join("shared dir/history.jsonl");
        let exe = std::env::current_exe().unwrap();
        let children: Vec<_> = (0..WORKERS)
            .map(|w| {
                std::process::Command::new(&exe)
                    .args(["--exact", "history::tests::append_worker", "--ignored", "--test-threads=1"])
                    .env("PERSIST_APPEND_FILE", &p)
                    .env("PERSIST_APPEND_WORKER", w.to_string())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let expected: HashSet<String> =
            (0..WORKERS).flat_map(|w| (0..PER_WORKER).map(move |i| worker_text(w, i))).collect();
        // A reader running against the writers sees only whole records.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (p, stop, expected) = (p.clone(), stop.clone(), expected.clone());
            std::thread::spawn(move || {
                let mut reads = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) || reads == 0 {
                    for e in read_own(&p) {
                        assert!(
                            expected.contains(&e.text),
                            "a partial record was read: {:?}",
                            &e.text[..e.text.len().min(40)]
                        );
                    }
                    reads += 1;
                }
                reads
            })
        };
        for mut c in children {
            assert!(c.wait().unwrap().success(), "a worker failed");
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
        let raw = std::fs::read(&p).unwrap();
        let lines: Vec<_> = raw.split(|&b| b == b'\n').filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), WORKERS * PER_WORKER, "one line per record, none merged or lost");
        let got = read_own(&p);
        assert_eq!(got.len(), WORKERS * PER_WORKER, "every line is a readable record");
        assert_eq!(got.iter().map(|e| e.text.clone()).collect::<HashSet<_>>(), expected);
        // Each worker's records stay in the order it wrote them.
        for w in 0..WORKERS {
            let prefix = format!("w{w}:");
            let order: Vec<usize> = got
                .iter()
                .filter(|e| e.text.starts_with(&prefix))
                .map(|e| e.text.split(':').nth(1).unwrap().parse().unwrap())
                .collect();
            assert_eq!(order, (0..PER_WORKER).collect::<Vec<_>>());
        }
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

    #[test]
    fn source_cache_reuses_unchanged_files_and_invalidates_on_change_or_delete() {
        let dir = tmp();
        let own = dir.path().join("history.jsonl");
        let bash = dir.path().join(".bash_history");
        std::fs::write(&own, "{\"v\":1,\"ts\":10.0,\"text\":\"own-1\",\"cwd\":null}\n").unwrap();
        std::fs::write(&bash, "#5\nbash-1\n").unwrap();
        let paths = Paths { own: own.clone(), ledger_dir: dir.path().join("none"), shell_files: vec![bash.clone()] };

        let mut cache = SourceCache::default();
        let first = History::load_with_cache(&paths, &mut cache, Duration::ZERO);
        assert_eq!(cache.hits, 0);
        assert_eq!(first.entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["own-1", "bash-1"]);

        // Second load with unchanged metadata serves both files from cache.
        let second = History::load_with_cache(&paths, &mut cache, Duration::ZERO);
        assert_eq!(cache.hits, 2);
        assert_eq!(second.entries, first.entries);

        // Appending invalidates only the modified file while the other stays cached.
        append_own(&own, "own-2", Some("/w")).unwrap();
        let third = History::load_with_cache(&paths, &mut cache, Duration::ZERO);
        assert_eq!(cache.hits, 3, "bash stayed cached while own reloaded");
        assert_eq!(third.entries[0].text, "own-2");
        assert_eq!(third.entries[1].text, "own-1");

        // Deleting a shell file clears its cached entries cleanly.
        std::fs::remove_file(&bash).unwrap();
        let fourth = History::load_with_cache(&paths, &mut cache, Duration::ZERO);
        assert!(!fourth.entries.iter().any(|e| e.text == "bash-1"));
    }

    #[test]
    fn source_cache_never_serves_stale_data_within_racy_window() {
        let dir = tmp();
        let bash = dir.path().join(".bash_history");
        std::fs::write(&bash, "echo aaa\n").unwrap();
        let paths = Paths {
            own: dir.path().join("none.jsonl"),
            ledger_dir: dir.path().join("none"),
            shell_files: vec![bash.clone()],
        };
        let mut cache = SourceCache::default();
        let h1 = History::load_with_cache(&paths, &mut cache, CACHE_RACY_WINDOW);
        assert_eq!(h1.entries[0].text, "echo aaa");

        // Same-length overwrite inside the coarse mtime tick must still be read fresh.
        std::fs::write(&bash, "echo bbb\n").unwrap();
        let h2 = History::load_with_cache(&paths, &mut cache, CACHE_RACY_WINDOW);
        assert_eq!(cache.hits, 0, "freshly written files bypass cache during racy window");
        assert_eq!(h2.entries[0].text, "echo bbb");
    }

    #[test]
    fn merge_dedupes_across_sources_and_preserves_tie_breaking() {
        let m = merge(vec![
            Entry { text: "shared".into(), ts: Some(100.0), cwd: None, source: Source::Shell },
            Entry { text: "shared".into(), ts: Some(100.0), cwd: Some("/led".into()), source: Source::Ledger },
            Entry { text: "shared".into(), ts: Some(100.0), cwd: Some("/cmp".into()), source: Source::Composer },
            Entry { text: "untimed".into(), ts: None, cwd: None, source: Source::Shell },
            Entry { text: "untimed".into(), ts: None, cwd: Some("/later".into()), source: Source::Shell },
            Entry { text: "older".into(), ts: Some(50.0), cwd: None, source: Source::Composer },
        ]);
        assert_eq!(m.len(), 3);
        assert_eq!((m[0].text.as_str(), m[0].source, m[0].cwd.as_deref()), ("shared", Source::Composer, Some("/cmp")));
        assert_eq!(m[1].text, "older");
        assert_eq!((m[2].text.as_str(), m[2].cwd.as_deref()), ("untimed", Some("/later")));
    }

    #[test]
    fn search_empty_query_partitions_same_cwd_preserving_recency() {
        let h = History {
            entries: vec![
                entry("a", Some(4.0), Some("/other")),
                entry("b", Some(3.0), Some("/here")),
                entry("c", Some(2.0), None),
                entry("d", Some(1.0), Some("/here")),
            ],
            ledger_skipped: 0,
            ..History::default()
        };
        let got: Vec<_> = h.search("   ", Some("/here")).into_iter().map(|e| e.text.as_str()).collect();
        assert_eq!(got, ["b", "d", "a", "c"]);
        let plain: Vec<_> = h.search("", None).into_iter().map(|e| e.text.as_str()).collect();
        assert_eq!(plain, ["a", "b", "c", "d"]);
    }

    #[test]
    fn unmetafy_owned_skips_copy_for_plain_bytes_and_decodes_metafied() {
        let plain = b"git status\n".to_vec();
        let ptr = plain.as_ptr();
        let out = unmetafy_owned(plain);
        assert_eq!(out.as_ptr(), ptr, "plain bytes reuse the existing allocation");
        assert_eq!(unmetafy_owned(b"a\xc3\x83\x80b".to_vec()), "a\u{e0}b".as_bytes());
    }

    /// What `search` must return, worked out from scratch: score every entry,
    /// sort them all, keep the best.
    fn ranked_from_scratch(h: &History, query: &str, cwd: Option<&str>) -> Vec<String> {
        let pat = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut all: Vec<_> = h
            .entries
            .iter()
            .filter_map(|e| {
                let score = pat.score(Utf32Str::new(&e.text, &mut Vec::new()), &mut matcher)?;
                Some((score + if cwd.is_some() && e.cwd.as_deref() == cwd { CWD_BONUS } else { 0 }, &e.text))
            })
            .collect();
        all.sort_by_key(|(score, _)| std::cmp::Reverse(*score)); // stable: recency breaks ties
        all.into_iter().take(MAX_RESULTS).map(|(_, text)| text.clone()).collect()
    }

    fn mixed_history(n: usize) -> History {
        let texts = [
            "git commit -m",
            "Git Commit",
            "cargo test",
            "écrire à",
            "echo $HOME!",
            "it's a^b\\c",
            "日本 git",
            "e\u{301}t",
        ];
        let entries = (0..n)
            .map(|i| entry(&format!("{} {}", texts[i % texts.len()], i * 31 % 97), None, [None, Some("/w")][i / 3 % 2]))
            .collect();
        History { entries, ..History::default() }
    }

    #[test]
    fn typing_and_deleting_give_the_same_results_as_a_fresh_search() {
        let h = mixed_history(2_000);
        // Every way a query can stop narrowing the one before: fzf syntax, escapes,
        // capitals (smart case), accents, spaces, and text beyond ASCII.
        let queries = [
            "git com 1",
            "gIt",
            "GIT",
            "!git",
            "git !com",
            "^git 4",
            "'git",
            "1$",
            "1$2",
            "a\\ b",
            "it's",
            "e\u{301}t",
            "écr",
            "ec a",
            "日本 g",
            "  git",
            "git  4",
            "zzz",
            "$HOME!",
        ];
        for cwd in [None, Some("/w")] {
            for query in queries {
                let ends: Vec<_> = query.char_indices().map(|(i, c)| i + c.len_utf8()).collect();
                for &end in ends.iter().chain(ends.iter().rev()) {
                    let typed = &query[..end];
                    if typed.trim().is_empty() {
                        continue;
                    }
                    let got: Vec<_> = h.search(typed, cwd).into_iter().map(|e| e.text.clone()).collect();
                    assert_eq!(got, ranked_from_scratch(&h, typed, cwd), "{typed:?} in {cwd:?}");
                }
            }
        }
    }

    #[test]
    fn pasting_and_deleting_words_give_the_same_results_as_a_fresh_search() {
        let h = mixed_history(2_000);
        for query in [
            "g",
            "git co 1",
            "git ",
            "git",
            "git co",
            "git com 1 2",
            "gi",
            "git com 1 2",
            "car",
            "cargo t 4 ",
            "Git C",
            "git c",
        ] {
            let got: Vec<_> = h.search(query, Some("/w")).into_iter().map(|e| e.text.clone()).collect();
            assert_eq!(got, ranked_from_scratch(&h, query, Some("/w")), "{query:?}");
        }
    }

    #[test]
    fn a_plain_query_narrows_and_fzf_syntax_does_not() {
        assert!(narrows("gi", "git"));
        assert!(narrows("git", "git c"));
        for (shorter, longer) in
            [("gi", "g"), ("gi", "got"), ("!a", "!ab"), ("a", "a$"), ("a$", "a$b"), ("a\\", "a\\ "), ("e", "e\u{301}")]
        {
            assert!(!narrows(shorter, longer), "{shorter:?} -> {longer:?}");
        }
    }

    #[test]
    fn remembered_queries_are_bounded_and_dropped_when_the_entries_change() {
        let mut h = mixed_history(100);
        let long = "g".repeat(MAX_STEPS * 2);
        for end in 1..=long.len() {
            h.search(&long[..end], None);
        }
        assert_eq!(h.typed.borrow().len(), MAX_STEPS);
        assert!(!h.search("git", None).is_empty());
        h.entries.truncate(1);
        assert_eq!(h.search("git", None).len(), 1);
        h.search("", None);
        assert!(h.typed.borrow().is_empty());
    }
}
