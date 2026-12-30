//! rex-composer: a multi-line composer that sends text to another Rex pane.
//! See README.md and docs/DESIGN.md.

mod app;
mod clipboard;
mod editor;
mod history;
mod ledger;
mod pipe;
mod proc;
mod rex;
mod send;
mod target;
mod ui;

use anyhow::{Context, Result};
use app::{After, App, Config};
use clap::Parser;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, KeyCode,
    KeyEventKind, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use history::Paths;
use notify::{RecursiveMode, Watcher};
use rex::{Rex, RexCli};
use send::ConfirmMode;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;
use target::TargetInfo;

#[derive(Parser)]
#[command(version, about = "Multi-line composer for Rex. Launched by the Lua plugin in a split.")]
struct Args {
    /// Block ID of the pane to write to (block:<uuid>).
    #[arg(long)]
    target: String,
    /// Session ID that holds the target (session:<uuid>).
    #[arg(long)]
    session: String,
    /// What to do after a send.
    #[arg(long, value_enum, default_value = "close")]
    after: After,
    /// When to ask before sending.
    #[arg(long, value_enum, default_value = "auto")]
    confirm: ConfirmMode,
    /// Plain Enter only pastes; Ctrl+O presses Enter in the target too.
    #[arg(long)]
    no_enter: bool,
    /// Pause between the paste and the Enter key, in milliseconds.
    #[arg(long, default_value_t = 80)]
    enter_delay_ms: u64,
    /// Extra process names to treat as agents (besides claude, codex, gemini, opencode).
    #[arg(long = "agent")]
    agents: Vec<String>,
    /// rex-ledger data directory (default: <data dir>/rex-ledger).
    #[arg(long)]
    ledger_dir: Option<PathBuf>,
    /// The composer's own history file (default: <data dir>/rex-composer/history.jsonl).
    #[arg(long)]
    history_file: Option<PathBuf>,
    /// Shell history file to read (bash, zsh or fish format); repeatable. Replaces the defaults.
    #[arg(long = "shell-history")]
    shell_history: Vec<PathBuf>,
    /// Never write the composer's own history file. By default sends are also
    /// not recorded when the target is neither a shell nor an agent, or the
    /// text starts with a space.
    #[arg(long)]
    no_history: bool,
    /// Do not read shell history files at all.
    #[arg(long)]
    no_shell_history: bool,
    /// Leave mouse capture off, so the terminal's own selection and copy work.
    #[arg(long)]
    no_mouse: bool,
    /// Let long lines scroll sideways instead of wrapping them.
    #[arg(long)]
    no_wrap: bool,
    /// Editor mode: "auto", "builtin", "edit", "msedit", "micro", "fresh", or a custom command.
    #[arg(long, default_value = "auto")]
    editor: String,
    /// Send the text on stdin once, without an editor, and exit. A send that
    /// would need a confirmation is refused. Exit status: 0 sent, 1 not sent,
    /// 3 not sent because it needs a confirmation, 4 pasted but Enter failed.
    #[arg(long, conflicts_with_all = ["after", "editor", "no_mouse"])]
    stdin: bool,
}

fn validate_rex_id(raw: &str, prefix: &str, flag: &str) -> Result<(), String> {
    let Some(rest) = raw.strip_prefix(prefix) else {
        return Err(format!("{flag} must start with {prefix:?} (got {raw:?})"));
    };
    if rest.is_empty() || rest.chars().any(|c| c.is_whitespace() || c.is_ascii_control()) {
        return Err(format!("{flag} has an invalid identifier (got {raw:?})"));
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    SCRIPTED.store(args.stdin, Ordering::Relaxed);
    if let Err(msg) = validate_rex_id(&args.target, "block:", "--target") {
        refuse(&msg);
    }
    if let Err(msg) = validate_rex_id(&args.session, "session:", "--session") {
        refuse(&msg);
    }
    if std::env::var("REX_BLOCK").is_ok_and(|b| b == args.target) {
        refuse(&format!("target {} is this composer's own pane", args.target));
    }
    let mut paths = Paths::defaults();
    if let Some(p) = args.ledger_dir {
        paths.ledger_dir = p;
    }
    if let Some(p) = args.history_file {
        paths.own = p;
    }
    if args.no_shell_history {
        paths.shell_files.clear();
    } else if !args.shell_history.is_empty() {
        paths.shell_files = args.shell_history;
    }
    let mut agents: Vec<String> = target::DEFAULT_AGENTS.iter().map(|s| s.to_string()).collect();
    agents.extend(args.agents.iter().map(|a| a.to_lowercase()));

    let active_dir = active_dir_for(&paths.own);
    let rex = RexCli::new(args.session.clone(), args.target.clone());
    if args.stdin {
        if std::io::stdin().is_terminal() {
            refuse("--stdin reads the text from a pipe or a file, and stdin is a terminal");
        }
        let cfg = pipe::Config {
            confirm: args.confirm,
            enter: !args.no_enter,
            enter_delay: Duration::from_millis(args.enter_delay_ms),
            agents,
            own_history: paths.own,
            record_history: !args.no_history,
        };
        let sent = pipe::run(std::io::stdin().lock(), &cfg, &rex, || is_active_composer(&active_dir, &args.target));
        if let Err(failure) = sent {
            eprintln!("rex-composer: {}", failure.message());
            std::process::exit(failure.exit_code());
        }
        return Ok(());
    }
    let probe = rex.process();
    // The hotkey pressed inside a composer targets that composer's block, which
    // is not this sidecar's own block, so the guard above cannot see it. On
    // macOS, `/usr/bin/login` can also mask the child's name in `process`, so
    // check both `process` and our own active-block marker.
    if probe.as_ref().is_ok_and(target::is_composer) || is_active_composer(&active_dir, &args.target) {
        refuse(&format!(
            "target {} is another rex-composer; run the action from the pane you want to type into",
            args.target
        ));
    }
    let active_guard =
        std::env::var("REX_BLOCK").ok().filter(|b| !b.is_empty()).and_then(|b| ActiveGuard::register(&active_dir, &b));
    let editor_choice = match editor::resolve_editor(&args.editor) {
        Ok(choice) => choice,
        Err(msg) => refuse(&msg),
    };
    if let editor::EditorChoice::External(resolved) = editor_choice {
        let ext_cfg = editor::ExternalConfig {
            after: args.after,
            confirm: args.confirm,
            enter: !args.no_enter,
            enter_delay: Duration::from_millis(args.enter_delay_ms),
            agents,
            paths,
            record_history: !args.no_history,
        };
        tidy_on_signals();
        match editor::run_external(&resolved, &ext_cfg, &rex) {
            Err(e) => refuse(&format!("{e:#}")),
            Ok(Some(kept)) => {
                eprintln!("rex-composer: not sent; draft saved to {}", kept.display());
                std::thread::sleep(NOTICE);
            }
            Ok(None) => {}
        }
        return Ok(());
    }
    let first = probe.map(|p| target::classify(&p, &agents)).map_err(|e| format!("{e:#}"));
    let mut app = App::new(
        Config {
            after: args.after,
            confirm: args.confirm,
            enter: !args.no_enter,
            enter_delay: Duration::from_millis(args.enter_delay_ms),
            agents,
            paths,
            record_history: !args.no_history,
        },
        TargetInfo::unknown(),
    );
    app.set_wrap(!args.no_wrap);
    app.on_target_update(first);

    // Keep the header current: poll the target's foreground process.
    let (tx, rx) = mpsc::channel();
    let poller = rex.clone();
    let poll_agents = app.agents().to_vec();
    let poller_handle = std::thread::spawn(move || {
        let mut delay = Duration::from_secs(2);
        loop {
            std::thread::sleep(delay);
            let info = poller.process().map(|p| target::classify(&p, &poll_agents)).map_err(|e| format!("{e:#}"));
            delay = if info.is_ok() { Duration::from_secs(2) } else { (delay * 2).min(Duration::from_secs(30)) };
            if tx.send(info).is_err() {
                break;
            }
        }
    });

    // Mark history stale when the ledger or our own file changes.
    let _watcher = watch(&app);

    app.clipboard = Box::new(clipboard::SystemClipboard);
    let result = run(&mut app, &rex, &rx, &poller_handle, !args.no_mouse);
    // A signal ended the loop. Report it as the stuck path in `stop_on_signals`
    // does, now that the terminal is restored and the draft saved.
    let signal = STOP_SIGNAL.load(Ordering::SeqCst);
    if signal != 0 && result.is_ok() {
        drop(active_guard);
        std::process::exit(128 + signal);
    }
    result
}

/// The split closes as soon as we exit, so a last message stays up this long.
const NOTICE: Duration = Duration::from_secs(6);

/// Set with `--stdin`: no split closes on the message, and a script is waiting.
static SCRIPTED: AtomicBool = AtomicBool::new(false);

/// Print why we cannot go on, and exit.
fn refuse(msg: &str) -> ! {
    // `exit` runs no destructors, so the marker would stay behind.
    remove_active_marker();
    eprintln!("rex-composer: {msg}");
    if !SCRIPTED.load(Ordering::Relaxed) {
        std::thread::sleep(NOTICE);
    }
    std::process::exit(1);
}

fn should_mark_history_dirty(kind: &notify::EventKind) -> bool {
    !matches!(kind, notify::EventKind::Access(_))
}

fn watch(app: &App) -> Option<notify::RecommendedWatcher> {
    let flag = app.history_dirty.clone();
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && should_mark_history_dirty(&ev.kind)
        {
            flag.store(true, Ordering::Relaxed);
        }
    })
    .ok()?;
    let mut watching = false;
    let own_dir = app.paths().own.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_path_buf());
    let [ledger_commands, ledger_flat] = ledger::command_dirs(&app.paths().ledger_dir);
    for dir in [ledger_commands, ledger_flat].into_iter().chain(own_dir) {
        watching |= w.watch(&dir, RecursiveMode::NonRecursive).is_ok();
    }
    watching.then_some(w)
}

/// Set once the keyboard enhancement flags were pushed, so a panic hook (which
/// cannot see the guard) pops them only when needed.
static ENHANCED: AtomicBool = AtomicBool::new(false);

/// Undo everything this program changed about the terminal, except what
/// `ratatui::restore()` already handles. Safe to call more than once.
fn restore_extras() {
    if ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
    }
    let _ = execute!(std::io::stdout(), DisableBracketedPaste, DisableMouseCapture);
}

/// Owns the terminal modes. Dropping it restores raw mode, the alternate
/// screen, bracketed paste and the kitty keyboard flags, on every exit path
/// (normal return, `?` error, unwinding panic).
struct TerminalGuard;

impl TerminalGuard {
    /// Takes the terminal first, then builds the guard before anything that can
    /// fail, so no `?` ever sits between `ratatui::init()` and a guard.
    fn enter() -> Result<(Self, ratatui::DefaultTerminal)> {
        // Checked first: with stdout redirected, raw mode still succeeds through
        // stdin or /dev/tty, and the editor would be drawn into the file or pipe.
        anyhow::ensure!(std::io::stdout().is_terminal(), "stdout is not a terminal, and the editor is drawn there");
        // `try_init`, not `init`: that one panics when there is no terminal to take.
        let terminal = match ratatui::try_init() {
            Ok(terminal) => terminal, // also installs a panic hook that restores raw mode and the screen
            Err(e) => {
                // Raw mode is on when a later step failed. Not `try_restore()`:
                // it writes to the stdout that has just failed.
                let _ = crossterm::terminal::disable_raw_mode();
                return Err(e).context("could not take over the terminal");
            }
        };
        let guard = TerminalGuard;
        // Chain ours in front: ratatui's hook does not know about the modes below.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_extras();
            previous(info);
        }));
        Ok((guard, terminal))
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_extras();
        // Not `restore()`: it panics when stderr is gone along with the terminal.
        let _ = ratatui::try_restore();
    }
}

/// Holds the unsent draft and writes it to the drafts directory when dropped,
/// so a closed pane, an error or a panic does not lose it. Sending or discarding
/// clears it.
struct Rescue(Arc<Mutex<String>>);

impl Rescue {
    fn set(&self, text: String) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = text;
    }

    fn save(&self, dir: &std::path::Path) -> Option<PathBuf> {
        let text = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        if text.trim().is_empty() {
            return None;
        }
        let draft = editor::DraftFile::create_in(dir).ok()?;
        std::fs::write(draft.path(), text).ok()?;
        Some(draft.keep())
    }
}

impl Drop for Rescue {
    fn drop(&mut self) {
        self.save(&editor::drafts_dir());
    }
}

/// How long the event loop has to notice a signal before the process ends anyway.
const STOP_GRACE: Duration = Duration::from_secs(1);

/// The signal that set `stop`, or 0. `main` exits with it once the loop has ended.
static STOP_SIGNAL: AtomicI32 = AtomicI32::new(0);

/// SIGTERM and SIGHUP (pane closed, process killed) set `stop`, so the loop ends
/// normally. It may not get there: crossterm's `poll` never returns once the
/// terminal is gone, which would leave a busy process behind.
/// SIGINT is handled the same way: raw mode turns Ctrl+C into a key, so it only
/// arrives from outside (`kill -INT`), and its default action would skip all of this.
fn stop_on_signals(stop: Arc<AtomicBool>, draft: Arc<Mutex<String>>) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT]) else { return };
    std::thread::spawn(move || {
        let Some(signal) = signals.forever().next() else { return };
        STOP_SIGNAL.store(signal, Ordering::SeqCst);
        stop.store(true, Ordering::Relaxed);
        std::thread::sleep(STOP_GRACE);
        drop(Rescue(draft));
        // On its own thread: the stuck loop may hold stdout.
        std::thread::spawn(|| {
            restore_extras();
            let _ = ratatui::try_restore();
        });
        std::thread::sleep(Duration::from_millis(200));
        // `main` never gets to drop its guard on this path.
        remove_active_marker();
        std::process::exit(128 + signal);
    });
}

/// With an external editor the terminal is the editor's to restore, but the
/// default action for these signals (the pane was closed mid-edit) runs no
/// destructors: the active marker and a never-saved draft file would stay behind.
/// Ctrl+C and Ctrl+\ belong to the editor while it runs. They are handled, not
/// ignored, because the editor would inherit an ignored signal.
fn tidy_on_signals() {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
    let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT, SIGQUIT]) else { return };
    std::thread::spawn(move || {
        let ends_us = |signal: &i32| !(matches!(*signal, SIGINT | SIGQUIT) && editor::take_interrupt());
        let Some(signal) = signals.forever().find(ends_us) else { return };
        remove_active_marker();
        editor::discard_unsaved_draft();
        std::process::exit(128 + signal);
    });
}

#[cfg(unix)]
fn stdin_hung_up() -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    let mut pfd = libc::pollfd { fd: libc::STDIN_FILENO, events: 0, revents: 0 };
    // SAFETY: pfd is a valid stack-allocated pollfd for stdin.
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
}

#[cfg(not(unix))]
fn stdin_hung_up() -> bool {
    false
}

/// Watches stdin for terminal hangup (`POLLHUP`/`POLLERR`/`POLLNVAL`) with
/// `events = 0`, so the kernel never wakes this thread for normal input and it
/// never steals bytes from crossterm. If the PTY master closes without sending
/// SIGHUP (e.g. under a detached session) — even while the main thread is
/// blocked inside `crossterm::terminal::supports_keyboard_enhancement()` — this
/// sets `stop` and, if the main thread is still stuck after a brief grace
/// period, rescues the draft, cleans up the active marker, and exits cleanly.
#[cfg(unix)]
fn watch_terminal_hangup(stop: Arc<AtomicBool>, draft: Arc<Mutex<String>>) {
    if !std::io::stdin().is_terminal() {
        return;
    }
    std::thread::spawn(move || {
        loop {
            let mut pfd = libc::pollfd { fd: libc::STDIN_FILENO, events: 0, revents: 0 };
            // SAFETY: pfd is a valid stack-allocated pollfd for stdin.
            let rc = unsafe { libc::poll(&mut pfd, 1, -1) };
            if rc < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            if rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                stop.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(250));
                drop(Rescue(draft));
                remove_active_marker();
                let signal = STOP_SIGNAL.load(Ordering::SeqCst);
                std::process::exit(if signal != 0 { 128 + signal } else { 0 });
            }
        }
    });
}

#[cfg(not(unix))]
fn watch_terminal_hangup(_stop: Arc<AtomicBool>, _draft: Arc<Mutex<String>>) {}

/// Maximum queued input events drained per frame before redrawing.
const MAX_EVENTS_PER_FRAME: usize = 64;

/// True when handling `ev` may block in a `rex` RPC or exit, so the rescue
/// snapshot should be synced before dispatching it.
fn may_submit_or_exit(ev: &Event) -> bool {
    matches!(
        ev,
        Event::Key(k)
            if k.kind != KeyEventKind::Release
                && matches!(
                    k.code,
                    KeyCode::Enter
                        | KeyCode::Esc
                        | KeyCode::Char('o' | 'O' | 'y' | 'Y' | 'c' | 'C')
                )
    )
}

/// Apply one terminal event to `app`. Returns true when the UI needs a redraw.
fn apply_event(app: &mut App, rex: &dyn Rex, ev: Event) -> bool {
    match ev {
        Event::Key(k) => {
            if k.kind == KeyEventKind::Release {
                return false;
            }
            app.on_key(k, rex);
            true
        }
        Event::Paste(s) => {
            app.on_paste(&s);
            true
        }
        Event::Mouse(m) => {
            app.on_mouse(m);
            true
        }
        Event::Resize(_, _) => true,
        _ => false,
    }
}

/// Apply a background target refresh and report whether anything rendered changed.
fn apply_target_update(app: &mut App, update: Result<TargetInfo, String>) -> bool {
    let changed = match &update {
        Ok(info) => app.target != *info || app.target_error.is_some(),
        Err(e) => app.target_error.as_deref().and_then(|s| s.strip_prefix("Cannot reach target: ")) != Some(e.as_str()),
    };
    app.on_target_update(update);
    changed
}

fn run(
    app: &mut App,
    rex: &dyn Rex,
    rx: &mpsc::Receiver<Result<TargetInfo, String>>,
    poller: &JoinHandle<()>,
    mouse: bool,
) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let rescue = Rescue(Arc::default());
    stop_on_signals(stop.clone(), rescue.0.clone());
    watch_terminal_hangup(stop.clone(), rescue.0.clone());
    let (_guard, mut terminal) = TerminalGuard::enter()?;
    execute!(std::io::stdout(), EnableBracketedPaste)?;
    if mouse {
        execute!(std::io::stdout(), EnableMouseCapture)?;
    }
    // UNTESTED on a real GUI keyboard: asks for the kitty keyboard protocol so
    // Shift+Enter is distinguishable from Enter. Rex answered the query during
    // prototyping; Alt+Enter and Ctrl+J remain as fallbacks.
    if crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false) {
        execute!(std::io::stdout(), PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
        ENHANCED.store(true, Ordering::SeqCst);
    }
    let mut poller_reported = false;
    let mut hung_up = false;
    let mut dirty = true;
    let mut draft_dirty = true;
    while !app.quit && !stop.load(Ordering::Relaxed) {
        if draft_dirty {
            rescue.set(app.unsent_text());
            draft_dirty = false;
        }
        if stdin_hung_up() {
            hung_up = true;
            break;
        }
        if dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            dirty = false;
        }
        if event::poll(Duration::from_millis(150))? {
            for i in 0..MAX_EVENTS_PER_FRAME {
                if i > 0 && !event::poll(Duration::ZERO)? {
                    break;
                }
                let ev = event::read()?;
                let resize = matches!(ev, Event::Resize(_, _));
                if draft_dirty && may_submit_or_exit(&ev) {
                    rescue.set(app.unsent_text());
                    draft_dirty = false;
                }
                if apply_event(app, rex, ev) {
                    dirty = true;
                    draft_dirty = true;
                }
                if std::mem::take(&mut app.drop_queued_input) {
                    while event::poll(Duration::ZERO)? {
                        event::read()?;
                    }
                    break;
                }
                if app.quit || stop.load(Ordering::Relaxed) || resize {
                    break;
                }
            }
        }
        while let Ok(update) = rx.try_recv() {
            if apply_target_update(app, update) {
                dirty = true;
            }
        }
        if poller.is_finished() && !poller_reported {
            // A panic in the poller thread would otherwise leave a stale header.
            poller_reported = true;
            app.status = Some("Target refresh stopped; the header may be stale".into());
            dirty = true;
        }
    }
    rescue.set(app.unsent_text());
    if hung_up {
        // Save before leaving: the PTY is gone, so dropping `terminal` would
        // try to write show_cursor and eprintln to a dead stderr.
        rescue.save(&editor::drafts_dir());
        std::mem::forget(terminal);
    }
    Ok(())
}

fn active_dir_for(own_history: &std::path::Path) -> PathBuf {
    own_history.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new(".")).join("active")
}

fn sanitize_block_id(block_id: &str) -> String {
    block_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

fn pid_alive(pid: u32) -> bool {
    // 0 and anything that does not fit a pid_t are no process; as a signed value
    // they would address a process group instead.
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        // EPERM: it exists but belongs to someone else, which is still alive.
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn is_active_composer(active_dir: &std::path::Path, target_block: &str) -> bool {
    let path = active_dir.join(sanitize_block_id(target_block));
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Ok(pid) = raw.trim().parse::<u32>() else {
        return false;
    };
    if pid_alive(pid) {
        true
    } else {
        let _ = std::fs::remove_file(path);
        false
    }
}

struct ActiveGuard {
    path: PathBuf,
}

/// The marker this process registered, for the exits that run no destructors:
/// `refuse`, and the signal thread when the event loop is stuck.
static ACTIVE_MARKER: Mutex<Option<PathBuf>> = Mutex::new(None);

fn remove_active_marker() {
    if let Some(path) = ACTIVE_MARKER.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = std::fs::remove_file(path);
    }
}

impl ActiveGuard {
    fn register(active_dir: &std::path::Path, block_id: &str) -> Option<Self> {
        // Runs before the first history write, so it is what creates the data directory.
        history::private_dir(active_dir).ok()?;
        let path = active_dir.join(sanitize_block_id(block_id));
        std::fs::write(&path, std::process::id().to_string()).ok()?;
        *ACTIVE_MARKER.lock().unwrap_or_else(PoisonError::into_inner) = Some(path.clone());
        Some(Self { path })
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut marker = ACTIVE_MARKER.lock().unwrap_or_else(PoisonError::into_inner);
        if marker.as_ref() == Some(&self.path) {
            *marker = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_guard_detects_live_composer_and_cleans_up_on_drop() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let active_dir = dir.path().join("active");
        {
            let _g = ActiveGuard::register(&active_dir, "block:123").unwrap();
            assert!(is_active_composer(&active_dir, "block:123"));
            assert!(!is_active_composer(&active_dir, "block:other"));
        }
        assert!(!is_active_composer(&active_dir, "block:123"));
    }

    #[cfg(unix)]
    #[test]
    fn registering_creates_a_private_data_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let data = dir.path().join("data");
        let _g = ActiveGuard::register(&data.join("active"), "block:1").unwrap();
        assert_eq!(std::fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn rescue_saves_an_unsent_draft_once_and_skips_a_blank_one() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let rescue = Rescue(Arc::default());
        assert_eq!(rescue.save(dir.path()), None);
        rescue.set("keep me".into());
        let path = rescue.save(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "keep me");
        assert_eq!(rescue.save(dir.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn liveness_check_counts_other_users_processes_and_rejects_bad_pids() {
        assert!(pid_alive(std::process::id()));
        assert!(pid_alive(1), "init exists even when it is not ours (EPERM)");
        assert!(!pid_alive(0));
        // Cast to a signed pid these would signal a process group, not probe one.
        assert!(!pid_alive(u32::MAX));
        assert!(!pid_alive(i32::MAX as u32 + 1));
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let active_dir = dir.path().join("active");
        std::fs::create_dir_all(&active_dir).unwrap();
        let marker = active_dir.join(sanitize_block_id("block:init"));
        std::fs::write(&marker, "1").unwrap();
        assert!(is_active_composer(&active_dir, "block:init"));
        assert!(marker.exists(), "a live marker is not deleted");
    }

    #[test]
    fn stale_active_marker_is_ignored_and_removed() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let active_dir = dir.path().join("active");
        std::fs::create_dir_all(&active_dir).unwrap();
        let marker = active_dir.join(sanitize_block_id("block:stale"));
        std::fs::write(&marker, "999999999").unwrap();
        assert!(!is_active_composer(&active_dir, "block:stale"));
        assert!(!marker.exists());
    }

    #[test]
    fn validate_rex_id_accepts_prefixed_ids_and_rejects_malformed() {
        assert!(validate_rex_id("block:00000000-0000-7000-8000-00000000000b", "block:", "--target").is_ok());
        assert!(validate_rex_id("block:target", "block:", "--target").is_ok());
        assert!(validate_rex_id("session:s", "session:", "--session").is_ok());
        assert!(validate_rex_id("block:", "block:", "--target").is_err());
        assert!(validate_rex_id("session:s", "block:", "--target").is_err());
        assert!(validate_rex_id("block:a b", "block:", "--target").is_err());
        assert!(validate_rex_id("block:a\nb", "block:", "--target").is_err());
        assert!(validate_rex_id("", "session:", "--session").is_err());
    }

    #[test]
    fn watch_ignores_read_access_events_and_marks_writes_dirty() {
        use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind};
        assert!(!should_mark_history_dirty(&notify::EventKind::Access(AccessKind::Any)));
        assert!(should_mark_history_dirty(&notify::EventKind::Create(CreateKind::File)));
        assert!(should_mark_history_dirty(&notify::EventKind::Modify(ModifyKind::Any)));
        assert!(should_mark_history_dirty(&notify::EventKind::Remove(RemoveKind::File)));
        assert!(should_mark_history_dirty(&notify::EventKind::Any));
    }

    #[test]
    fn apply_target_update_reports_dirty_only_when_state_changes() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let paths = Paths { own: dir.path().join("h.jsonl"), ledger_dir: dir.path().join("none"), shell_files: vec![] };
        let cfg = Config {
            after: After::Close,
            confirm: ConfirmMode::Auto,
            enter: true,
            enter_delay: Duration::ZERO,
            agents: vec![],
            paths,
            record_history: true,
        };
        let mut target = TargetInfo::unknown();
        target.name = "bash".into();
        target.kind = target::Kind::Shell;
        let mut app = App::new(cfg, target.clone());

        assert!(!apply_target_update(&mut app, Ok(target.clone())), "unchanged target skips redraw");
        assert!(apply_target_update(&mut app, Err("down".into())), "first outage marks dirty");
        assert!(!apply_target_update(&mut app, Err("down".into())), "identical outage error skips redraw");
        assert!(apply_target_update(&mut app, Err("timeout".into())), "new error marks dirty");
        assert!(apply_target_update(&mut app, Ok(target.clone())), "recovery clears error and marks dirty");
        assert!(!apply_target_update(&mut app, Ok(target)), "steady recovered target skips redraw");
    }
}
