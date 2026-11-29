//! Composer state and key handling. No terminal I/O here: everything goes
//! through the `Rex` trait so the behaviour is unit-testable.

use crate::history::{self, Entry, History, Paths};
use crate::rex::Rex;
use crate::send::{self, ConfirmMode, Plan};
use crate::target::{self, TargetInfo};
use clap::ValueEnum;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui_textarea::{CursorMove, TextArea};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum After {
    /// Refocus the origin pane and exit (the pane closes with the process).
    Close,
    /// Clear the editor and wait for the next command.
    Stay,
}

pub struct Config {
    pub after: After,
    pub confirm: ConfirmMode,
    /// Whether plain Enter also presses Enter in the target.
    pub enter: bool,
    pub enter_delay: Duration,
    pub agents: Vec<String>,
    pub paths: Paths,
    /// False with `--no-history`: nothing is written to the composer's file.
    pub record_history: bool,
}

pub struct Search {
    pub query: String,
    pub selected: usize,
    pub results: Vec<Entry>,
}

pub enum Mode {
    Compose,
    Search(Search),
    Confirm(Plan),
    /// The text was pasted but Enter failed. Only Enter may be retried;
    /// pasting again would duplicate the text in the target.
    EnterRetry(Plan),
}

pub const MAX_RESULTS: usize = 200;

pub struct App {
    pub editor: TextArea<'static>,
    pub mode: Mode,
    pub target: TargetInfo,
    pub status: Option<String>,
    pub quit: bool,
    cfg: Config,
    history: History,
    /// Set by the file watcher; the history reloads lazily when search opens.
    pub history_dirty: Arc<AtomicBool>,
    /// Position while browsing with Up/Down, and the draft to restore.
    browse: Option<(usize, String)>,
    discard_armed: bool,
}

pub fn new_editor() -> TextArea<'static> {
    let mut ed = TextArea::default();
    ed.set_cursor_line_style(ratatui::style::Style::default());
    ed.set_placeholder_text("Type a command or prompt. Enter sends, Shift+Enter adds a line, Ctrl+R searches history.");
    ed
}

impl App {
    pub fn new(cfg: Config, target: TargetInfo) -> Self {
        Self {
            editor: new_editor(),
            mode: Mode::Compose,
            target,
            status: None,
            quit: false,
            history: History::load(&cfg.paths),
            history_dirty: Arc::new(AtomicBool::new(false)),
            cfg,
            browse: None,
            discard_armed: false,
        }
    }

    pub fn paths(&self) -> &Paths {
        &self.cfg.paths
    }

    pub fn agents(&self) -> &[String] {
        &self.cfg.agents
    }

    pub fn text(&self) -> String {
        self.editor.lines().join("\n")
    }

    /// Replace the editor contents but keep undo history.
    fn set_text(&mut self, text: &str) {
        self.editor.select_all();
        self.editor.delete_char();
        self.editor.insert_str(text);
    }

    pub fn on_paste(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        match &mut self.mode {
            Mode::Compose => {
                self.editor.insert_str(&s);
            }
            Mode::Search(_) => self.search_edit(|q| q.push_str(s.lines().next().unwrap_or(""))),
            Mode::Confirm(_) | Mode::EnterRetry(_) => {}
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, rex: &dyn Rex) {
        // Kitty-protocol terminals can report releases; only act on presses.
        if key.kind == KeyEventKind::Release {
            return;
        }
        match self.mode {
            Mode::Compose => self.compose_key(key, rex),
            Mode::Search(_) => self.search_key(key),
            Mode::Confirm(_) => self.confirm_key(key, rex),
            Mode::EnterRetry(_) => self.enter_retry_key(key, rex),
        }
    }

    // ---- compose -----------------------------------------------------------

    fn compose_key(&mut self, key: KeyEvent, rex: &dyn Rex) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let discard = matches!(key.code, KeyCode::Esc) || (ctrl && key.code == KeyCode::Char('c'));
        if !discard {
            self.discard_armed = false;
        }
        self.status = None;
        match key.code {
            _ if discard => {
                if self.text().trim().is_empty() || self.discard_armed {
                    self.cancel(rex);
                } else {
                    self.discard_armed = true;
                    self.status = Some("Draft not empty: press Esc again to discard it".into());
                }
            }
            // Newline: shift+enter arrives as a kitty-protocol key; alt+enter and
            // ctrl+j are the fallbacks that every terminal can send.
            KeyCode::Enter if shift || alt => self.newline(),
            KeyCode::Char('j') if ctrl => self.newline(),
            KeyCode::Enter => self.submit(self.cfg.enter, rex),
            KeyCode::Char('o') if ctrl => self.submit(!self.cfg.enter, rex),
            KeyCode::Char('r') if ctrl => self.open_search(),
            KeyCode::Char('z') if ctrl && !shift => {
                self.editor.undo();
            }
            KeyCode::Char('y') if ctrl => {
                self.editor.redo();
            }
            KeyCode::Char('z' | 'Z') if (ctrl && shift) || alt => {
                self.editor.redo();
            }
            KeyCode::Up if !ctrl && !alt && self.editor.cursor().0 == 0 => self.browse_older(),
            KeyCode::Down
                if !ctrl
                    && !alt
                    && self.browse.is_some()
                    && self.editor.cursor().0 + 1 == self.editor.lines().len() =>
            {
                self.browse_newer()
            }
            _ => {
                self.editor.input(key);
            }
        }
    }

    fn newline(&mut self) {
        self.editor.insert_newline();
    }

    fn cancel(&mut self, rex: &dyn Rex) {
        let _ = rex.focus_origin();
        self.quit = true;
    }

    fn browse_older(&mut self) {
        let (idx, draft) = match self.browse.take() {
            Some((i, d)) => ((i + 1).min(self.history.entries.len().saturating_sub(1)), d),
            None => (0, self.text()),
        };
        let Some(entry) = self.history.entries.get(idx) else {
            self.status = Some("No history yet".into());
            return;
        };
        let text = entry.text.clone();
        self.set_text(&text);
        self.editor.move_cursor(CursorMove::Top);
        self.editor.move_cursor(CursorMove::Head);
        self.browse = Some((idx, draft));
    }

    fn browse_newer(&mut self) {
        let Some((idx, draft)) = self.browse.take() else { return };
        if idx == 0 {
            self.set_text(&draft);
        } else {
            let text = self.history.entries[idx - 1].text.clone();
            self.set_text(&text);
            self.browse = Some((idx - 1, draft));
        }
        self.editor.move_cursor(CursorMove::Bottom);
        self.editor.move_cursor(CursorMove::End);
    }

    // ---- submit ------------------------------------------------------------

    fn submit(&mut self, enter: bool, rex: &dyn Rex) {
        let text = self.text();
        if send::normalize(&text).is_none() {
            self.status = Some("Nothing to send".into());
            return;
        }
        // Re-probe at send time: the foreground process may have changed since
        // the last refresh, and that decides whether a confirmation is needed.
        let probed = rex.process().and_then(|p| Ok((p, rex.modes()?)));
        let (reply, modes) = match probed {
            Ok(v) => v,
            Err(e) => {
                self.status = Some(format!("Target unreachable, draft kept: {e}"));
                return;
            }
        };
        self.target = target::classify(&reply, &self.cfg.agents);
        let Some(plan) = send::plan(&text, &self.target, &modes, self.cfg.confirm, enter) else { return };
        if plan.confirm.is_some() {
            self.mode = Mode::Confirm(plan);
        } else {
            self.dispatch(plan, rex);
        }
    }

    /// Only `y` confirms. Enter is ignored on purpose: the user has just
    /// pressed it to submit, and a double-tap or key repeat would otherwise
    /// approve a send the tool flagged as risky.
    fn confirm_key(&mut self, key: KeyEvent, rex: &dyn Rex) {
        match key.code {
            KeyCode::Char('y' | 'Y') if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                let Mode::Confirm(plan) = std::mem::replace(&mut self.mode, Mode::Compose) else { return };
                self.dispatch(plan, rex);
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.mode = Mode::Compose,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => self.mode = Mode::Compose,
            _ => {}
        }
    }

    fn enter_retry_key(&mut self, key: KeyEvent, rex: &dyn Rex) {
        match key.code {
            KeyCode::Enter => {
                if let Err(e) = rex.press_enter() {
                    self.status =
                        Some(format!("Enter failed again: {e}. Enter retries, Esc gives up (text is already pasted)"));
                    return;
                }
                let Mode::EnterRetry(plan) = std::mem::replace(&mut self.mode, Mode::Compose) else { return };
                self.status = None;
                self.finish(&plan, None, rex);
            }
            KeyCode::Esc => {
                self.mode = Mode::Compose;
                self.status =
                    Some("Gave up on Enter. The text is already in the target; the draft is still here".into());
            }
            _ => {}
        }
    }

    fn dispatch(&mut self, plan: Plan, rex: &dyn Rex) {
        match send::execute(rex, &plan, self.cfg.enter_delay) {
            Ok(()) => {
                let note = self.record(&plan);
                self.finish(&plan, note, rex);
            }
            Err(send::SendError::Paste(e)) => self.status = Some(format!("Send failed, draft kept: {e}")),
            Err(send::SendError::Enter(e)) => {
                // The paste landed, so it counts as sent: keep the record, and
                // only offer Enter again.
                let note = self.record(&plan);
                self.status = Some(match note {
                    None => format!("Pasted, but Enter failed: {e}. Enter retries Enter only, Esc gives up"),
                    Some(h) => {
                        format!("Pasted, but Enter failed: {e}; history not saved: {h}. Enter retries, Esc gives up")
                    }
                });
                self.mode = Mode::EnterRetry(plan);
            }
        }
    }

    /// Append to the composer's history when policy allows; returns a write error.
    fn record(&mut self, plan: &Plan) -> Option<std::io::Error> {
        if !history::should_record(&plan.text, &self.target.kind, self.cfg.record_history) {
            return None;
        }
        let err = history::append_own(&self.cfg.paths.own, &plan.text, self.target.cwd.as_deref()).err();
        self.history_dirty.store(true, Ordering::Relaxed);
        err
    }

    fn finish(&mut self, plan: &Plan, history_note: Option<std::io::Error>, rex: &dyn Rex) {
        self.browse = None;
        match self.cfg.after {
            After::Close => self.cancel(rex),
            After::Stay => {
                self.editor = new_editor();
                let lines = plan.text.lines().count();
                self.status = Some(match history_note {
                    None if plan.stripped > 0 => {
                        format!("Sent {lines} line(s); {} control character(s) removed", plan.stripped)
                    }
                    None => format!("Sent {lines} line(s)"),
                    Some(e) => format!("Sent {lines} line(s); history not saved: {e}"),
                });
            }
        }
    }

    // ---- history search ----------------------------------------------------

    fn open_search(&mut self) {
        if self.history_dirty.swap(false, Ordering::Relaxed) {
            self.history = History::load(&self.cfg.paths);
        }
        let mut s = Search { query: String::new(), selected: 0, results: vec![] };
        self.refresh_results(&mut s);
        self.mode = Mode::Search(s);
    }

    fn refresh_results(&self, s: &mut Search) {
        s.results =
            self.history.search(&s.query, self.target.cwd.as_deref()).into_iter().take(MAX_RESULTS).cloned().collect();
        s.selected = s.selected.min(s.results.len().saturating_sub(1));
    }

    fn search_edit(&mut self, f: impl FnOnce(&mut String)) {
        let Mode::Search(mut s) = std::mem::replace(&mut self.mode, Mode::Compose) else { return };
        f(&mut s.query);
        s.selected = 0;
        self.refresh_results(&mut s);
        self.mode = Mode::Search(s);
    }

    fn search_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.mode = Mode::Compose,
            KeyCode::Char('c' | 'r') if ctrl => self.mode = Mode::Compose,
            KeyCode::Enter => {
                let Mode::Search(s) = std::mem::replace(&mut self.mode, Mode::Compose) else { return };
                if let Some(e) = s.results.get(s.selected) {
                    self.set_text(&e.text.clone());
                    self.editor.move_cursor(CursorMove::Bottom);
                    self.editor.move_cursor(CursorMove::End);
                    self.browse = None;
                }
            }
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Char('p') if ctrl => self.move_selection(-1),
            KeyCode::Down => self.move_selection(1),
            KeyCode::Char('n') if ctrl => self.move_selection(1),
            KeyCode::Char('u') if ctrl => self.search_edit(|q| q.clear()),
            KeyCode::Backspace => self.search_edit(|q| {
                q.pop();
            }),
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => self.search_edit(|q| q.push(c)),
            _ => {}
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if let Mode::Search(s) = &mut self.mode {
            let max = s.results.len().saturating_sub(1) as isize;
            s.selected = (s.selected as isize + delta).clamp(0, max) as usize;
        }
    }

    /// Entries the history holds, for the UI footer.
    pub fn history_len(&self) -> usize {
        self.history.entries.len()
    }

    pub fn ledger_skipped(&self) -> usize {
        self.history.ledger_skipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::{Modes, ProcessReply};
    use anyhow::{Result, anyhow};
    use std::cell::RefCell;

    /// In-memory transport for tests. `calls` holds successful calls in
    /// order; `failed_calls` records every failed transport call with its
    /// error so tests can assert "nothing reached the target" instead of
    /// inferring it; `probes` records the `process`/`modes` probes so
    /// `calls()` keeps meaning "successful transport writes, in order".
    struct Mock {
        process: &'static str,
        bracketed: bool,
        calls: RefCell<Vec<String>>,
        failed_calls: RefCell<Vec<String>>,
        probes: RefCell<Vec<String>>,
        fail_paste: std::cell::Cell<bool>,
        fail_enter: std::cell::Cell<bool>,
        fail_process: std::cell::Cell<bool>,
        fail_modes: std::cell::Cell<bool>,
    }

    impl Mock {
        fn new(process: &'static str, bracketed: bool) -> Self {
            Self {
                process,
                bracketed,
                calls: RefCell::new(vec![]),
                failed_calls: RefCell::new(vec![]),
                probes: RefCell::new(vec![]),
                fail_paste: std::cell::Cell::new(false),
                fail_enter: std::cell::Cell::new(false),
                fail_process: std::cell::Cell::new(false),
                fail_modes: std::cell::Cell::new(false),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
        fn failed_calls(&self) -> Vec<String> {
            self.failed_calls.borrow().clone()
        }
        fn probes(&self) -> Vec<String> {
            self.probes.borrow().clone()
        }
        fn fail(&self, call: String, e: &anyhow::Error) {
            self.failed_calls.borrow_mut().push(format!("{call} (error: {e})"));
        }
    }

    impl Rex for Mock {
        fn process(&self) -> Result<ProcessReply> {
            self.probes.borrow_mut().push("process".into());
            if self.fail_process.get() {
                let e = anyhow!("probe down");
                self.fail("process".into(), &e);
                return Err(e);
            }
            Ok(serde_json::from_str(self.process)?)
        }
        fn modes(&self) -> Result<Modes> {
            self.probes.borrow_mut().push("modes".into());
            if self.fail_modes.get() {
                let e = anyhow!("modes down");
                self.fail("modes".into(), &e);
                return Err(e);
            }
            Ok(Modes { bracketed_paste: self.bracketed })
        }
        fn paste(&self, text: &str) -> Result<()> {
            if self.fail_paste.get() {
                let e = anyhow!("boom");
                self.fail(format!("paste:{text}"), &e);
                return Err(e);
            }
            self.calls.borrow_mut().push(format!("paste:{text}"));
            Ok(())
        }
        fn press_enter(&self) -> Result<()> {
            if self.fail_enter.get() {
                let e = anyhow!("pane closed");
                self.fail("enter".into(), &e);
                return Err(e);
            }
            self.calls.borrow_mut().push("enter".into());
            Ok(())
        }
        fn focus_origin(&self) -> Result<()> {
            self.calls.borrow_mut().push("focus".into());
            Ok(())
        }
    }

    const BASH: &str = include_str!("../tests/fixtures/process_bash.json");
    const SLEEP: &str = include_str!("../tests/fixtures/process_sleep.json");
    const CLAUDE: &str = include_str!("../tests/fixtures/process_claude_node.json");

    fn app(after: After) -> (App, tempfile::TempDir) {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        (app_in(&dir, after), dir)
    }

    fn app_in(dir: &tempfile::TempDir, after: After) -> App {
        let paths =
            Paths { own: dir.path().join("history.jsonl"), ledger_dir: dir.path().join("none"), shell_files: vec![] };
        let cfg = Config {
            after,
            confirm: ConfirmMode::Auto,
            enter: true,
            enter_delay: Duration::ZERO,
            agents: target::DEFAULT_AGENTS.iter().map(|s| s.to_string()).collect(),
            paths,
            record_history: true,
        };
        App::new(cfg, TargetInfo::unknown())
    }

    fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }
    fn type_str(a: &mut App, rex: &dyn Rex, s: &str) {
        for c in s.chars() {
            a.on_key(key(KeyCode::Char(c), KeyModifiers::NONE), rex);
        }
    }
    const NONE: KeyModifiers = KeyModifiers::NONE;

    #[test]
    fn multiline_to_shell_pastes_then_enter_and_closes() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "echo a");
        a.on_key(key(KeyCode::Enter, KeyModifiers::SHIFT), &rex);
        type_str(&mut a, &rex, "echo b");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:echo a\necho b", "enter", "focus"]);
        assert!(a.quit);
        // saved to the composer's own history
        assert_eq!(history::read_own(&a.paths().own)[0].text, "echo a\necho b");
    }

    #[test]
    fn alt_enter_and_ctrl_j_are_newline_fallbacks() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "a");
        a.on_key(key(KeyCode::Enter, KeyModifiers::ALT), &rex);
        type_str(&mut a, &rex, "b");
        a.on_key(key(KeyCode::Char('j'), KeyModifiers::CONTROL), &rex);
        type_str(&mut a, &rex, "c");
        assert_eq!(a.text(), "a\nb\nc");
        assert!(rex.calls().is_empty());
    }

    #[test]
    fn ctrl_o_sends_without_enter() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(CLAUDE, true);
        type_str(&mut a, &rex, "fix it");
        a.on_key(key(KeyCode::Char('o'), KeyModifiers::CONTROL), &rex);
        assert_eq!(rex.calls(), ["paste:fix it"]);
        assert!(!a.quit);
        assert_eq!(a.text(), "");
    }

    #[test]
    fn multiline_to_non_shell_asks_first() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(SLEEP, true);
        type_str(&mut a, &rex, "a");
        a.on_key(key(KeyCode::Enter, KeyModifiers::SHIFT), &rex);
        type_str(&mut a, &rex, "b");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Confirm(_)));
        assert!(rex.calls().is_empty());
        a.on_key(key(KeyCode::Char('n'), NONE), &rex);
        assert!(matches!(a.mode, Mode::Compose));
        assert_eq!(a.text(), "a\nb", "declining keeps the draft");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        a.on_key(key(KeyCode::Char('y'), NONE), &rex);
        assert_eq!(rex.calls(), ["paste:a\nb", "enter", "focus"]);
    }

    #[test]
    fn enter_does_not_confirm_a_risky_send() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(SLEEP, true);
        type_str(&mut a, &rex, "hunter2");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Confirm(_)), "single line to a non-shell asks too");
        a.on_key(key(KeyCode::Enter, NONE), &rex); // double-tap / key repeat
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Confirm(_)));
        assert!(rex.calls().is_empty());
        a.on_key(key(KeyCode::Char('y'), NONE), &rex);
        assert_eq!(rex.calls(), ["paste:hunter2", "enter", "focus"]);
    }

    #[test]
    fn non_shell_sends_are_not_recorded_by_default() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(SLEEP, true);
        type_str(&mut a, &rex, "secret-password-123");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        a.on_key(key(KeyCode::Char('y'), NONE), &rex);
        assert!(!rex.calls().is_empty());
        assert!(history::read_own(&a.paths().own).is_empty());
    }

    #[test]
    fn leading_space_and_no_history_skip_recording() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, " export TOKEN=abc");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(history::read_own(&a.paths().own).is_empty());
        let (mut b, _d2) = app(After::Stay);
        b.cfg.record_history = false;
        type_str(&mut b, &rex, "ls");
        b.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(history::read_own(&b.paths().own).is_empty());
        assert_eq!(rex.calls().iter().filter(|c| c.starts_with("paste:")).count(), 2);
    }

    #[test]
    fn enter_failure_after_paste_retries_enter_only() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        assert!(a.status.as_deref().unwrap().contains("Pasted, but Enter failed"));
        assert_eq!(history::read_own(&a.paths().own)[0].text, "ls", "the paste landed, so it is recorded");
        assert!(!a.quit);
        // While Enter keeps failing, repeated Enter retries press_enter only:
        // the single landed paste is never attempted again, the mode stays
        // EnterRetry, and the history entry written at dispatch time is not
        // duplicated.
        for retries in 1..=3 {
            a.on_key(key(KeyCode::Enter, NONE), &rex);
            assert!(matches!(a.mode, Mode::EnterRetry(_)));
            assert!(a.status.as_deref().unwrap().contains("Enter failed again"));
            assert_eq!(rex.calls(), ["paste:ls"], "exactly one paste ever; retries touch Enter only");
            assert_eq!(rex.failed_calls().len(), 1 + retries, "every failed retry is recorded");
            assert_eq!(history::read_own(&a.paths().own).len(), 1);
        }
        assert_eq!(
            rex.failed_calls(),
            ["enter (error: pane closed)"; 4],
            "only Enter attempts failed, every retry recorded"
        );
        assert!(!a.quit);
        rex.fail_enter.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls", "enter", "focus"]);
        assert!(a.quit);
        assert_eq!(history::read_own(&a.paths().own).len(), 1);
    }

    #[test]
    fn esc_gives_up_keeps_draft_returns_to_compose() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert!(matches!(a.mode, Mode::Compose));
        assert_eq!(a.text(), "ls");
        assert!(
            a.status.as_deref().unwrap().contains("already in the target"),
            "giving up says the text is already in the target"
        );
        assert!(!rex.calls().iter().any(|c| c.as_str() == "focus"), "giving up never refocuses the origin");
        assert_eq!(rex.calls(), ["paste:ls"], "giving up sends nothing more");
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        assert_eq!(history::read_own(&a.paths().own).len(), 1, "the landed paste stays the one recorded entry");
        assert!(!a.quit);
    }

    #[test]
    fn double_esc_after_giving_up_discards_draft_and_quits() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        a.on_key(key(KeyCode::Esc, NONE), &rex); // give up: Compose again, draft kept
        assert!(matches!(a.mode, Mode::Compose));
        // The usual double Esc discards the kept draft: the first press only
        // arms the discard, the second calls focus_origin once and quits.
        // Nothing reaches the target a second time.
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert!(!a.quit, "the first Esc only arms the discard");
        assert!(a.status.as_deref().unwrap().contains("press Esc again"));
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert!(a.quit);
        assert_eq!(rex.calls(), ["paste:ls", "focus"]);
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        assert_eq!(history::read_own(&a.paths().own).len(), 1);
    }

    #[test]
    fn enter_retry_ignores_other_keys_and_paste() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        let status = a.status.clone();
        // While retrying, only two keys mean anything: Enter retries and Esc
        // gives up. Editing keys, Ctrl+C, and a bracketed paste event are all
        // ignored - on_paste is a no-op here by design, because the text is
        // already in the target and a second paste would send it twice.
        a.on_key(key(KeyCode::Char('x'), NONE), &rex);
        a.on_key(key(KeyCode::Backspace, NONE), &rex);
        a.on_key(key(KeyCode::Tab, NONE), &rex);
        a.on_key(key(KeyCode::Up, NONE), &rex);
        a.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), &rex);
        a.on_paste("rm -rf /");
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        assert_eq!(a.text(), "ls", "the draft is untouched while retrying");
        assert_eq!(a.status, status, "ignored keys keep the retry status");
        assert_eq!(rex.calls(), ["paste:ls"], "no second paste, no other transport call");
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        assert_eq!(history::read_own(&a.paths().own).len(), 1);
        assert!(!a.quit);
        // the retry path still works afterwards
        rex.fail_enter.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls", "enter", "focus"]);
        assert!(a.quit);
    }

    #[test]
    fn successful_retry_sends_exactly_one_paste() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "git status");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        assert_eq!(rex.calls(), ["paste:git status"]);
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        rex.fail_enter.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        // After recovery the whole transcript is paste, enter, focus: one
        // paste total across the entire exchange, failed attempt included.
        assert_eq!(rex.calls(), ["paste:git status", "enter", "focus"]);
        assert_eq!(rex.calls().iter().filter(|c| c.starts_with("paste:")).count(), 1);
        assert_eq!(rex.failed_calls().len(), 1, "the failed enter stays on the failed list");
        assert_eq!(history::read_own(&a.paths().own).len(), 1);
        assert_eq!(history::read_own(&a.paths().own)[0].text, "git status");
        assert!(a.quit);
    }

    #[test]
    fn retry_success_with_stay_clears_editor_and_stays_open() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        rex.fail_enter.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        // Stay completion: the editor is cleared for the next command and the
        // app stays open. focus_origin is never called - not on the failure
        // and not on the success.
        assert_eq!(a.text(), "");
        assert_eq!(a.status.as_deref(), Some("Sent 1 line(s)"));
        assert!(!a.quit);
        assert_eq!(rex.calls(), ["paste:ls", "enter"]);
        assert!(!rex.calls().iter().any(|c| c.as_str() == "focus"), "no focus call ever");
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        assert_eq!(history::read_own(&a.paths().own).len(), 1);
    }

    #[test]
    fn retry_success_with_close_focuses_once_and_quits() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        rex.fail_enter.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        // Close completion: focus_origin is called exactly once, at
        // completion only - never on the failed send itself.
        assert!(a.quit);
        assert_eq!(rex.calls(), ["paste:ls", "enter", "focus"]);
        assert_eq!(rex.calls().iter().filter(|c| c.as_str() == "focus").count(), 1, "focus exactly once");
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        assert_eq!(history::read_own(&a.paths().own).len(), 1);
    }

    #[test]
    fn recovered_probe_then_resend_sends_once() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_process.set(true);
        type_str(&mut a, &rex, "ls -la");
        a.on_key(key(KeyCode::Enter, KeyModifiers::SHIFT), &rex);
        type_str(&mut a, &rex, "echo done");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(a.status.as_deref().unwrap().contains("Target unreachable"));
        assert!(rex.calls().is_empty(), "the failed probe sent nothing");
        assert!(history::read_own(&a.paths().own).is_empty(), "and recorded nothing");
        assert_eq!(rex.probes(), ["process"]);
        // The probe recovers; the user submits the unchanged two-line draft
        // again. The shell with bracketed paste asks no confirmation.
        rex.fail_process.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls -la\necho done", "enter", "focus"]);
        assert_eq!(rex.calls().iter().filter(|c| c.starts_with("paste:")).count(), 1, "exactly one paste");
        assert_eq!(rex.failed_calls(), ["process (error: probe down)"], "only the probe ever failed");
        assert_eq!(rex.probes(), ["process", "process", "modes"], "the resend probed again before sending");
        assert_eq!(history::read_own(&a.paths().own).len(), 1, "exactly one history entry");
        assert_eq!(history::read_own(&a.paths().own)[0].text, "ls -la\necho done");
        assert!(a.quit);
    }

    #[test]
    fn recovered_paste_then_resend_asks_confirmation_again() {
        // A two-line draft to an agent with bracketed paste off needs
        // confirmation, and unlike a non-shell target it records history, so
        // the REQ-005 "exactly one entry" assertion is observable here.
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(CLAUDE, false);
        rex.fail_paste.set(true);
        type_str(&mut a, &rex, "ls -la");
        a.on_key(key(KeyCode::Enter, KeyModifiers::SHIFT), &rex);
        type_str(&mut a, &rex, "echo done");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Confirm(_)));
        a.on_key(key(KeyCode::Char('y'), NONE), &rex);
        assert!(matches!(a.mode, Mode::Compose), "confirm mode is left before dispatch");
        let status = a.status.as_deref().unwrap();
        assert!(status.contains("draft kept"));
        assert!(status.contains("Send failed"));
        assert!(rex.calls().is_empty());
        assert_eq!(rex.failed_calls(), ["paste:ls -la\necho done (error: boom)"]);
        assert!(history::read_own(&a.paths().own).is_empty(), "the failed send recorded nothing");
        // The resend follows the normal confirmation rule: it asks again
        // instead of sending at once.
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Confirm(_)), "the resend asks for confirmation again");
        assert!(rex.calls().is_empty(), "nothing is pasted before confirmation");
        rex.fail_paste.set(false);
        a.on_key(key(KeyCode::Char('y'), NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls -la\necho done", "enter", "focus"]);
        assert_eq!(rex.calls().iter().filter(|c| c.starts_with("paste:")).count(), 1, "exactly one paste");
        assert_eq!(rex.failed_calls().len(), 1);
        assert_eq!(history::read_own(&a.paths().own).len(), 1, "exactly one entry at the end");
        assert_eq!(history::read_own(&a.paths().own)[0].text, "ls -la\necho done");
        assert!(a.quit);
    }

    #[test]
    fn enter_after_give_up_repastes_without_confirmation() {
        // Pins today's behavior (the requirements' open question, resolved
        // headless in the plan): after giving up on the Enter retry the draft
        // is back in Compose, so a later Enter re-pastes the same text and
        // never asks for confirmation again. Documenting, not endorsing;
        // changing this is out of scope.
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert!(matches!(a.mode, Mode::Compose));
        rex.fail_enter.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(a.quit, "the resend went straight through: no confirmation was asked");
        // The paste, enter, focus sequence happens a second time.
        assert_eq!(rex.calls(), ["paste:ls", "paste:ls", "enter", "focus"]);
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        assert_eq!(history::read_own(&a.paths().own).len(), 2, "one more history entry");
        assert!(history::read_own(&a.paths().own).iter().all(|e| e.text == "ls"));
    }

    #[test]
    fn failed_send_keeps_draft_and_stays_open() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_paste.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(!a.quit);
        assert_eq!(a.text(), "ls");
        assert!(a.status.as_deref().unwrap().contains("draft kept"));
    }

    #[test]
    fn fail_process_flag_fails_probe_and_recovers_mid_test() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_process.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(a.status.as_deref().unwrap().contains("Target unreachable"));
        assert!(rex.calls().is_empty(), "a failed probe never writes to the target");
        assert_eq!(rex.failed_calls(), ["process (error: probe down)"]);
        assert_eq!(rex.probes(), ["process"]);
        rex.fail_process.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls", "enter", "focus"]);
    }

    #[test]
    fn fail_modes_flag_fails_probe_and_recovers_mid_test() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_modes.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(a.status.as_deref().unwrap().contains("Target unreachable"));
        assert!(rex.calls().is_empty());
        assert_eq!(rex.failed_calls(), ["modes (error: modes down)"]);
        assert_eq!(rex.probes(), ["process", "modes"]);
        rex.fail_modes.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls", "enter", "focus"]);
    }

    #[test]
    fn fail_paste_flag_fails_paste_and_recovers_mid_test() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_paste.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(a.status.as_deref().unwrap().contains("Send failed"));
        assert!(rex.calls().is_empty());
        assert_eq!(rex.failed_calls(), ["paste:ls (error: boom)"]);
        assert!(history::read_own(&a.paths().own).is_empty());
        rex.fail_paste.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls", "enter", "focus"]);
    }

    #[test]
    fn fail_enter_flag_fails_enter_and_recovers_mid_retry() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        assert_eq!(rex.calls(), ["paste:ls"], "the paste landed before the enter failure");
        assert_eq!(rex.failed_calls(), ["enter (error: pane closed)"]);
        rex.fail_enter.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls", "enter", "focus"]);
        assert!(a.quit);
    }

    #[test]
    fn probe_failure_keeps_draft_and_cursor() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_process.set(true);
        type_str(&mut a, &rex, "ls -la");
        a.on_key(key(KeyCode::Left, NONE), &rex);
        let cursor = a.editor.cursor();
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.text(), "ls -la");
        assert_eq!(a.editor.cursor(), cursor, "the cursor stays where the user left it");
        assert!(matches!(a.mode, Mode::Compose));
        let status = a.status.as_deref().unwrap();
        assert!(status.contains("draft kept"));
        assert!(status.contains("Target unreachable"), "the probe is the failing call");
        assert!(!a.quit);
        // Nothing reached the target: no successful call at all, and the only
        // failed one is the process probe (no paste, enter, or focus).
        assert!(rex.calls().is_empty());
        assert_eq!(rex.failed_calls(), ["process (error: probe down)"]);
        assert!(history::read_own(&a.paths().own).is_empty());
        rex.fail_process.set(false);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:ls -la", "enter", "focus"]);
        assert!(a.quit);
        assert_eq!(history::read_own(&a.paths().own)[0].text, "ls -la");
    }

    #[test]
    fn paste_failure_keeps_draft_after_confirmed_send() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(SLEEP, true);
        rex.fail_paste.set(true);
        type_str(&mut a, &rex, "sleep 5");
        let cursor = a.editor.cursor();
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Confirm(_)), "sleep is not a shell, so the send asks first");
        a.on_key(key(KeyCode::Char('y'), NONE), &rex);
        assert_eq!(a.text(), "sleep 5");
        assert_eq!(a.editor.cursor(), cursor, "the cursor stays where the user left it");
        assert!(matches!(a.mode, Mode::Compose), "confirm mode is left before dispatch");
        let status = a.status.as_deref().unwrap();
        assert!(status.contains("draft kept"));
        assert!(status.contains("Send failed"), "the paste is the failing call");
        assert!(!a.quit);
        assert!(rex.calls().is_empty(), "no paste, enter, or focus ever succeeded");
        assert_eq!(rex.failed_calls(), ["paste:sleep 5 (error: boom)"]);
        assert!(history::read_own(&a.paths().own).is_empty());
    }

    #[test]
    fn paste_failure_keeps_multiline_draft() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_paste.set(true);
        type_str(&mut a, &rex, "ls -la");
        a.on_key(key(KeyCode::Enter, KeyModifiers::SHIFT), &rex);
        type_str(&mut a, &rex, "echo done");
        let cursor = a.editor.cursor();
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.text(), "ls -la\necho done");
        assert_eq!(a.editor.cursor(), cursor, "the cursor stays where the user left it");
        assert!(matches!(a.mode, Mode::Compose), "a shell with bracketed paste sends without confirming");
        let status = a.status.as_deref().unwrap();
        assert!(status.contains("draft kept"));
        assert!(status.contains("Send failed"));
        assert!(!a.quit);
        assert!(rex.calls().is_empty(), "no paste, enter, or focus ever succeeded");
        assert_eq!(rex.failed_calls(), ["paste:ls -la\necho done (error: boom)"]);
        assert!(history::read_own(&a.paths().own).is_empty());
    }

    #[test]
    fn ctrl_o_paste_failure_keeps_draft_and_never_enters() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_paste.set(true);
        type_str(&mut a, &rex, "ls");
        let cursor = a.editor.cursor();
        a.on_key(key(KeyCode::Char('o'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.text(), "ls");
        assert_eq!(a.editor.cursor(), cursor, "the cursor stays where the user left it");
        assert!(matches!(a.mode, Mode::Compose));
        let status = a.status.as_deref().unwrap();
        assert!(status.contains("draft kept"));
        assert!(status.contains("Send failed"));
        assert!(!a.quit);
        // press_enter was never attempted, not even a failed one: the only
        // failed call is the paste, and no call of any kind succeeded.
        assert!(rex.calls().is_empty());
        assert_eq!(rex.failed_calls(), ["paste:ls (error: boom)"]);
        assert!(history::read_own(&a.paths().own).is_empty());
    }

    #[test]
    fn esc_needs_two_presses_when_draft_is_not_empty() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "x");
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert!(!a.quit);
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert!(a.quit);
        assert_eq!(rex.calls(), ["focus"]);
    }

    #[test]
    fn empty_esc_closes_at_once() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert!(a.quit);
    }

    #[test]
    fn undo_and_redo() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "hello");
        a.on_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL), &rex);
        assert_ne!(a.text(), "hello");
        a.on_key(key(KeyCode::Char('y'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.text(), "hello");
    }

    #[test]
    fn alt_z_and_ctrl_shift_z_also_redo() {
        let cs = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        for (code, m) in [
            (KeyCode::Char('z'), KeyModifiers::ALT),
            (KeyCode::Char('Z'), cs),
            (KeyCode::Char('z'), cs), // kitty protocol reports the base key plus shift
        ] {
            let (mut a, _d) = app(After::Close);
            let rex = Mock::new(BASH, true);
            type_str(&mut a, &rex, "hello");
            a.on_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL), &rex);
            assert_ne!(a.text(), "hello");
            a.on_key(key(code, m), &rex);
            assert_eq!(a.text(), "hello", "{code:?} {m:?}");
        }
    }

    #[test]
    fn paste_inserts_multiline_text() {
        let (mut a, _d) = app(After::Close);
        a.on_paste("one\r\ntwo\nthree");
        assert_eq!(a.text(), "one\ntwo\nthree");
    }

    #[test]
    fn history_search_loads_selection_into_editor() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        history::append_own(&a.paths().own, "cargo build --release", None).unwrap();
        history::append_own(&a.paths().own, "git status", None).unwrap();
        a.history_dirty.store(true, Ordering::Relaxed);
        a.on_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL), &rex);
        type_str(&mut a, &rex, "cargo");
        let Mode::Search(s) = &a.mode else { panic!("not searching") };
        assert_eq!(s.results.len(), 1);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Compose));
        assert_eq!(a.text(), "cargo build --release");
        assert!(rex.calls().is_empty(), "loading from history never sends");
    }

    #[test]
    fn up_arrow_browses_history_and_down_restores_draft() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let own = dir.path().join("history.jsonl");
        history::append_own(&own, "first", None).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        history::append_own(&own, "second", None).unwrap();
        let mut a = app_in(&dir, After::Stay);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "draft");
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.text(), "second");
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.text(), "first");
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!(a.text(), "second");
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!(a.text(), "draft");
    }
}
