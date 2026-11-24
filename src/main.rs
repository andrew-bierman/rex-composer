//! rex-composer: a multi-line composer that sends text to another Rex pane.
//! See README.md and docs/DESIGN.md.

mod app;
mod history;
mod ledger;
mod rex;
mod send;
mod target;
mod ui;

use anyhow::{Result, bail};
use app::{After, App, Config};
use clap::Parser;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use history::Paths;
use notify::{RecursiveMode, Watcher};
use rex::{Rex, RexCli};
use send::ConfirmMode;
use std::path::PathBuf;
use std::sync::mpsc;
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
}

fn main() -> Result<()> {
    let args = Args::parse();
    if std::env::var("REX_BLOCK").is_ok_and(|b| b == args.target) {
        bail!("target {} is this composer's own pane", args.target);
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

    let rex = RexCli { session: args.session.clone(), target: args.target.clone() };
    let first = rex.process().map(|p| target::classify(&p, &agents));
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
        first.as_ref().map(Clone::clone).unwrap_or_else(|_| TargetInfo::unknown()),
    );
    if let Err(e) = first {
        app.status = Some(format!("Cannot reach target: {e}"));
    }

    // Keep the header current: poll the target's foreground process.
    let (tx, rx) = mpsc::channel();
    let poller = RexCli { session: args.session, target: args.target };
    let poll_agents = app.agents().to_vec();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let info = poller.process().map(|p| target::classify(&p, &poll_agents)).map_err(|e| e.to_string());
            if tx.send(info).is_err() {
                break;
            }
        }
    });

    // Mark history stale when the ledger or our own file changes.
    let _watcher = watch(&app);

    run(&mut app, &rex, &rx)
}

fn watch(app: &App) -> Option<notify::RecommendedWatcher> {
    let flag = app.history_dirty.clone();
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if res.is_ok() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    })
    .ok()?;
    let mut watching = false;
    let own_dir = app.paths().own.parent().map(|p| p.to_path_buf());
    for dir in [Some(app.paths().ledger_dir.clone()), own_dir].into_iter().flatten() {
        watching |= w.watch(&dir, RecursiveMode::NonRecursive).is_ok();
    }
    watching.then_some(w)
}

fn run(app: &mut App, rex: &dyn Rex, rx: &mpsc::Receiver<Result<TargetInfo, String>>) -> Result<()> {
    let mut terminal = ratatui::init();
    execute!(std::io::stdout(), EnableBracketedPaste)?;
    // UNTESTED on a real GUI keyboard: asks for the kitty keyboard protocol so
    // Shift+Enter is distinguishable from Enter. Rex answered the query in the
    // spike; Alt+Enter and Ctrl+J remain as fallbacks.
    let enhanced = crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false);
    if enhanced {
        execute!(std::io::stdout(), PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
    }
    let result = (|| -> Result<()> {
        while !app.quit {
            terminal.draw(|f| ui::draw(f, app))?;
            if event::poll(Duration::from_millis(150))? {
                match event::read()? {
                    Event::Key(k) => app.on_key(k, rex),
                    Event::Paste(s) => app.on_paste(&s),
                    _ => {}
                }
            }
            while let Ok(update) = rx.try_recv() {
                match update {
                    Ok(info) => app.target = info,
                    Err(e) => app.status = Some(format!("Cannot reach target: {e}")),
                }
            }
        }
        Ok(())
    })();
    if enhanced {
        let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
    }
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}
