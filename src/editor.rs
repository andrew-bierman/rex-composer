//! External terminal editor resolution, draft lifecycle, and delivery.

use crate::app::After;
use crate::history::{self, Paths};
use crate::rex::Rex;
use crate::send::{self, ConfirmMode, SendError};
use crate::target;
use anyhow::{Context, Result};
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const AUTO_EDITORS: &[&str] = &["edit", "msedit", "micro", "fresh"];
const SYSTEM_FALLBACK_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];
static DRAFT_COUNTER: AtomicU64 = AtomicU64::new(0);
/// The draft the editor has open now, for `discard_unsaved_draft`.
static OPEN_DRAFT: Mutex<Option<PathBuf>> = Mutex::new(None);
/// `run_external` is at work, so Ctrl+C is not for this process (see `take_interrupt`).
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Ctrl+C was pressed; `prompt_confirm` takes it as a no.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

struct SearchEnv<'a> {
    path_env: Option<&'a OsStr>,
    home: Option<&'a OsStr>,
    amber_prefix: Option<&'a OsStr>,
    xdg_data_home: Option<&'a OsStr>,
    system_fallbacks: &'a [&'a Path],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEditor {
    pub program: PathBuf,
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorChoice {
    Builtin,
    External(ResolvedEditor),
}

pub struct ExternalConfig {
    pub after: After,
    pub confirm: ConfirmMode,
    pub enter: bool,
    pub enter_delay: Duration,
    pub agents: Vec<String>,
    pub paths: Paths,
    pub record_history: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalOutcome {
    Delivered(usize),
    Cancelled,
    Empty,
}

/// Resolve the `--editor` setting using `PATH` and standard user/Homebrew bin
/// directories so it works under minimal launchd/systemd `PATH=/usr/bin:/bin`.
pub fn resolve_editor(spec: &str) -> Result<EditorChoice, String> {
    resolve_editor_with(
        spec,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("VISUAL").as_deref(),
        std::env::var_os("EDITOR").as_deref(),
    )
}

fn resolve_editor_with(
    spec: &str,
    path_env: Option<&OsStr>,
    home: Option<&OsStr>,
    visual: Option<&OsStr>,
    editor_env: Option<&OsStr>,
) -> Result<EditorChoice, String> {
    resolve_editor_in(
        spec,
        path_env,
        home,
        std::env::var_os("AMBER_PREFIX").as_deref(),
        std::env::var_os("XDG_DATA_HOME").as_deref(),
        visual,
        editor_env,
    )
}

fn resolve_editor_in(
    spec: &str,
    path_env: Option<&OsStr>,
    home: Option<&OsStr>,
    amber_prefix: Option<&OsStr>,
    xdg_data_home: Option<&OsStr>,
    visual: Option<&OsStr>,
    editor_env: Option<&OsStr>,
) -> Result<EditorChoice, String> {
    let system_fallbacks: Vec<&Path> = SYSTEM_FALLBACK_DIRS.iter().map(Path::new).collect();
    let env = SearchEnv { path_env, home, amber_prefix, xdg_data_home, system_fallbacks: &system_fallbacks };
    resolve_editor_with_env(spec, &env, visual, editor_env)
}

fn resolve_editor_with_env(
    spec: &str,
    env: &SearchEnv<'_>,
    visual: Option<&OsStr>,
    editor_env: Option<&OsStr>,
) -> Result<EditorChoice, String> {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("builtin") {
        return Ok(EditorChoice::Builtin);
    }
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        for name in AUTO_EDITORS {
            if let Some(resolved) = resolve_command_in(name, env, true) {
                return Ok(EditorChoice::External(resolved));
            }
        }
        for env_val in [visual, editor_env].into_iter().flatten() {
            let s = env_val.to_string_lossy();
            if let Some(resolved) = resolve_command_in(&s, env, false) {
                return Ok(EditorChoice::External(resolved));
            }
        }
        return Ok(EditorChoice::Builtin);
    }
    resolve_command_in(trimmed, env, false)
        .map(EditorChoice::External)
        .ok_or_else(|| format!("external editor `{trimmed}` not found"))
}

fn expand_home(raw: &str, home: Option<&OsStr>) -> String {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(h) = home.filter(|h| !h.is_empty())
    {
        return Path::new(h).join(rest).to_string_lossy().into_owned();
    }
    raw.to_owned()
}

fn has_path_sep(s: &str) -> bool {
    s.contains('/') || s.contains(std::path::MAIN_SEPARATOR)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_command_in(cmd_spec: &str, env: &SearchEnv<'_>, automatic: bool) -> Option<ResolvedEditor> {
    let trimmed = cmd_spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let whole_expanded = expand_home(trimmed, env.home);
    if has_path_sep(&whole_expanded) {
        let whole_path = PathBuf::from(&whole_expanded);
        if is_executable_file(&whole_path) {
            return Some(ResolvedEditor { program: whole_path, extra_args: vec![] });
        }
    }

    // Quotes work as in a shell, which is how git and others read $EDITOR.
    let words =
        shlex::split(trimmed).unwrap_or_else(|| trimmed.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
    let mut parts = words.into_iter();
    let raw_prog = parts.next()?;
    let extra_args: Vec<String> = parts.collect();
    let prog = expand_home(&raw_prog, env.home);

    if has_path_sep(&prog) {
        let p = PathBuf::from(&prog);
        return is_executable_file(&p).then_some(ResolvedEditor { program: p, extra_args });
    }

    // Skip Arch's edit -> ex line editor only during automatic discovery.
    // Keep searching for Microsoft Edit under the user's install prefix.
    let usable = |candidate: &Path| {
        is_executable_file(candidate)
            && !(automatic
                && prog == "edit"
                && std::fs::read_link(candidate).is_ok_and(|p| p.file_name() == Some(OsStr::new("ex"))))
    };
    let mut seen_dirs = std::collections::HashSet::new();
    if let Some(paths) = env.path_env {
        for dir in std::env::split_paths(paths) {
            if !seen_dirs.insert(dir.clone()) {
                continue;
            }
            let candidate = dir.join(&prog);
            if usable(&candidate) {
                return Some(ResolvedEditor { program: candidate, extra_args });
            }
        }
    }

    let mut fallbacks = Vec::new();
    if let Some(ap) = env.amber_prefix.filter(|p| !p.is_empty()) {
        fallbacks.push(Path::new(ap).join("bin"));
    }
    if let Some(xdg) = env.xdg_data_home.filter(|p| !p.is_empty()) {
        fallbacks.push(Path::new(xdg).join("rex/plugins/.amber/bin"));
    }
    if let Some(h) = env.home.filter(|h| !h.is_empty()) {
        let h = Path::new(h);
        fallbacks.push(h.join(".local/share/rex/plugins/.amber/bin"));
        fallbacks.push(h.join(".local/bin"));
        fallbacks.push(h.join(".cargo/bin"));
    }
    fallbacks.extend(env.system_fallbacks.iter().map(|dir| dir.to_path_buf()));

    for dir in fallbacks {
        if !seen_dirs.insert(dir.clone()) {
            continue;
        }
        let candidate = dir.join(&prog);
        if usable(&candidate) {
            return Some(ResolvedEditor { program: candidate, extra_args });
        }
    }
    None
}

/// Cache directory for temporary external-editor drafts (`~/.cache/rex-composer/drafts`).
pub fn drafts_dir() -> PathBuf {
    drafts_dir_with(
        std::env::var_os("XDG_CACHE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
        directories::BaseDirs::new().as_ref().map(|b| b.cache_dir()),
    )
}

fn drafts_dir_with(xdg_cache_home: Option<&OsStr>, home: Option<&OsStr>, platform_cache: Option<&Path>) -> PathBuf {
    if let Some(d) = xdg_cache_home.filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("rex-composer").join("drafts");
    }
    if let Some(h) = home.filter(|h| !h.is_empty()) {
        return PathBuf::from(h).join(".cache").join("rex-composer").join("drafts");
    }
    platform_cache.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".cache")).join("rex-composer").join("drafts")
}

/// Owned temporary draft file that is removed when dropped, unless kept.
pub struct DraftFile {
    path: PathBuf,
    keep: bool,
}

impl DraftFile {
    pub fn create_in(dir: &Path) -> Result<Self> {
        history::private_dir(dir).with_context(|| format!("creating drafts dir {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(dir)
                && meta.permissions().mode() & 0o077 != 0
            {
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        }

        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let pid = std::process::id();
        for _ in 0..16 {
            let seq = DRAFT_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("draft-{pid}-{nanos}-{seq}.md"));
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            match opts.open(&path) {
                Ok(_) => return Ok(Self { path, keep: false }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).with_context(|| format!("creating draft file {}", path.display())),
            }
        }
        anyhow::bail!("could not allocate unique draft file in {}", dir.display())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Leave the file on disk: it holds the only copy of unsent text. The new
    /// name says that no editor has it open any more (see `drafts::is_free`).
    pub fn keep(mut self) -> PathBuf {
        self.keep = true;
        let name = self.path.file_name().and_then(OsStr::to_str).unwrap_or_default();
        let saved = self.path.with_file_name(name.replacen("draft-", "saved-", 1));
        if std::fs::rename(&self.path, &saved).is_ok() { saved } else { self.path.clone() }
    }
}

impl Drop for DraftFile {
    fn drop(&mut self) {
        {
            let mut open = OPEN_DRAFT.lock().unwrap_or_else(PoisonError::into_inner);
            if open.as_ref() == Some(&self.path) {
                *open = None;
            }
        }
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Error context for a send whose text did reach the target.
#[derive(Debug)]
struct PastedWithoutEnter;

impl std::fmt::Display for PastedWithoutEnter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pasted draft, but pressing Enter in target pane failed")
    }
}

pub fn deliver_draft<F>(raw: &str, cfg: &ExternalConfig, rex: &dyn Rex, mut confirm_fn: F) -> Result<ExternalOutcome>
where
    F: FnMut(&str) -> bool,
{
    // Some editors start a file with a byte order mark. It is not part of the text.
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if send::normalize(raw).is_none() {
        return Ok(ExternalOutcome::Empty);
    }
    let reply = rex.process().context("probing target process")?;
    let modes = rex.modes().context("probing target terminal modes")?;
    let target_info = target::classify(&reply, &cfg.agents);
    let Some(plan) = send::plan(raw, &target_info, &modes, cfg.confirm, cfg.enter) else {
        return Ok(ExternalOutcome::Empty);
    };
    if let Some(reason) = &plan.confirm {
        if !confirm_fn(reason) {
            return Ok(ExternalOutcome::Cancelled);
        }
        // The answer only covers the target and risk it named.
        let reply = rex.process().context("probing target process")?;
        let modes = rex.modes().context("probing target terminal modes")?;
        let now = target::classify(&reply, &cfg.agents);
        let same_plan = send::plan(raw, &now, &modes, cfg.confirm, cfg.enter).as_ref() == Some(&plan);
        anyhow::ensure!(send::same_target(&target_info, &now) && same_plan, "the target changed before you confirmed");
    }
    match send::execute(rex, &plan, cfg.enter_delay) {
        Ok(()) => {
            if history::should_record(&plan.text, &target_info.kind, modes.bracketed_paste, cfg.record_history) {
                let _ = history::append_own(&cfg.paths.own, &plan.text, target_info.cwd.as_deref());
            }
            Ok(ExternalOutcome::Delivered(plan.text.lines().count()))
        }
        Err(SendError::Paste(e)) => Err(e).context("pasting draft to target pane"),
        Err(SendError::Enter(e)) => {
            if history::should_record(&plan.text, &target_info.kind, modes.bracketed_paste, cfg.record_history) {
                let _ = history::append_own(&cfg.paths.own, &plan.text, target_info.cwd.as_deref());
            }
            Err(e).context(PastedWithoutEnter)
        }
    }
}

/// Take a SIGINT or SIGQUIT from the terminal while an external edit is under
/// way. Returns false when there is none, and the signal should end the process.
///
/// The editor shares our foreground process group. Vim, vi and any `:!command`
/// leave Ctrl+C as a signal, so it arrives here too, and dying from it would
/// close the pane under a running editor. git ignores both signals for the same
/// reason.
pub fn take_interrupt() -> bool {
    INTERRUPTED.store(true, Ordering::SeqCst);
    RUNNING.load(Ordering::SeqCst)
}

fn prompt_confirm(reason: &str) -> bool {
    INTERRUPTED.store(false, Ordering::SeqCst); // pressed in the editor, not here
    // The terminal is in line mode, so whatever was typed while the editor closed
    // or the target was probed waits to be read. It is not an answer to a question
    // that was not on screen. A stdin that is not a terminal is left alone.
    #[cfg(unix)]
    // SAFETY: tcflush takes no pointers, and fails with ENOTTY off a terminal.
    unsafe {
        libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
    eprint!("rex-composer: {reason}. Send anyway? [y/N] ");
    let _ = io::stderr().flush();
    // Read on a thread: a handled signal restarts the read, so Ctrl+C would not end it.
    // After Ctrl+C the thread stays in the read, and the process is about to exit.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = tx.send(io::stdin().read_line(&mut line).map(|_| line));
    });
    let line = loop {
        if INTERRUPTED.load(Ordering::SeqCst) {
            eprintln!();
            return false;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(line)) => break line,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    };
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Edit and send drafts. Returns the draft's path when the user declined to send
/// it; an error about unsent text names the path too.
pub fn run_external(editor: &ResolvedEditor, cfg: &ExternalConfig, rex: &dyn Rex) -> Result<Option<PathBuf>> {
    RUNNING.store(true, Ordering::SeqCst);
    let result = run_external_in(editor, cfg, rex, &drafts_dir(), prompt_confirm);
    RUNNING.store(false, Ordering::SeqCst);
    result
}

/// Remove the draft the editor has open if no text was ever saved into it.
/// For a signal that ends the process (the pane was closed mid-edit): no
/// destructor runs then, and the empty file would stay in the drafts directory.
/// A draft with text in it is the user's and stays.
pub fn discard_unsaved_draft() {
    let Some(path) = OPEN_DRAFT.lock().unwrap_or_else(PoisonError::into_inner).take() else { return };
    if std::fs::read(&path).is_ok_and(|bytes| bytes.trim_ascii().is_empty()) {
        let _ = std::fs::remove_file(path);
    }
}

fn run_external_in(
    editor: &ResolvedEditor,
    cfg: &ExternalConfig,
    rex: &dyn Rex,
    dir: &Path,
    confirm_fn: fn(&str) -> bool,
) -> Result<Option<PathBuf>> {
    loop {
        let draft = DraftFile::create_in(dir)?;
        *OPEN_DRAFT.lock().unwrap_or_else(PoisonError::into_inner) = Some(draft.path().to_path_buf());
        let status = Command::new(&editor.program)
            .args(&editor.extra_args)
            .arg(draft.path())
            .status()
            .with_context(|| format!("launching editor `{}`", editor.program.display()))?;
        if !status.success() {
            let _ = rex.focus_origin();
            // An exit code is the user's cancel (`:cq`). No code means a signal
            // killed the editor, and the file may hold what they had saved.
            let crashed = status.code().is_none();
            let has_text = std::fs::read_to_string(draft.path()).is_ok_and(|t| !t.trim().is_empty());
            return Ok((crashed && has_text).then(|| draft.keep()));
        }
        let outcome = std::fs::read_to_string(draft.path())
            .context("reading draft file")
            .and_then(|raw| deliver_draft(&raw, cfg, rex, confirm_fn));
        match outcome {
            Ok(ExternalOutcome::Delivered(_)) if cfg.after == After::Stay => {}
            Ok(ExternalOutcome::Delivered(_) | ExternalOutcome::Empty) => {
                let _ = rex.focus_origin();
                return Ok(None);
            }
            Ok(ExternalOutcome::Cancelled) => {
                let _ = rex.focus_origin();
                return Ok(Some(draft.keep()));
            }
            // The text is already in the target; a saved copy would invite a second paste.
            Err(e) if e.is::<PastedWithoutEnter>() => return Err(e),
            Err(e) => return Err(e.context(format!("not sent; draft saved to {}", draft.keep().display()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::{Kind, Modes, Proc, ProcessReply};
    use std::cell::RefCell;

    fn make_exec(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }

    struct MockRex {
        reply: RefCell<ProcessReply>,
        modes: Modes,
        pasted: RefCell<Vec<String>>,
        enters: RefCell<usize>,
        /// Name of the call that fails, if any.
        fail: &'static str,
    }

    impl MockRex {
        fn shell() -> Self {
            Self {
                reply: RefCell::new(ProcessReply {
                    foreground: Some(Proc {
                        name: Some("bash".into()),
                        cwd: Some("/work".into()),
                        ..Default::default()
                    }),
                    child: None,
                    home: None,
                }),
                modes: Modes { bracketed_paste: true },
                pasted: RefCell::new(vec![]),
                enters: RefCell::new(0),
                fail: "",
            }
        }
        fn check(&self, call: &str) -> Result<()> {
            anyhow::ensure!(self.fail != call, "{call} down");
            Ok(())
        }
    }

    impl Rex for MockRex {
        fn process(&self) -> Result<ProcessReply> {
            self.check("process")?;
            Ok(self.reply.borrow().clone())
        }
        fn modes(&self) -> Result<Modes> {
            Ok(self.modes.clone())
        }
        fn paste(&self, text: &str) -> Result<()> {
            self.check("paste")?;
            self.pasted.borrow_mut().push(text.to_string());
            Ok(())
        }
        fn press_enter(&self) -> Result<()> {
            self.check("enter")?;
            *self.enters.borrow_mut() += 1;
            Ok(())
        }
        fn focus_origin(&self) -> Result<()> {
            Ok(())
        }
    }

    fn test_cfg(root: &Path) -> ExternalConfig {
        ExternalConfig {
            after: After::Close,
            confirm: ConfirmMode::Auto,
            enter: true,
            enter_delay: Duration::from_millis(0),
            agents: vec![],
            paths: Paths { own: root.join("history.jsonl"), ledger_dir: root.join("ledger"), shell_files: vec![] },
            record_history: true,
        }
    }

    #[test]
    fn resolve_priority_prefers_edit_then_micro_then_fresh_then_visual_editor() {
        let base = std::env::temp_dir();
        let _ = base; // avoid /tmp in actual writes; use CARGO_TARGET_DIR or cache
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-editor-prio");
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join(".local/bin");
        let fresh = make_exec(&bin, "fresh");
        let nano = make_exec(&bin, "my-nano");

        // Only fresh + EDITOR=my-nano -> picks fresh over EDITOR
        let chosen = resolve_editor_with(
            "auto",
            Some(OsStr::new("/usr/bin:/bin")),
            Some(root.as_os_str()),
            None,
            Some(nano.as_os_str()),
        )
        .unwrap();
        assert_eq!(chosen, EditorChoice::External(ResolvedEditor { program: fresh, extra_args: vec![] }));

        // Add micro -> picks micro over fresh
        let micro = make_exec(&bin, "micro");
        let chosen = resolve_editor_with(
            "auto",
            Some(OsStr::new("/usr/bin:/bin")),
            Some(root.as_os_str()),
            None,
            Some(nano.as_os_str()),
        )
        .unwrap();
        assert_eq!(chosen, EditorChoice::External(ResolvedEditor { program: micro, extra_args: vec![] }));

        // Add edit -> picks edit over micro
        let edit = make_exec(&bin, "edit");
        let chosen = resolve_editor_with(
            "auto",
            Some(OsStr::new("/usr/bin:/bin")),
            Some(root.as_os_str()),
            None,
            Some(nano.as_os_str()),
        )
        .unwrap();
        assert_eq!(chosen, EditorChoice::External(ResolvedEditor { program: edit, extra_args: vec![] }));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_minimal_path_finds_local_bin_and_cargo_bin_and_builtin_override() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-editor-minpath");
        let _ = std::fs::remove_dir_all(&root);
        let cargo_bin = root.join(".cargo/bin");
        let custom = make_exec(&cargo_bin, "custom-ed");

        let chosen = resolve_editor_with(
            "custom-ed --wait",
            Some(OsStr::new("/usr/bin:/bin")),
            Some(root.as_os_str()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            chosen,
            EditorChoice::External(ResolvedEditor { program: custom, extra_args: vec!["--wait".into()] })
        );

        assert_eq!(
            resolve_editor_with("builtin", Some(OsStr::new("/usr/bin:/bin")), Some(root.as_os_str()), None, None)
                .unwrap(),
            EditorChoice::Builtin
        );

        assert!(
            resolve_editor_with(
                "missing-editor-xyz",
                Some(OsStr::new("/usr/bin:/bin")),
                Some(root.as_os_str()),
                None,
                None
            )
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn draft_file_created_in_cache_dir_and_cleaned_up_on_drop() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-editor-draft");
        let _ = std::fs::remove_dir_all(&root);
        let dir = drafts_dir_with(None, Some(root.as_os_str()), None);
        assert_eq!(dir, root.join(".cache/rex-composer/drafts"));

        let created_path = {
            let draft = DraftFile::create_in(&dir).unwrap();
            assert!(draft.path().starts_with(&dir));
            assert!(draft.path().is_file());
            draft.path().to_path_buf()
        };
        assert!(!created_path.exists(), "draft file should be removed on drop");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_and_cancelled_drafts_are_noops_and_valid_draft_delivers() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-editor-deliver");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let cfg = test_cfg(&root);
        let rex = MockRex::shell();

        assert_eq!(deliver_draft("   \n\t ", &cfg, &rex, |_| true).unwrap(), ExternalOutcome::Empty);
        assert!(rex.pasted.borrow().is_empty());

        // Non-shell target triggers confirm; declining cancels delivery.
        let mut other_rex = MockRex::shell();
        other_rex.reply.get_mut().foreground = Some(Proc { name: Some("python".into()), ..Default::default() });
        assert_eq!(target::classify(&other_rex.reply.borrow(), &[]).kind, Kind::Other);
        assert_eq!(deliver_draft("print(1)", &cfg, &other_rex, |_| false).unwrap(), ExternalOutcome::Cancelled);
        assert!(other_rex.pasted.borrow().is_empty());

        // Valid multiline draft to shell delivers and records history.
        let out = deliver_draft("echo one\necho two\n", &cfg, &rex, |_| true).unwrap();
        assert_eq!(out, ExternalOutcome::Delivered(2));
        assert_eq!(rex.pasted.borrow().as_slice(), &["echo one\necho two"]);
        assert_eq!(*rex.enters.borrow(), 1);
        assert!(cfg.paths.own.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_byte_order_mark_the_editor_wrote_is_not_sent() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let cfg = test_cfg(dir.path());
        let rex = MockRex::shell();
        assert_eq!(deliver_draft("\u{feff}echo hi\r\n", &cfg, &rex, |_| true).unwrap(), ExternalOutcome::Delivered(1));
        assert_eq!(rex.pasted.borrow().as_slice(), &["echo hi"]);
        // A file holding nothing but the mark is an empty draft.
        assert_eq!(deliver_draft("\u{feff}\n", &cfg, &rex, |_| true).unwrap(), ExternalOutcome::Empty);
        assert_eq!(rex.pasted.borrow().len(), 1);
    }

    #[test]
    fn confirmation_does_not_carry_over_to_a_different_target() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let rex = MockRex::shell();
        let shell = rex.reply.replace(serde_json::from_str(r#"{"foreground":{"name":"sudo"}}"#).unwrap());
        let sudo_exits = |_: &str| {
            rex.reply.replace(shell.clone());
            true
        };
        let err = deliver_draft("hunter2", &test_cfg(dir.path()), &rex, sudo_exits).unwrap_err();
        assert!(err.to_string().contains("target changed"), "{err}");
        assert!(rex.pasted.borrow().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_crashed_editor_leaves_the_saved_draft_on_disk() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        // `sh -c SCRIPT DRAFT` passes the draft as $0.
        let ed = ResolvedEditor {
            program: "/bin/sh".into(),
            extra_args: vec!["-c".into(), "echo saved > \"$0\"; kill -9 $$".into()],
        };
        let rex = MockRex::shell();
        let kept = run_external_in(&ed, &test_cfg(dir.path()), &rex, dir.path(), |_| true).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "saved\n");
        assert!(rex.pasted.borrow().is_empty());
    }

    #[test]
    fn editor_arguments_may_be_quoted() {
        let got = resolve_editor_with("/bin/sh -c 'set tw=72' \"\"", None, None, None, None).unwrap();
        let EditorChoice::External(ed) = got else { panic!("{got:?}") };
        assert_eq!(ed.extra_args, ["-c", "set tw=72", ""]);
    }

    #[test]
    fn external_editor_nonzero_exit_is_noop_and_cleans_draft() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-editor-nonzero");
        let _ = std::fs::remove_dir_all(&root);
        let drafts = root.join("drafts");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let failing = bin.join("fail-ed");
        std::fs::write(&failing, "#!/bin/sh\necho 'unsaved' > \"$1\"\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let cfg = test_cfg(&root);
        let rex = MockRex::shell();
        let ed = ResolvedEditor { program: failing, extra_args: vec![] };
        run_external_in(&ed, &cfg, &rex, &drafts, |_| true).unwrap();
        assert!(rex.pasted.borrow().is_empty());
        assert_eq!(*rex.enters.borrow(), 0);
        assert_eq!(std::fs::read_dir(&drafts).unwrap().count(), 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Runs an editor that writes `bytes` (a printf format), then returns the
    /// result and the contents of every draft left behind.
    #[cfg(unix)]
    fn edit_and_send(bytes: &str, rex: &MockRex, confirm: fn(&str) -> bool) -> (Result<Option<PathBuf>>, Vec<Vec<u8>>) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let program = dir.path().join("ed");
        std::fs::write(&program, format!("#!/bin/sh\nprintf '{bytes}' > \"$1\"\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let drafts = dir.path().join("drafts");
        let ed = ResolvedEditor { program, extra_args: vec![] };
        let result = run_external_in(&ed, &test_cfg(dir.path()), rex, &drafts, confirm);
        let left = std::fs::read_dir(&drafts).unwrap().map(|f| std::fs::read(f.unwrap().path()).unwrap()).collect();
        (result, left)
    }

    #[cfg(unix)]
    #[test]
    fn unsent_drafts_stay_on_disk_and_the_error_says_where() {
        for fail in ["process", "paste"] {
            let rex = MockRex { fail, ..MockRex::shell() };
            let (result, left) = edit_and_send("long prompt", &rex, |_| true);
            let err = format!("{:#}", result.unwrap_err());
            assert!(err.contains("draft saved to") && err.contains(".md") && err.contains(fail), "{err}");
            assert_eq!(left, [b"long prompt"], "{fail}");
        }
        let (result, left) = edit_and_send("caf\\351", &MockRex::shell(), |_| true);
        assert!(result.is_err());
        assert_eq!(left, [b"caf\xe9"], "text we cannot decode is still the user's");
    }

    #[cfg(unix)]
    #[test]
    fn declined_draft_is_kept_and_delivered_or_pasted_ones_are_not() {
        let mut vim = MockRex::shell();
        vim.reply.get_mut().foreground = Some(Proc { name: Some("vim".into()), ..Default::default() });
        let (result, left) = edit_and_send("text", &vim, |_| false);
        assert!(result.unwrap().is_some());
        assert_eq!(left, [b"text"]);

        let (result, left) = edit_and_send("text", &MockRex::shell(), |_| true);
        assert!(result.unwrap().is_none());
        assert!(left.is_empty());

        let no_enter = MockRex { fail: "enter", ..MockRex::shell() };
        let (result, left) = edit_and_send("text", &no_enter, |_| true);
        assert!(format!("{:#}", result.unwrap_err()).contains("pressing Enter"));
        assert_eq!(no_enter.pasted.borrow().len(), 1);
        assert!(left.is_empty(), "the text already landed");
    }

    #[test]
    fn resolve_auto_falls_back_to_builtin_when_env_unset_and_nvim_absent() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-editor-fallback");
        let _ = std::fs::remove_dir_all(&root);
        let fake_usr_bin = root.join("usr-bin");
        // Even with vi/vim/nano on minimal PATH, auto falls back to builtin when
        // edit/msedit/micro/fresh, $VISUAL/$EDITOR, and nvim are absent.
        make_exec(&fake_usr_bin, "vim");
        make_exec(&fake_usr_bin, "vi");
        make_exec(&fake_usr_bin, "nano");

        let system_fallbacks = [fake_usr_bin.as_path()];
        let env = SearchEnv {
            path_env: Some(fake_usr_bin.as_os_str()),
            home: Some(root.as_os_str()),
            amber_prefix: None,
            xdg_data_home: None,
            system_fallbacks: &system_fallbacks,
        };

        let chosen = resolve_editor_with_env("auto", &env, None, None).unwrap();
        assert_eq!(chosen, EditorChoice::Builtin);

        // If $EDITOR=nvim but nvim is missing, auto still falls back to builtin.
        let chosen_missing_env = resolve_editor_with_env("auto", &env, None, Some(OsStr::new("nvim"))).unwrap();
        assert_eq!(chosen_missing_env, EditorChoice::Builtin);

        // Explicit editor=nvim errors cleanly when nvim is absent.
        assert!(resolve_editor_with_env("nvim", &env, None, None).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_finds_amber_prefix_and_default_amber_bin_under_minimal_path() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-editor-amber");
        let _ = std::fs::remove_dir_all(&root);
        let amber_prefix = root.join("custom-amber");
        let default_amber_bin = root.join(".local/share/rex/plugins/.amber/bin");
        let from_amber_prefix = make_exec(&amber_prefix.join("bin"), "micro");
        let from_default_amber = make_exec(&default_amber_bin, "fresh");

        let chosen_prefix = resolve_editor_in(
            "micro",
            Some(OsStr::new("/usr/bin:/bin")),
            Some(root.as_os_str()),
            Some(amber_prefix.as_os_str()),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            chosen_prefix,
            EditorChoice::External(ResolvedEditor { program: from_amber_prefix, extra_args: vec![] })
        );

        let chosen_default = resolve_editor_in(
            "fresh",
            Some(OsStr::new("/usr/bin:/bin")),
            Some(root.as_os_str()),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            chosen_default,
            EditorChoice::External(ResolvedEditor { program: from_default_amber, extra_args: vec![] })
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn draft_file_drop_clears_open_draft_tracking_and_protects_kept_draft() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let kept_path = {
            let draft = DraftFile::create_in(dir.path()).unwrap();
            let path = draft.path().to_path_buf();
            *OPEN_DRAFT.lock().unwrap_or_else(PoisonError::into_inner) = Some(path.clone());
            // Even an empty kept draft must not be removed by a late signal cleanup
            // once `DraftFile` has been dropped.
            draft.keep()
        };
        assert_ne!(OPEN_DRAFT.lock().unwrap_or_else(PoisonError::into_inner).as_ref(), Some(&kept_path));
        discard_unsaved_draft();
        assert!(kept_path.exists(), "kept draft survives late signal cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn create_in_creates_private_drafts_dir_and_tightens_existing_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let fresh = dir.path().join("new-drafts");
        let _d1 = DraftFile::create_in(&fresh).unwrap();
        assert_eq!(std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777, 0o700);

        let loose = dir.path().join("loose-drafts");
        std::fs::create_dir_all(&loose).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _d2 = DraftFile::create_in(&loose).unwrap();
        assert_eq!(std::fs::metadata(&loose).unwrap().permissions().mode() & 0o777, 0o700);
    }
}
