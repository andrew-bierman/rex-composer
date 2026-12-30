//! Composer state and key handling. No terminal I/O here: everything goes
//! through the `Rex` trait so the behaviour is unit-testable.

mod grapheme;

use crate::clipboard::{Clipboard, NullClipboard};
use crate::drafts;
use crate::history::{self, Entry, History, Paths};
use crate::rex::Rex;
use crate::send::{self, ConfirmMode, Plan};
use crate::target::{self, Modes, TargetInfo};
use clap::ValueEnum;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui_textarea::{CursorMove, TextArea, WrapMode};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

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
    /// Set when the list holds saved drafts instead of history.
    pub drafts: Option<drafts::Saved>,
}

pub enum Mode {
    Compose,
    Search(Search),
    Confirm(Plan),
    /// The text was pasted but Enter failed. Only Enter may be retried;
    /// pasting again would duplicate the text in the target.
    EnterRetry(Plan),
}

/// Where Up/Down browsing stands.
struct Browse {
    idx: usize,
    /// What was in the editor before browsing, restored by Down.
    draft: String,
    /// The entry as loaded. When the editor no longer matches, the user has
    /// edited it: it is a new draft, and browsing is over.
    loaded: String,
}

pub const MAX_RESULTS: usize = 200;

pub struct App {
    pub editor: TextArea<'static>,
    pub mode: Mode,
    pub target: TargetInfo,
    pub status: Option<String>,
    /// The latest background refresh failed. Separate from `status`, so it
    /// neither hides a message that needs an answer nor outlives the outage.
    pub target_error: Option<String>,
    pub quit: bool,
    cfg: Config,
    /// Long lines continue on the next screen row instead of scrolling sideways.
    wrap: bool,
    history: History,
    /// False until the user opens search or browses with Up, keeping startup
    /// free of disk I/O and shell-history parsing.
    history_loaded: bool,
    /// Set by the file watcher; the history reloads lazily when search opens.
    pub history_dirty: Arc<AtomicBool>,
    browse: Option<Browse>,
    /// The target the open confirmation or Enter retry is about.
    confirming: Option<TargetInfo>,
    /// Whether the target had bracketed paste on when last probed.
    bracketed: bool,
    /// A send failed or needs a confirmation, perhaps after a long wait. Keys
    /// pressed during the wait were not an answer to the message, so the event
    /// loop drops them: a `y` typed too early must not approve a risky send.
    pub drop_queued_input: bool,
    discard_armed: bool,
    /// Where copy, cut and paste go. `main` installs the system clipboard.
    pub clipboard: Box<dyn Clipboard>,
    /// Where unsent drafts are kept. `main` sets it, so tests never see real ones.
    drafts_dir: Option<PathBuf>,
    /// The editor's text area (inside the border) as drawn last frame.
    pub editor_area: Cell<Rect>,
    /// A left-button drag that started in the editor is in progress.
    dragging: bool,
    /// The search result list as drawn last frame: its area and first visible
    /// entry. The offset goes back into the next draw, so a click selects the row
    /// under the pointer without scrolling another one there.
    pub results_view: Cell<(Rect, usize)>,
    /// Time, cell and run length of the last left press, for double/triple click.
    last_click: Option<(Instant, u16, u16, u8)>,
}

/// Rows and columns per mouse-wheel notch in the editor.
const WHEEL_ROWS: i16 = 3;
const MULTI_CLICK: Duration = Duration::from_millis(400);

/// `enter`: whether plain Enter also presses Enter in the target.
/// `wrap`: whether long lines continue on the next screen row.
pub fn new_editor(enter: bool, wrap: bool) -> TextArea<'static> {
    editor_with(vec![], enter, wrap)
}

/// An editor that starts with `lines`: undo does not go back past them.
fn editor_with(lines: Vec<String>, enter: bool, wrap: bool) -> TextArea<'static> {
    let mut ed = TextArea::new(lines);
    ed.set_wrap_mode(if wrap { WrapMode::WordOrGlyph } else { WrapMode::None });
    ed.set_cursor_line_style(Style::default());
    ed.set_block(crate::ui::editor_block());
    // Fixed fg and bg so the highlight reads on dark and light terminals alike.
    ed.set_selection_style(Style::new().fg(Color::White).bg(Color::Indexed(25)));
    let does = if enter { "sends" } else { "pastes" };
    ed.set_placeholder_text(format!(
        "Type a command or prompt. Enter {does}, Shift+Enter adds a line, Ctrl+R searches history."
    ));
    ed
}

/// Whether the library's cursor jump, which takes a `u16`, reaches this line or column.
fn jumpable(n: usize) -> bool {
    n <= usize::from(u16::MAX)
}

/// The letter of a plain `Ctrl+letter`, whatever its case: with Caps Lock on, a
/// terminal may report `Ctrl+R` as `R`. With Shift held it is another shortcut.
fn ctrl_letter(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c)
            if key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::SHIFT) =>
        {
            Some(c.to_ascii_lowercase())
        }
        _ => None,
    }
}

impl App {
    pub fn new(cfg: Config, target: TargetInfo) -> Self {
        Self {
            editor: new_editor(cfg.enter, true),
            mode: Mode::Compose,
            target,
            status: None,
            target_error: None,
            quit: false,
            history: History::default(),
            history_loaded: false,
            history_dirty: Arc::new(AtomicBool::new(false)),
            cfg,
            wrap: true,
            browse: None,
            confirming: None,
            bracketed: false,
            drop_queued_input: false,
            discard_armed: false,
            clipboard: Box::new(NullClipboard),
            drafts_dir: None,
            editor_area: Cell::new(Rect::default()),
            dragging: false,
            results_view: Cell::new((Rect::default(), 0)),
            last_click: None,
        }
    }

    /// Wrap long lines (the default), or let them scroll sideways.
    pub fn set_wrap(&mut self, wrap: bool) {
        self.wrap = wrap;
        self.editor.set_wrap_mode(if wrap { WrapMode::WordOrGlyph } else { WrapMode::None });
    }

    pub fn paths(&self) -> &Paths {
        &self.cfg.paths
    }

    /// False with `--no-enter`: plain Enter only pastes, and Ctrl+O sends.
    pub fn enter_sends(&self) -> bool {
        self.cfg.enter
    }

    /// 1-based `(position, total)` while browsing history with Up/Down.
    pub fn browse_position(&self) -> Option<(usize, usize)> {
        self.browse.as_ref().filter(|b| b.loaded == self.text()).map(|b| (b.idx + 1, self.history.entries.len().max(1)))
    }

    /// Character count of the current selection, or 0 when nothing is selected.
    pub fn selection_chars(&self) -> usize {
        let Some(((r0, c0), (r1, c1))) = self.editor.selection_range() else { return 0 };
        if (r0, c0) == (r1, c1) {
            return 0;
        }
        let lines = self.editor.lines();
        if r0 == r1 {
            return c1.saturating_sub(c0);
        }
        let mut total = lines.get(r0).map_or(0, |l| l.chars().count().saturating_sub(c0));
        for row in (r0 + 1)..r1 {
            total += 1 + lines.get(row).map_or(0, |l| l.chars().count());
        }
        total + 1 + c1
    }

    /// `(lines, chars)` for the current draft, or `(0, 0)` when empty.
    pub fn draft_stats(&self) -> (usize, usize) {
        let lines = self.editor.lines();
        let chars: usize = lines.iter().map(|l| l.chars().count()).sum::<usize>() + lines.len().saturating_sub(1);
        if chars == 0 { (0, 0) } else { (lines.len(), chars) }
    }

    pub fn agents(&self) -> &[String] {
        &self.cfg.agents
    }

    pub fn text(&self) -> String {
        self.editor.lines().join("\n")
    }

    /// The draft, unless its text is already in the target.
    pub fn unsent_text(&self) -> String {
        if self.quit || matches!(self.mode, Mode::EnterRetry(_)) { String::new() } else { self.text() }
    }

    /// Replace the editor contents but keep undo history.
    fn set_text(&mut self, text: &str) {
        self.editor.select_all();
        self.editor.delete_char();
        self.editor.insert_str(text);
    }

    /// Result of a background refresh of the target.
    pub fn on_target_update(&mut self, update: Result<TargetInfo, String>) {
        match update {
            Ok(info) => {
                self.target = info;
                self.target_error = None;
            }
            Err(e) => self.target_error = Some(format!("Cannot reach target: {e}")),
        }
    }

    /// The user went back to work on the draft, so the next Esc asks again.
    fn disarm_discard(&mut self) {
        if std::mem::take(&mut self.discard_armed) {
            self.status = None;
        }
    }

    pub fn on_paste(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        match &mut self.mode {
            Mode::Compose => {
                self.editor.insert_str(&s);
                self.disarm_discard();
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
        let letter = match key.code {
            KeyCode::Char(c) => Some(c.to_ascii_lowercase()),
            _ => None,
        };
        // Ctrl+C copies when text is selected (or with Shift); otherwise it discards.
        let copy = ctrl && letter == Some('c') && (shift || self.has_selection());
        let discard = matches!(key.code, KeyCode::Esc) || (ctrl && letter == Some('c') && !copy);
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
            _ if copy => {
                if !self.copy_selection() {
                    self.status = Some("Nothing selected to copy".into());
                }
            }
            KeyCode::Char('x' | 'X') if ctrl => {
                self.cut_selection();
            }
            KeyCode::Char('v' | 'V') if ctrl => self.paste_clipboard(),
            KeyCode::Char('a' | 'A') if alt || (ctrl && shift) => self.editor.select_all(),
            // Newline: shift+enter arrives as a kitty-protocol key; alt+enter and
            // ctrl+j are the fallbacks that every terminal can send.
            KeyCode::Enter if shift || alt => self.newline(),
            _ if ctrl_letter(&key) == Some('j') => self.newline(),
            KeyCode::Enter => self.submit(self.cfg.enter, rex),
            _ if ctrl_letter(&key) == Some('o') => self.submit(!self.cfg.enter, rex),
            _ if ctrl_letter(&key) == Some('r') => self.open_search(),
            _ if ctrl_letter(&key) == Some('g') => self.open_drafts(),
            _ if ctrl_letter(&key) == Some('z') && !alt => {
                self.editor.undo();
            }
            _ if ctrl_letter(&key) == Some('y') => {
                self.editor.redo();
            }
            KeyCode::Char('z' | 'Z') if (ctrl && shift) || alt => {
                self.editor.redo();
            }
            KeyCode::Up if !ctrl && !alt && !shift && self.editor.screen_cursor().row == 0 => self.browse_older(),
            KeyCode::Down if !ctrl && !alt && !shift && self.browsing() && self.on_last_screen_row() => {
                self.browse_newer()
            }
            // The editor library moves by word on Ctrl+arrow only.
            KeyCode::Left | KeyCode::Right if alt && !ctrl => {
                let m = (key.modifiers - KeyModifiers::ALT) | KeyModifiers::CONTROL;
                self.edit_key(KeyEvent::new(key.code, m));
            }
            _ => self.edit_key(key),
        }
    }

    // ---- whole characters --------------------------------------------------

    /// A key for the editor library, which steps and deletes by code point. Do
    /// that by whole character instead, so a joined emoji or a combining accent
    /// is never split.
    fn edit_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let (row, col) = self.cursor();
        let line = &self.editor.lines()[row];
        let end = line.chars().count();
        let back = (jumpable(row) && col > 0).then(|| grapheme::floor(line, col - 1));
        let forward = (jumpable(row) && col < end).then(|| grapheme::ceil(line, col + 1));
        match (key.code, ctrl, alt) {
            (KeyCode::Left, false, false) | (KeyCode::Char('b'), true, false) if back.is_some_and(jumpable) => {
                self.step_to(row, back.unwrap_or(col), shift);
            }
            (KeyCode::Right, false, false) | (KeyCode::Char('f'), true, false) if forward.is_some_and(jumpable) => {
                self.step_to(row, forward.unwrap_or(col), shift);
            }
            (KeyCode::Backspace, false, false) | (KeyCode::Char('h'), true, false) if back.is_some_and(jumpable) => {
                self.delete_to(row, back.unwrap_or(col));
            }
            (KeyCode::Delete, false, false) | (KeyCode::Char('d'), true, false) if forward.is_some_and(jumpable) => {
                self.delete_to(row, forward.unwrap_or(col));
            }
            _ => {
                if !self.editor.input(key) {
                    self.snap_cursor((row, col));
                }
            }
        }
    }

    /// Where the text on a screen row starts. Rows past the end give the last one.
    fn row_start(&self, screen_row: usize) -> (usize, usize) {
        let c = self.editor.screen_to_data(screen_row, 0);
        (c.0, c.1)
    }

    fn on_last_screen_row(&self) -> bool {
        self.cursor() >= self.row_start(usize::MAX)
    }

    fn cursor(&self) -> (usize, usize) {
        let c = self.editor.cursor();
        (c.0, c.1)
    }

    fn step_to(&mut self, row: usize, col: usize, extend: bool) {
        if !extend {
            self.editor.cancel_selection();
        } else if !self.editor.is_selecting() {
            self.editor.start_selection();
        }
        self.jump((row as u16, col as u16));
    }

    /// Delete the selection, or the text between the cursor and `col`, as one undo step.
    fn delete_to(&mut self, row: usize, col: usize) {
        if !self.has_selection() {
            self.editor.start_selection();
            self.jump((row as u16, col as u16));
        }
        self.editor.delete_char();
    }

    /// After a move from `from` (up, down, by word, by page): if the cursor landed
    /// inside a character, put it at the edge the move was heading for.
    fn snap_cursor(&mut self, from: (usize, usize)) {
        let (row, col) = self.cursor();
        if (row, col) == from {
            return;
        }
        let line = &self.editor.lines()[row];
        // Coming from another line, the library stops before the accent of a last
        // letter, though that is drawn as the position after the letter.
        let after = grapheme::ceil(line, col);
        let drawn_after = || line.chars().skip(col).take(after - col).all(|c| c.width().unwrap_or(0) == 0);
        let forward = if row == from.0 { col > from.1 } else { drawn_after() };
        let edge = if forward { after } else { grapheme::floor(line, col) };
        if edge != col && jumpable(edge) && jumpable(row) {
            let landed = self.editor.screen_cursor().row;
            self.jump((row as u16, edge as u16));
            // The end of a wrapped row's last character is the start of the next
            // row. Stay on the row the move reached, unless that undoes the move.
            let start = grapheme::floor(&self.editor.lines()[row], col);
            if self.editor.screen_cursor().row != landed && (row, start) != from {
                self.jump((row as u16, start as u16));
            }
        }
    }

    fn wheel(&mut self, rows: i16) {
        let from = self.cursor();
        self.editor.scroll((rows, 0));
        self.snap_cursor(from);
    }

    // ---- selection and clipboard ------------------------------------------

    fn has_selection(&self) -> bool {
        self.editor.selection_range().is_some_and(|(a, b)| a != b)
    }

    /// Copy the selection to the system clipboard. Returns false when nothing
    /// is selected. The editor drops the selection after a copy.
    fn copy_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        self.editor.copy();
        let text = self.editor.yank_text();
        self.clipboard.write(&text);
        self.status = Some(format!("Copied {} characters", text.chars().count()));
        true
    }

    fn cut_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        self.editor.cut();
        let text = self.editor.yank_text();
        self.clipboard.write(&text);
        self.status = Some(format!("Cut {} characters", text.chars().count()));
        true
    }

    /// System clipboard when a helper can read it, else the editor's own yank buffer.
    fn paste_clipboard(&mut self) {
        let text = self.clipboard.read().filter(|t| !t.is_empty()).unwrap_or_else(|| self.editor.yank_text());
        if text.is_empty() {
            self.status = Some("Clipboard is empty".into());
        } else {
            self.on_paste(&text);
        }
    }

    // ---- mouse -------------------------------------------------------------

    pub fn on_mouse(&mut self, m: MouseEvent) {
        match self.mode {
            Mode::Compose => self.compose_mouse(m),
            Mode::Search(_) => match m.kind {
                MouseEventKind::ScrollUp => self.move_selection(-1),
                MouseEventKind::ScrollDown => self.move_selection(1),
                MouseEventKind::Down(MouseButton::Left) => self.click_result(m),
                _ => {}
            },
            // Clicks must never change the draft while a confirmation is up.
            Mode::Confirm(_) | Mode::EnterRetry(_) => {}
        }
    }

    /// The text position under a screen cell, clamped into the editor so a
    /// drag past an edge still extends the selection.
    fn data_at(&self, col: u16, row: u16) -> (u16, u16) {
        let a = self.editor_area.get();
        // max(a.x) keeps min <= max: clamp panics otherwise, and a resize can leave a zero-size area mid-drag.
        let x = col.clamp(a.x, a.right().saturating_sub(1).max(a.x));
        let y = row.clamp(a.y, a.bottom().saturating_sub(1).max(a.y));
        let (top, left) = self.editor.scroll_offset();
        // A wrapped line takes several screen rows. Only the part on this one counts.
        let screen_row = usize::from(y - a.y) + usize::from(top);
        let (row, start) = self.row_start(screen_row);
        let next = self.row_start(screen_row + 1);
        let end = (next.0 == row && next.1 > start).then_some(next.1);
        let line = &self.editor.lines()[row];
        let byte = |col: usize| line.char_indices().nth(col).map_or(line.len(), |(i, _)| i);
        let shown = &line[byte(start)..end.map_or(line.len(), byte)];
        let cursor = self.cursor();
        let on_row = cursor.0 == row && cursor.1 >= start && end.is_none_or(|e| cursor.1 < e);
        let mut col = grapheme::col_at_cell(
            shown,
            usize::from(x - a.x) + usize::from(left),
            on_row.then(|| cursor.1 - start),
            self.editor.tab_length().into(),
        );
        // Past the end of a row that continues below, the end is already the next
        // row, so stop before this row's last character.
        if let Some(end) = end
            && start + col >= end
        {
            col = grapheme::floor(shown, end - start - 1);
        }
        (row as u16, (start + col) as u16)
    }

    fn jump(&mut self, (row, col): (u16, u16)) {
        self.editor.move_cursor(CursorMove::Jump(row, col));
    }

    /// Select `from..to` on one row, leaving the cursor at `to`.
    fn select_span(&mut self, row: u16, from: u16, to: u16) {
        self.editor.cancel_selection();
        self.jump((row, from));
        self.editor.start_selection();
        self.jump((row, to));
    }

    /// Count this left press: 1, or 2 and 3 for quick repeats on the same cell.
    fn click_run(&mut self, m: MouseEvent) -> u8 {
        let now = Instant::now();
        let run = match self.last_click {
            Some((t, c, r, n)) if n < 3 && c == m.column && r == m.row && now - t <= MULTI_CLICK => n + 1,
            _ => 1,
        };
        self.last_click = Some((now, m.column, m.row, run));
        run
    }

    /// A click selects a result, a double click loads it. Neither sends.
    fn click_result(&mut self, m: MouseEvent) {
        let (area, offset) = self.results_view.get();
        if !area.contains(Position::new(m.column, m.row)) {
            return;
        }
        let row = offset + usize::from(m.row - area.y);
        let run = self.click_run(m);
        let Mode::Search(s) = &mut self.mode else { return };
        if row >= s.results.len() {
            return;
        }
        // The first click may have been on another entry, if a key moved the list between.
        let again = s.selected == row;
        s.selected = row;
        if run >= 2 && again {
            self.load_selected();
        }
    }

    fn compose_mouse(&mut self, m: MouseEvent) {
        if matches!(m.kind, MouseEventKind::Down(_)) {
            self.disarm_discard();
        }
        let area = self.editor_area.get();
        let inside = area.contains(Position::new(m.column, m.row));
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) if inside => {
                let pos = self.data_at(m.column, m.row);
                let run = self.click_run(m);
                self.dragging = false;
                let line = &self.editor.lines()[usize::from(pos.0)];
                let len = line.chars().count() as u16;
                match run {
                    1 if m.modifiers.contains(KeyModifiers::SHIFT) => {
                        if !self.editor.is_selecting() {
                            self.editor.start_selection();
                        }
                        self.jump(pos);
                        self.dragging = true;
                    }
                    1 => {
                        self.editor.cancel_selection();
                        self.jump(pos);
                        self.editor.start_selection();
                        self.dragging = true;
                    }
                    2 if len > 0 => {
                        // A character counts as what it starts with, so an accent stays in its word.
                        let class = |g: &str| {
                            let c = g.chars().next().unwrap_or(' ');
                            (c.is_alphanumeric() || c == '_', c.is_whitespace())
                        };
                        let chars: Vec<_> = grapheme::clusters(line).map(|(s, e, g)| (s, e, class(g))).collect();
                        let hit = chars.iter().position(|&(_, e, _)| usize::from(pos.1) < e).unwrap_or(chars.len() - 1);
                        let same = |c: &&(usize, usize, (bool, bool))| c.2 == chars[hit].2;
                        let start = chars[..=hit].iter().rev().take_while(same).last().map_or(0, |c| c.0);
                        let end = chars[hit..].iter().take_while(same).last().map_or(0, |c| c.1);
                        self.select_span(pos.0, start as u16, end as u16);
                    }
                    2 => {}
                    _ => self.select_span(pos.0, 0, len),
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging => {
                let pos = self.data_at(m.column, m.row);
                self.jump(pos);
            }
            MouseEventKind::Up(MouseButton::Left) if self.dragging => {
                self.dragging = false;
                if !self.has_selection() {
                    self.editor.cancel_selection();
                }
            }
            MouseEventKind::ScrollUp if inside => self.wheel(-WHEEL_ROWS),
            MouseEventKind::ScrollDown if inside => self.wheel(WHEEL_ROWS),
            _ => {}
        }
    }

    fn newline(&mut self) {
        self.editor.insert_newline();
    }

    fn cancel(&mut self, rex: &dyn Rex) {
        let _ = rex.focus_origin();
        self.quit = true;
    }

    fn browsing(&self) -> bool {
        self.browse.as_ref().is_some_and(|b| b.loaded == self.text())
    }

    /// Reload history on first access or when a source changed, keeping the browse
    /// position on the same entry (indexes shift when entries are added or removed).
    fn refresh_history(&mut self) {
        let dirty = self.history_dirty.swap(false, Ordering::Relaxed);
        if self.history_loaded && !dirty {
            return;
        }
        self.history = History::load(&self.cfg.paths);
        self.history_loaded = true;
        if let Some(b) = &mut self.browse {
            let entries = &self.history.entries;
            b.idx = entries
                .iter()
                .position(|e| e.text == b.loaded)
                .unwrap_or_else(|| b.idx.min(entries.len().saturating_sub(1)));
        }
    }

    fn browse_older(&mut self) {
        let (idx, draft) = if self.browsing() {
            let b = self.browse.as_ref().expect("browsing");
            if b.idx + 1 >= self.history.entries.len() {
                // Loading the same entry again would only add an undo step.
                self.status = Some("This is the oldest history entry".into());
                return;
            }
            (b.idx + 1, b.draft.clone())
        } else {
            self.browse = None;
            self.refresh_history();
            (0, self.text())
        };
        let Some(entry) = self.history.entries.get(idx) else {
            self.status = Some("No history yet".into());
            return;
        };
        let text = entry.text.clone();
        self.set_text(&text);
        self.editor.move_cursor(CursorMove::Top);
        self.editor.move_cursor(CursorMove::Head);
        self.browse = Some(Browse { idx, draft, loaded: self.text() });
    }

    fn browse_newer(&mut self) {
        let Some(Browse { idx, draft, .. }) = self.browse.take() else { return };
        let newer = idx.checked_sub(1).and_then(|i| Some((i, self.history.entries.get(i)?.text.clone())));
        match newer {
            Some((idx, text)) => {
                self.set_text(&text);
                self.browse = Some(Browse { idx, draft, loaded: self.text() });
            }
            None => self.set_text(&draft),
        }
        self.editor.move_cursor(CursorMove::Bottom);
        self.editor.move_cursor(CursorMove::End);
    }

    // ---- submit ------------------------------------------------------------

    /// Ask what the target is right now. On failure, says so and returns None.
    fn probe(&mut self, rex: &dyn Rex) -> Option<Modes> {
        match rex.probe() {
            Ok((reply, modes)) => {
                self.target = target::classify(&reply, &self.cfg.agents);
                self.bracketed = modes.bracketed_paste;
                Some(modes)
            }
            Err(e) => {
                self.drop_queued_input = true;
                self.status = Some(format!("Target unreachable, draft kept: {e:#}"));
                None
            }
        }
    }

    fn submit(&mut self, enter: bool, rex: &dyn Rex) {
        let text = self.text();
        if send::normalize(&text).is_none() {
            self.status = Some("Nothing to send".into());
            return;
        }
        // Re-probe at send time: the foreground process may have changed since
        // the last refresh, and that decides whether a confirmation is needed.
        let Some(modes) = self.probe(rex) else { return };
        let Some(plan) = send::plan(&text, &self.target, &modes, self.cfg.confirm, enter) else {
            // Only control characters, which are never sent: say so, or Enter looks dead.
            self.status = Some("Nothing to send: the draft holds only control characters".into());
            return;
        };
        if plan.confirm.is_some() {
            self.drop_queued_input = true;
            self.confirming = Some(self.target.clone());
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
                self.send_confirmed(plan, rex);
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.mode = Mode::Compose,
            _ if ctrl_letter(&key) == Some('c') => self.mode = Mode::Compose,
            _ => {}
        }
    }

    /// The answer only covers the target and risk the question named.
    fn send_confirmed(&mut self, plan: Plan, rex: &dyn Rex) {
        let asked = self.confirming.take();
        let Some(modes) = self.probe(rex) else { return };
        let same_target = asked.is_some_and(|t| send::same_target(&t, &self.target));
        // The draft cannot change while the question is open, so a different plan
        // means a different risk.
        let now = send::plan(&self.text(), &self.target, &modes, self.cfg.confirm, plan.enter);
        if same_target && now.as_ref() == Some(&plan) {
            self.dispatch(plan, rex);
        } else {
            // A queued Enter would send the draft to the new target.
            self.drop_queued_input = true;
            self.status = Some("The target changed before you confirmed. Nothing sent, draft kept".into());
        }
    }

    fn enter_retry_key(&mut self, key: KeyEvent, rex: &dyn Rex) {
        match key.code {
            KeyCode::Enter => {
                // The prompt may have been open for a while, and a failed Enter may
                // have landed after all: never press it into something else.
                if self.probe(rex).is_none() {
                    return;
                }
                if !self.confirming.as_ref().is_some_and(|t| send::same_target(t, &self.target)) {
                    self.drop_queued_input = true;
                    self.status = Some("The target changed, so Enter was not pressed. Esc gives up".into());
                    return;
                }
                if let Err(e) = rex.press_enter() {
                    self.drop_queued_input = true;
                    self.status = Some(format!(
                        "Enter failed again: {e:#}. Enter retries, Esc gives up (text is already pasted)"
                    ));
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
            Err(send::SendError::Paste(e)) => {
                self.drop_queued_input = true;
                self.status = Some(format!("Send failed, draft kept: {e:#}"));
            }
            Err(send::SendError::Enter(e)) => {
                // The paste landed, so it counts as sent: keep the record, and
                // only offer Enter again.
                let note = self.record(&plan);
                self.status = Some(match note {
                    None => format!("Pasted, but Enter failed: {e:#}. Enter retries Enter only, Esc gives up"),
                    Some(h) => {
                        format!("Pasted, but Enter failed: {e:#}; history not saved: {h}. Enter retries, Esc gives up")
                    }
                });
                self.drop_queued_input = true;
                self.confirming = Some(self.target.clone());
                self.mode = Mode::EnterRetry(plan);
            }
        }
    }

    /// Append to the composer's history when policy allows; returns a write error.
    fn record(&mut self, plan: &Plan) -> Option<std::io::Error> {
        if !history::should_record(&plan.text, &self.target.kind, self.bracketed, self.cfg.record_history) {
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
                self.editor = new_editor(self.cfg.enter, self.wrap);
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
        self.refresh_history();
        self.start_search(None);
    }

    fn start_search(&mut self, drafts: Option<drafts::Saved>) {
        let mut s = Search { query: String::new(), selected: 0, results: vec![], drafts };
        self.refresh_results(&mut s);
        self.reset_results_view();
        self.mode = Mode::Search(s);
    }

    /// Back to the top of the list. A click before the next draw hits nothing,
    /// and one from before does not count toward a double click on a new list.
    fn reset_results_view(&mut self) {
        self.results_view.set((Rect::default(), 0));
        self.last_click = None;
    }

    fn refresh_results(&self, s: &mut Search) {
        let found = match &s.drafts {
            Some(saved) => saved.list.search(&s.query, None),
            None => self.history.search(&s.query, self.target.cwd.as_deref()),
        };
        s.results = found.into_iter().take(MAX_RESULTS).cloned().collect();
        s.selected = s.selected.min(s.results.len().saturating_sub(1));
    }

    fn search_edit(&mut self, f: impl FnOnce(&mut String)) {
        let Mode::Search(mut s) = std::mem::replace(&mut self.mode, Mode::Compose) else { return };
        f(&mut s.query);
        s.selected = 0;
        self.refresh_results(&mut s);
        self.reset_results_view();
        self.mode = Mode::Search(s);
    }

    /// Put the selected entry in the editor and leave the search.
    fn load_selected(&mut self) {
        let Mode::Search(s) = std::mem::replace(&mut self.mode, Mode::Compose) else { return };
        // A third quick click lands in the editor, where it must not select the line.
        self.last_click = None;
        if let Some(saved) = &s.drafts {
            if let Some(path) = s.results.get(s.selected).and_then(|e| saved.path_of(e)) {
                self.restore_draft(path);
            }
        } else if let Some(e) = s.results.get(s.selected) {
            self.set_text(&e.text);
            self.editor.move_cursor(CursorMove::Bottom);
            self.editor.move_cursor(CursorMove::End);
            self.browse = None;
        }
    }

    // ---- saved drafts ------------------------------------------------------

    /// Offer the drafts kept in `dir`, and say so when one was saved lately.
    pub fn use_drafts(&mut self, dir: PathBuf) {
        if drafts::any_recent(&dir) {
            self.status = Some("An unsent draft was saved earlier. Ctrl+G shows saved drafts".into());
        }
        self.drafts_dir = Some(dir);
    }

    fn open_drafts(&mut self) {
        let saved = self.drafts_dir.as_deref().map(drafts::Saved::load).unwrap_or_default();
        if saved.list.entries.is_empty() {
            self.status = Some("No saved drafts".into());
            return;
        }
        self.start_search(Some(saved));
    }

    /// Move a saved draft into the editor. Text it displaces is saved in turn, so
    /// this never loses any. The editor starts afresh: an undo into the displaced
    /// text would leave the restored draft neither on screen nor on disk.
    fn restore_draft(&mut self, path: &Path) {
        // An unedited history entry is not a draft; the text before browsing is.
        let current = match &self.browse {
            Some(b) if self.browsing() => b.draft.clone(),
            _ => self.text(),
        };
        let displaced = match &self.drafts_dir {
            Some(dir) if !current.trim().is_empty() => match drafts::save(dir, &current) {
                Ok(file) => Some(file),
                Err(e) => {
                    self.status = Some(format!("Nothing restored: your current draft could not be saved: {e:#}"));
                    return;
                }
            },
            _ => None,
        };
        let failed = match drafts::take(path) {
            Ok(Some(text)) => {
                let yank = self.editor.yank_text();
                self.editor = editor_with(text.split('\n').map(str::to_owned).collect(), self.cfg.enter, self.wrap);
                self.editor.set_yank_text(yank);
                self.editor.move_cursor(CursorMove::Bottom);
                self.editor.move_cursor(CursorMove::End);
                self.browse = None;
                let swapped = if displaced.is_some() { ". The one you were writing is saved" } else { "" };
                self.status = Some(format!("Draft restored{swapped}"));
                return;
            }
            Ok(None) => "That draft is gone: another composer may have restored it".to_string(),
            Err(e) => format!("Nothing restored: the saved draft could not be moved: {e}"),
        };
        // The current draft is still in the editor.
        if let Some(file) = displaced {
            let _ = std::fs::remove_file(file);
        }
        self.status = Some(failed);
    }

    fn search_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // One row stays in view, as in a pager.
        let page = (self.results_view.get().0.height as isize - 1).max(1);
        match ctrl_letter(&key) {
            Some('c' | 'r' | 'g') => return self.mode = Mode::Compose,
            Some('p') => return self.move_selection(-1),
            Some('n') => return self.move_selection(1),
            Some('u') => return self.search_edit(|q| q.clear()),
            Some('w') => {
                return self.search_edit(|q| {
                    let kept = q.trim_end().rfind(char::is_whitespace);
                    // Keep the space itself, so the next word can be typed right away.
                    let end = kept.map_or(0, |i| i + q[i..].chars().next().map_or(0, char::len_utf8));
                    q.truncate(end);
                });
            }
            _ => {}
        }
        match key.code {
            KeyCode::Esc => self.mode = Mode::Compose,
            KeyCode::Enter | KeyCode::Tab => self.load_selected(),
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Down => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-page),
            KeyCode::PageDown => self.move_selection(page),
            KeyCode::Home => self.move_selection(-(MAX_RESULTS as isize)),
            KeyCode::End => self.move_selection(MAX_RESULTS as isize),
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
    fn enter_retry_is_not_pressed_into_a_different_target() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        let other = Mock::new(SLEEP, true);
        a.on_key(key(KeyCode::Enter, NONE), &other);
        assert!(other.calls().is_empty(), "{:?}", other.calls());
        assert!(matches!(a.mode, Mode::EnterRetry(_)));
        assert!(a.status.as_deref().unwrap().contains("target changed"));
    }

    #[test]
    fn failed_sends_drop_the_keys_pressed_while_waiting() {
        for (paste, enter, dropped) in [(true, false, true), (false, true, true), (false, false, false)] {
            let (mut a, _d) = app(After::Close);
            let rex = Mock::new(BASH, true);
            rex.fail_paste.set(paste);
            rex.fail_enter.set(enter);
            type_str(&mut a, &rex, "ls");
            a.on_key(key(KeyCode::Enter, NONE), &rex);
            assert_eq!(a.drop_queued_input, dropped, "paste fails: {paste}, enter fails: {enter}");
        }
        // So does a target that cannot be probed, and a question the user has not seen yet.
        let unreachable = Mock::new(BASH, true);
        unreachable.fail_process.set(true);
        for rex in [unreachable, Mock::new(SLEEP, true)] {
            let (mut a, _d) = app(After::Close);
            type_str(&mut a, &rex, "ls");
            a.on_key(key(KeyCode::Enter, NONE), &rex);
            assert!(a.drop_queued_input && rex.calls().is_empty());
        }
    }

    #[test]
    fn a_changed_target_drops_the_keys_pressed_while_checking() {
        // A queued Enter after `y` would send the draft to the new target, and
        // a password meant for `sudo` is a silent one-line send to a shell.
        let (mut a, _d) = app(After::Close);
        let sleeping = Mock::new(SLEEP, true);
        type_str(&mut a, &sleeping, "hunter2");
        a.on_key(key(KeyCode::Enter, NONE), &sleeping);
        a.drop_queued_input = false;
        let shell = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('y'), NONE), &shell);
        assert!(shell.calls().is_empty() && a.status.as_deref().unwrap().contains("target changed"));
        assert!(a.drop_queued_input, "after a confirmation");

        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        a.drop_queued_input = false;
        a.on_key(key(KeyCode::Enter, NONE), &sleeping);
        assert!(a.status.as_deref().unwrap().contains("target changed"));
        assert!(a.drop_queued_input, "during an Enter retry");
    }

    #[test]
    fn unsent_text_leaves_out_what_the_target_already_has() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        assert_eq!(a.unsent_text(), "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.unsent_text(), "", "pasted; only Enter is missing");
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

    const CTRL: KeyModifiers = KeyModifiers::CONTROL;

    /// An app whose history holds `texts`, newest first.
    fn app_with_history(texts: &[&str]) -> (App, tempfile::TempDir) {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let own: String = texts
            .iter()
            .enumerate()
            .map(|(i, t)| format!("{}\n", serde_json::json!({"v": 1, "ts": 1000 - i, "text": t, "cwd": null})))
            .collect();
        std::fs::write(dir.path().join("history.jsonl"), own).unwrap();
        (app_in(&dir, After::Stay), dir)
    }

    fn search(a: &App) -> &Search {
        let Mode::Search(s) = &a.mode else { panic!("not searching") };
        s
    }

    #[test]
    fn search_moves_by_page_and_to_the_ends() {
        let texts: Vec<String> = (0..30).map(|i| format!("cmd {i}")).collect();
        let (mut a, _d) = app_with_history(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('r'), CTRL), &rex);
        a.results_view.set((Rect::new(1, 3, 40, 8), 0));
        for (code, expected) in [
            (KeyCode::PageDown, 7),
            (KeyCode::PageDown, 14),
            (KeyCode::PageUp, 7),
            (KeyCode::End, 29),
            (KeyCode::PageDown, 29),
            (KeyCode::Home, 0),
            (KeyCode::PageUp, 0),
        ] {
            a.on_key(key(code, NONE), &rex);
            assert_eq!(search(&a).selected, expected, "{code:?}");
        }
    }

    #[test]
    fn ctrl_w_deletes_the_last_word_of_the_query() {
        let (mut a, _d) = app_with_history(&["git commit"]);
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('r'), CTRL), &rex);
        type_str(&mut a, &rex, "git  \u{e9}t\u{e9}\u{3000}com ");
        for expected in ["git  \u{e9}t\u{e9}\u{3000}", "git  ", "", ""] {
            a.on_key(key(KeyCode::Char('w'), CTRL), &rex);
            assert_eq!(search(&a).query, expected);
        }
        assert_eq!(search(&a).results.len(), 1, "the results follow the query");
    }

    #[test]
    fn a_click_selects_a_result_and_a_double_click_loads_it() {
        let (mut a, _d) = app_with_history(&["zero", "one", "two", "three", "four"]);
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('r'), CTRL), &rex);
        // Scrolled by one: the first row shows entry 1.
        a.results_view.set((Rect::new(1, 3, 40, 6), 1));
        click(&mut a, (5, 4));
        assert_eq!(search(&a).selected, 2);
        for outside in [(5, 2), (0, 4), (5, 9), (5, 8)] {
            click(&mut a, outside); // query line, border, below, and an empty row
            assert_eq!(search(&a).selected, 2, "{outside:?}");
        }
        click(&mut a, (5, 5));
        assert!(matches!(a.mode, Mode::Search(_)), "one click does not load");
        click(&mut a, (5, 5));
        assert!(matches!(a.mode, Mode::Compose));
        assert_eq!(a.text(), "three");
        assert!(rex.calls().is_empty(), "a click never sends");
        a.editor_area.set(Rect::new(1, 1, 40, 10));
        click(&mut a, (5, 5));
        assert!(!a.has_selection(), "a third click does not select the loaded line");
    }

    #[test]
    fn ctrl_shortcuts_work_with_caps_lock_on() {
        let (mut a, _d) = app_with_history(&["alpha", "beta"]);
        let rex = Mock::new(BASH, true);
        let ctrl = |c| key(KeyCode::Char(c), CTRL);
        type_str(&mut a, &rex, "x");
        a.on_key(ctrl('J'), &rex);
        assert_eq!(a.text(), "x\n");
        a.on_key(ctrl('Z'), &rex);
        assert_eq!(a.text(), "x");
        a.on_key(ctrl('Y'), &rex);
        assert_eq!(a.text(), "x\n");
        a.on_key(ctrl('R'), &rex);
        a.on_key(ctrl('N'), &rex);
        assert_eq!(search(&a).selected, 1);
        a.on_key(ctrl('P'), &rex);
        assert_eq!(search(&a).selected, 0);
        type_str(&mut a, &rex, "be");
        a.on_key(ctrl('U'), &rex);
        assert_eq!(search(&a).query, "");
        a.on_key(ctrl('C'), &rex);
        assert!(matches!(a.mode, Mode::Compose));
        a.on_key(ctrl('O'), &rex);
        assert_eq!(rex.calls(), ["paste:x"]);
        // Shift is a different shortcut, not Caps Lock.
        type_str(&mut a, &rex, "y");
        a.on_key(key(KeyCode::Char('O'), CTRL | KeyModifiers::SHIFT), &rex);
        assert_eq!(rex.calls(), ["paste:x"]);

        let other = Mock::new(SLEEP, true);
        a.on_key(key(KeyCode::Enter, NONE), &other);
        assert!(matches!(a.mode, Mode::Confirm(_)));
        a.on_key(ctrl('C'), &other);
        assert!(matches!(a.mode, Mode::Compose));
    }

    #[test]
    fn up_past_the_oldest_entry_says_so_and_adds_no_undo_step() {
        let (mut a, _d) = app_with_history(&["second", "first"]);
        let rex = Mock::new(BASH, true);
        for _ in 0..2 {
            a.on_key(key(KeyCode::Up, NONE), &rex);
        }
        assert_eq!((a.text().as_str(), &a.status), ("first", &None));
        for _ in 0..3 {
            a.on_key(key(KeyCode::Up, NONE), &rex);
            assert_eq!(a.text(), "first");
            assert!(a.status.as_ref().unwrap().contains("oldest"));
        }
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!((a.text().as_str(), &a.status), ("second", &None));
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

    #[test]
    fn editing_a_recalled_entry_makes_it_the_draft() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        history::append_own(&dir.path().join("history.jsonl"), "old", None).unwrap();
        let mut a = app_in(&dir, After::Stay);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "draft");
        a.on_key(key(KeyCode::Up, NONE), &rex);
        type_str(&mut a, &rex, "new ");
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!(a.text(), "new old", "Down must not replace the edit with the first draft");
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.text(), "old");
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!(a.text(), "new old");
    }

    #[test]
    fn up_offers_the_command_just_sent() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.text(), "ls");
    }

    #[test]
    fn history_that_shrinks_while_browsing_still_restores_the_draft() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let own = dir.path().join("history.jsonl");
        for t in ["one", "two", "three"] {
            history::append_own(&own, t, None).unwrap();
        }
        let mut a = app_in(&dir, After::Stay);
        let rex = Mock::new(BASH, true);
        type_str(&mut a, &rex, "draft");
        for _ in 0..3 {
            a.on_key(key(KeyCode::Up, NONE), &rex);
        }
        std::fs::write(&own, "").unwrap();
        a.history_dirty.store(true, Ordering::Relaxed);
        a.on_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL), &rex);
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!(a.text(), "draft");
    }

    #[test]
    fn paste_or_click_after_the_first_esc_needs_two_presses_again() {
        let rex = Mock::new(BASH, true);
        for resume in [|a: &mut App| a.on_paste("more"), |a: &mut App| click(a, at(0, 0))] {
            let (mut a, _w, _d) = mouse_app(None);
            a.on_key(key(KeyCode::Esc, NONE), &rex);
            assert!(a.status.is_some());
            resume(&mut a);
            assert!(a.status.is_none(), "the discard warning no longer applies");
            a.on_key(key(KeyCode::Esc, NONE), &rex);
            assert!(!a.quit);
        }
    }

    #[test]
    fn confirmation_does_not_carry_over_to_a_different_target() {
        // Asked about `sleep`; by the time of `y` a shell prompt has replaced it.
        let (mut a, _d) = app(After::Close);
        type_str(&mut a, &Mock::new(SLEEP, true), "hunter2");
        a.on_key(key(KeyCode::Enter, NONE), &Mock::new(SLEEP, true));
        assert!(matches!(a.mode, Mode::Confirm(_)));
        let shell = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('y'), NONE), &shell);
        assert!(shell.calls().is_empty());
        assert!(history::read_own(&a.paths().own).is_empty());
        assert!(matches!(a.mode, Mode::Compose));
        assert_eq!(a.text(), "hunter2");
        assert!(a.status.as_deref().unwrap().contains("Nothing sent"));
    }

    #[test]
    fn confirmation_does_not_cover_a_new_risk_in_the_same_target() {
        // Bracketed paste went off meanwhile: every newline would now run as Enter.
        let (mut a, _d) = app(After::Close);
        let before = Mock::new(SLEEP, true);
        a.on_paste("a\nb");
        a.on_key(key(KeyCode::Enter, NONE), &before);
        assert!(matches!(a.mode, Mode::Confirm(_)));
        let after = Mock::new(SLEEP, false);
        a.on_key(key(KeyCode::Char('y'), NONE), &after);
        assert!(after.calls().is_empty());
        // Unreachable at that moment: also nothing sent.
        a.on_key(key(KeyCode::Enter, NONE), &before);
        after.fail_process.set(true);
        a.on_key(key(KeyCode::Char('y'), NONE), &after);
        assert!(after.calls().is_empty());
        assert!(a.status.as_deref().unwrap().contains("Target unreachable"));
    }

    #[test]
    fn refresh_errors_keep_the_retry_prompt_and_clear_on_recovery() {
        let (mut a, _d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        rex.fail_enter.set(true);
        type_str(&mut a, &rex, "ls");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        a.on_target_update(Err("gone".into()));
        assert!(a.status.as_deref().unwrap().contains("Enter retries"));
        assert_eq!(a.target_error.as_deref(), Some("Cannot reach target: gone"));
        a.on_target_update(Ok(TargetInfo::unknown()));
        assert!(a.target_error.is_none());
    }

    #[test]
    fn no_enter_config_swaps_enter_and_ctrl_o() {
        for (press, expected) in [
            (key(KeyCode::Enter, NONE), vec!["paste:ls"]),
            (key(KeyCode::Char('o'), KeyModifiers::CONTROL), vec!["paste:ls", "enter"]),
        ] {
            let (mut a, _d) = app(After::Stay);
            a.cfg.enter = false;
            let rex = Mock::new(BASH, true);
            type_str(&mut a, &rex, "ls");
            a.on_key(press, &rex);
            assert_eq!(rex.calls(), expected);
        }
    }

    // ---- mouse, selection, clipboard ----------------------------------------

    use std::rc::Rc;

    /// Records writes and serves `read`, standing in for the system clipboard.
    struct Clip {
        written: Rc<RefCell<Vec<String>>>,
        content: Option<String>,
    }
    impl Clipboard for Clip {
        fn write(&self, text: &str) {
            self.written.borrow_mut().push(text.to_string());
        }
        fn read(&self) -> Option<String> {
            self.content.clone()
        }
    }

    /// An app with a two-line draft, the editor drawn at (1,1) 40x10, and a recording clipboard.
    fn mouse_app(read: Option<&str>) -> (App, Rc<RefCell<Vec<String>>>, tempfile::TempDir) {
        let (mut a, d) = app(After::Stay);
        let written = Rc::new(RefCell::new(vec![]));
        a.clipboard = Box::new(Clip { written: written.clone(), content: read.map(str::to_string) });
        a.editor_area.set(Rect::new(1, 1, 40, 10));
        a.on_paste("hello world\nsecond line");
        (a, written, d)
    }

    fn mouse(kind: MouseEventKind, col: u16, row: u16) -> MouseEvent {
        MouseEvent { kind, column: col, row, modifiers: KeyModifiers::NONE }
    }
    const LEFT: MouseButton = MouseButton::Left;
    /// Screen cell of text position (row, col) given the editor area above.
    fn at(row: u16, col: u16) -> (u16, u16) {
        (col + 1, row + 1)
    }
    fn click(a: &mut App, (col, row): (u16, u16)) {
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), col, row));
        a.on_mouse(mouse(MouseEventKind::Up(LEFT), col, row));
    }
    fn selected(a: &mut App) -> String {
        let (s, _) = (a.editor.selection_range(), ());
        let Some(((r0, c0), (r1, c1))) = s else { return String::new() };
        let lines = a.editor.lines();
        if r0 == r1 {
            return lines[r0].chars().skip(c0).take(c1 - c0).collect();
        }
        let mut out: Vec<String> = vec![lines[r0].chars().skip(c0).collect()];
        out.extend(lines[r0 + 1..r1].iter().cloned());
        out.push(lines[r1].chars().take(c1).collect());
        out.join("\n")
    }

    #[test]
    fn click_places_the_cursor() {
        let (mut a, _w, _d) = mouse_app(None);
        click(&mut a, at(0, 6));
        assert_eq!(a.editor.cursor(), (0, 6));
        assert!(!a.editor.is_selecting(), "a plain click leaves no selection");
        click(&mut a, at(1, 3));
        assert_eq!(a.editor.cursor(), (1, 3));
    }

    const FAMILY: &str = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
    /// a, e + combining acute, family, flag, skin tone, b
    fn joined() -> String {
        format!("ae\u{301}{FAMILY}🇫🇷👍🏽b")
    }

    #[test]
    fn arrows_step_over_whole_characters() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        a.on_paste(&joined());
        let edges = [0, 1, 3, 10, 12, 14, 15];
        for &col in edges.iter().rev().skip(1) {
            a.on_key(key(KeyCode::Left, NONE), &rex);
            assert_eq!(a.editor.cursor(), (0, col));
        }
        for &col in &edges[1..] {
            a.on_key(key(KeyCode::Right, NONE), &rex);
            assert_eq!(a.editor.cursor(), (0, col));
        }
        a.on_key(key(KeyCode::Home, NONE), &rex);
        for _ in 0..3 {
            a.on_key(key(KeyCode::Right, KeyModifiers::SHIFT), &rex);
        }
        assert_eq!(selected(&mut a), format!("ae\u{301}{FAMILY}"));
        a.on_key(key(KeyCode::Left, KeyModifiers::SHIFT), &rex);
        assert_eq!(selected(&mut a), "ae\u{301}");
    }

    #[test]
    fn right_leaves_a_line_that_ends_in_an_accent() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        a.on_paste("e\u{301}\nx");
        a.on_key(key(KeyCode::Up, NONE), &rex);
        a.on_key(key(KeyCode::Home, NONE), &rex);
        a.on_key(key(KeyCode::Right, NONE), &rex);
        assert_eq!(a.editor.cursor(), (0, 2));
        a.on_key(key(KeyCode::Right, NONE), &rex);
        assert_eq!(a.editor.cursor(), (1, 0));
        a.on_key(key(KeyCode::Left, NONE), &rex);
        assert_eq!(a.editor.cursor(), (0, 2));
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!(a.editor.cursor(), (1, 1));
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.editor.cursor(), (0, 2));
    }

    #[test]
    fn backspace_and_delete_remove_whole_characters_in_one_undo_step() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        a.on_paste(&joined());
        for left in [format!("ae\u{301}{FAMILY}🇫🇷👍🏽"), format!("ae\u{301}{FAMILY}🇫🇷"), format!("ae\u{301}{FAMILY}")]
        {
            a.on_key(key(KeyCode::Backspace, NONE), &rex);
            assert_eq!(a.text(), left);
        }
        a.on_key(key(KeyCode::Char('h'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.text(), "ae\u{301}");
        a.on_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.text(), format!("ae\u{301}{FAMILY}"));
        a.on_key(key(KeyCode::Home, NONE), &rex);
        for left in [format!("e\u{301}{FAMILY}"), FAMILY.to_string(), String::new()] {
            a.on_key(key(KeyCode::Delete, NONE), &rex);
            assert_eq!(a.text(), left);
        }
        assert_eq!(a.editor.yank_text(), "", "a deleted character is not a copy");
    }

    #[test]
    fn delete_and_backspace_still_join_lines_and_remove_a_selection() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        a.on_paste("ab\ncd");
        a.on_key(key(KeyCode::Home, NONE), &rex);
        a.on_key(key(KeyCode::Backspace, NONE), &rex);
        assert_eq!((a.text().as_str(), a.cursor()), ("abcd", (0, 2)));
        a.on_key(key(KeyCode::Right, KeyModifiers::SHIFT), &rex);
        a.on_key(key(KeyCode::Backspace, NONE), &rex);
        assert_eq!((a.text().as_str(), a.cursor()), ("abd", (0, 2)));
    }

    #[test]
    fn up_and_word_moves_never_stop_inside_a_character() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        a.on_paste(&format!("{FAMILY}\nabc\ncafe\u{301}s x"));
        a.on_key(key(KeyCode::Up, NONE), &rex);
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.editor.cursor(), (0, 0), "column 3 is inside the family");
        for _ in 0..8 {
            a.on_key(key(KeyCode::Right, KeyModifiers::CONTROL), &rex);
            let (row, col) = a.cursor();
            assert_eq!(grapheme::floor(&a.editor.lines()[row], col), col);
        }
    }

    /// Clicks every cell of a line as drawn and compares with the character
    /// ratatui put in that cell.
    #[test]
    fn a_click_lands_on_the_character_drawn_under_it() {
        let (mut a, _w, _d) = mouse_app(None);
        a.set_text(&format!("x\ty{FAMILY}日e\u{301}z🇫🇷!\nsecond"));
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 12)).unwrap();
        t.draw(|f| crate::ui::draw(f, &a)).unwrap();
        let area = a.editor_area.get();
        for want in ["x", "y", FAMILY, "日", "e\u{301}", "z", "🇫🇷", "!"] {
            // Off the line, so it is drawn unbroken.
            a.editor.move_cursor(CursorMove::Jump(1, 0));
            t.draw(|f| crate::ui::draw(f, &a)).unwrap();
            let buf = t.backend().buffer();
            let x = (area.x..area.right()).find(|&x| buf[(x, area.y)].symbol() == want);
            let x = x.unwrap_or_else(|| panic!("{want:?} is not on screen"));
            click(&mut a, (x, area.y));
            let (row, col) = a.cursor();
            let hit = grapheme::clusters(&a.editor.lines()[row]).find(|c| c.0 == col).map(|c| c.2.to_string());
            assert_eq!(hit.as_deref(), Some(want));
        }
    }

    #[test]
    fn a_click_is_right_while_the_cursor_sits_on_a_joined_emoji() {
        let (mut a, _w, _d) = mouse_app(None);
        a.set_text(&format!("{FAMILY}z!"));
        a.editor.move_cursor(CursorMove::Head);
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 12)).unwrap();
        t.draw(|f| crate::ui::draw(f, &a)).unwrap();
        let area = a.editor_area.get();
        let x = (area.x..area.right()).find(|&x| t.backend().buffer()[(x, area.y)].symbol() == "z").unwrap();
        click(&mut a, (x, area.y));
        assert_eq!(a.editor.cursor(), (0, 7));
    }

    // ---- wrapped lines -----------------------------------------------------

    /// `text` drawn in an editor whose text area is `w` cells wide.
    fn wrapped(text: &str, w: u16) -> (App, ratatui::Terminal<ratatui::backend::TestBackend>, tempfile::TempDir) {
        let (mut a, _w, d) = mouse_app(None);
        a.set_text(text);
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w + 2, 14)).unwrap();
        t.draw(|f| crate::ui::draw(f, &a)).unwrap();
        assert_eq!(a.editor_area.get().width, w);
        (a, t, d)
    }

    #[test]
    fn a_click_on_a_wrapped_row_lands_on_the_character_drawn_there() {
        // Every symbol is there once, so finding it on screen is unambiguous.
        let text = format!("abc def\tgh {FAMILY}日 e\u{301}🇫🇷 ijklmnopqrstuvw\nxyz");
        for w in [6, 7, 9, 12] {
            let (mut a, mut t, _d) = wrapped(&text, w);
            for want in ["a", "f", "g", FAMILY, "日", "e\u{301}", "🇫🇷", "i", "p", "w", "x", "z"] {
                // Where the cursor will not break up what is looked for.
                a.editor.move_cursor(CursorMove::Jump(1, 1));
                t.draw(|f| crate::ui::draw(f, &a)).unwrap();
                a.editor.move_cursor(CursorMove::Jump(0, 1));
                t.draw(|f| crate::ui::draw(f, &a)).unwrap();
                let area = a.editor_area.get();
                let buf = t.backend().buffer();
                let cells = (area.y..area.bottom()).flat_map(|y| (area.x..area.right()).map(move |x| (x, y)));
                let hits: Vec<_> = cells.filter(|&p| buf[p].symbol() == want).collect();
                assert_eq!(hits.len(), 1, "{want:?} at width {w}: {buf:?}");
                click(&mut a, hits[0]);
                let (row, col) = a.cursor();
                let hit = grapheme::clusters(&a.editor.lines()[row]).find(|c| c.0 == col).map(|c| c.2.to_string());
                assert_eq!(hit.as_deref(), Some(want), "width {w}");
            }
        }
    }

    #[test]
    fn a_click_past_a_wrapped_row_stays_on_that_row() {
        let (mut a, _t, _d) = wrapped("aaaa bbbbbb cc", 10);
        let area = a.editor_area.get();
        for (y, want) in [(0, 4), (1, 13)] {
            click(&mut a, (area.right() - 1, area.y + y));
            assert_eq!(a.editor.screen_cursor().row, usize::from(y));
            if y == 0 {
                assert_eq!(a.cursor(), (0, want));
            }
        }
    }

    #[test]
    fn dragging_over_a_wrap_selects_without_a_newline() {
        let (mut a, _t, _d) = wrapped("aaaa bbbbbbb cc", 8);
        let area = a.editor_area.get();
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), area.x + 2, area.y));
        a.on_mouse(mouse(MouseEventKind::Drag(LEFT), area.x + 3, area.y + 1));
        a.on_mouse(mouse(MouseEventKind::Up(LEFT), area.x + 3, area.y + 1));
        assert_eq!(selected(&mut a), "aa bbb");
    }

    #[test]
    fn up_and_down_cross_the_rows_of_a_wrapped_line_before_browsing_history() {
        let old = "one two three four five six seven";
        let (mut a, _d) = app_with_history(&[old]);
        let rex = Mock::new(BASH, true);
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(12, 14)).unwrap();
        let draft = "alpha beta gamma delta";
        a.on_paste(draft);
        t.draw(|f| crate::ui::draw(f, &a)).unwrap();
        let rows = a.editor.screen_cursor().row;
        assert!(rows >= 2, "the draft wraps");
        for left in (0..rows).rev() {
            a.on_key(key(KeyCode::Up, NONE), &rex);
            assert_eq!((a.text().as_str(), a.editor.screen_cursor().row), (draft, left));
        }
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.text(), old);
        while !a.on_last_screen_row() {
            a.on_key(key(KeyCode::Down, NONE), &rex);
            assert_eq!(a.text(), old, "Down reads on through the entry first");
        }
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!(a.text(), draft);
    }

    #[test]
    fn up_and_down_visit_every_row_of_joined_characters() {
        let rex = Mock::new(BASH, true);
        for unit in [FAMILY, "e\u{301}", "🇫🇷", "日"] {
            let text = unit.repeat(30);
            let (mut a, _t, _d) = wrapped(&text, 12);
            let last = a.editor.screen_cursor().row;
            assert!(last >= 2);
            for (code, rows) in
                [(KeyCode::Up, (0..last).rev().collect::<Vec<_>>()), (KeyCode::Down, (1..=last).collect())]
            {
                for want in rows {
                    a.on_key(key(code, NONE), &rex);
                    assert_eq!(a.editor.screen_cursor().row, want, "{unit:?} {code:?}");
                    let (_, col) = a.cursor();
                    assert_eq!(grapheme::floor(&text, col), col, "inside a character");
                }
            }
        }
    }

    #[test]
    fn down_onto_a_joined_character_that_fills_its_row_does_not_skip_the_row() {
        let (mut a, _t, _d) = wrapped(&format!("abcdefgh{}", FAMILY.repeat(3)), 8);
        let rex = Mock::new(BASH, true);
        a.jump((0, 5));
        a.on_key(key(KeyCode::Down, NONE), &rex);
        assert_eq!((a.editor.screen_cursor().row, a.cursor()), (1, (0, 8)));
    }

    #[test]
    fn wrapping_never_changes_what_is_sent() {
        let text = "a long prompt that takes several rows in a narrow pane";
        let (mut a, _t, _d) = wrapped(text, 10);
        let rex = Mock::new(CLAUDE, true);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(rex.calls().contains(&format!("paste:{text}")), "{:?}", rex.calls());
    }

    #[test]
    fn wrapping_turned_off_stays_off_after_a_send() {
        let (mut a, _d) = app(After::Stay);
        a.set_wrap(false);
        let rex = Mock::new(BASH, true);
        a.on_paste("echo hi");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!((a.text().as_str(), a.editor.wrap_mode()), ("", WrapMode::None));
    }

    #[test]
    fn double_click_keeps_an_accent_in_its_word() {
        let (mut a, _w, _d) = mouse_app(None);
        a.set_text("un cafe\u{301}s noir");
        for _ in 0..2 {
            click(&mut a, at(0, 4));
        }
        assert_eq!(selected(&mut a), "cafe\u{301}s");
    }

    #[test]
    fn click_past_the_end_of_text_lands_at_the_end() {
        let (mut a, _w, _d) = mouse_app(None);
        click(&mut a, at(0, 30));
        assert_eq!(a.editor.cursor(), (0, 11));
        click(&mut a, at(8, 0)); // below the last line
        assert_eq!(a.editor.cursor().0, 1);
    }

    #[test]
    fn clicks_outside_the_editor_are_ignored() {
        let (mut a, _w, _d) = mouse_app(None);
        click(&mut a, at(0, 2));
        click(&mut a, (5, 0)); // header row
        click(&mut a, (5, 11)); // footer row, below the area
        assert_eq!(a.editor.cursor(), (0, 2));
        assert_eq!(a.text(), "hello world\nsecond line");
    }

    #[test]
    fn drag_selects_and_copy_reaches_the_clipboard() {
        let (mut a, written, _d) = mouse_app(None);
        let (c0, r0) = at(0, 0);
        let (c1, r1) = at(0, 5);
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), c0, r0));
        a.on_mouse(mouse(MouseEventKind::Drag(LEFT), c1, r1));
        a.on_mouse(mouse(MouseEventKind::Up(LEFT), c1, r1));
        assert_eq!(a.editor.selection_range(), Some(((0, 0), (0, 5))));
        a.on_key(key(KeyCode::Char('C'), KeyModifiers::CONTROL | KeyModifiers::SHIFT), &Mock::new(BASH, true));
        assert_eq!(*written.borrow(), ["hello"]);
        assert_eq!(a.text(), "hello world\nsecond line", "copy leaves the text alone");
    }

    #[test]
    fn dragging_across_lines_and_past_the_edge_selects_through() {
        let (mut a, _w, _d) = mouse_app(None);
        let (c0, r0) = at(0, 6);
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), c0, r0));
        a.on_mouse(mouse(MouseEventKind::Drag(LEFT), 200, 200)); // far outside: clamps to the last cell
        assert_eq!(selected(&mut a), "world\nsecond line");
    }

    #[test]
    fn shift_click_extends_the_selection() {
        let (mut a, _w, _d) = mouse_app(None);
        click(&mut a, at(0, 2));
        let (c, r) = at(0, 7);
        a.on_mouse(MouseEvent { kind: MouseEventKind::Down(LEFT), column: c, row: r, modifiers: KeyModifiers::SHIFT });
        assert_eq!(a.editor.selection_range(), Some(((0, 2), (0, 7))));
    }

    #[test]
    fn double_click_selects_a_word_and_triple_click_the_line() {
        let (mut a, _w, _d) = mouse_app(None);
        let (c, r) = at(0, 8); // inside "world"
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), c, r));
        a.on_mouse(mouse(MouseEventKind::Up(LEFT), c, r));
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), c, r));
        assert_eq!(selected(&mut a), "world");
        a.on_mouse(mouse(MouseEventKind::Up(LEFT), c, r));
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), c, r));
        assert_eq!(selected(&mut a), "hello world");
    }

    #[test]
    fn clicks_at_different_cells_are_not_a_double_click() {
        let (mut a, _w, _d) = mouse_app(None);
        click(&mut a, at(0, 2));
        click(&mut a, at(0, 8));
        assert!(!a.has_selection());
        assert_eq!(a.editor.cursor(), (0, 8));
    }

    #[test]
    fn shift_arrows_select_and_typing_replaces_the_selection() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Up, NONE), &rex); // history is empty: stays put
        a.status = None;
        click(&mut a, at(0, 0));
        for _ in 0..5 {
            a.on_key(key(KeyCode::Right, KeyModifiers::SHIFT), &rex);
        }
        assert_eq!(selected(&mut a), "hello");
        a.on_key(key(KeyCode::Char('J'), KeyModifiers::SHIFT), &rex);
        assert_eq!(a.text(), "J world\nsecond line");
    }

    #[test]
    fn shift_up_at_the_first_line_selects_instead_of_browsing_history() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        click(&mut a, at(0, 4));
        a.on_key(key(KeyCode::Up, KeyModifiers::SHIFT), &rex);
        assert!(a.status.is_none(), "{:?}", a.status);
        assert_eq!(a.text(), "hello world\nsecond line");
    }

    #[test]
    fn shift_home_and_end_select_to_the_line_edges() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        click(&mut a, at(0, 5));
        a.on_key(key(KeyCode::End, KeyModifiers::SHIFT), &rex);
        assert_eq!(selected(&mut a), " world");
        click(&mut a, at(0, 5));
        a.on_key(key(KeyCode::Home, KeyModifiers::SHIFT), &rex);
        assert_eq!(selected(&mut a), "hello");
    }

    #[test]
    fn ctrl_shift_right_selects_a_word() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        click(&mut a, at(0, 0));
        a.on_key(key(KeyCode::Right, KeyModifiers::CONTROL | KeyModifiers::SHIFT), &rex);
        let s = selected(&mut a);
        assert!(s.starts_with("hello") && !s.contains("world"), "{s:?}");
    }

    #[test]
    fn alt_shift_arrows_select_by_word() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        click(&mut a, at(0, 0));
        a.on_key(key(KeyCode::Right, KeyModifiers::ALT | KeyModifiers::SHIFT), &rex);
        let s = selected(&mut a);
        assert!(s.starts_with("hello") && !s.contains("world"), "{s:?}");
        a.on_key(key(KeyCode::End, NONE), &rex);
        a.on_key(key(KeyCode::Left, KeyModifiers::ALT | KeyModifiers::SHIFT), &rex);
        assert!(!selected(&mut a).is_empty());
    }

    #[test]
    fn backspace_deletes_the_selection() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        click(&mut a, at(0, 0));
        for _ in 0..6 {
            a.on_key(key(KeyCode::Right, KeyModifiers::SHIFT), &rex);
        }
        a.on_key(key(KeyCode::Backspace, NONE), &rex);
        assert_eq!(a.text(), "world\nsecond line");
    }

    #[test]
    fn select_all_then_cut_empties_the_draft_and_fills_the_clipboard() {
        let (mut a, written, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('a'), KeyModifiers::ALT), &rex);
        a.on_key(key(KeyCode::Char('X'), KeyModifiers::CONTROL | KeyModifiers::SHIFT), &rex);
        assert_eq!(a.text(), "");
        assert_eq!(*written.borrow(), ["hello world\nsecond line"]);
    }

    #[test]
    fn plain_ctrl_x_cuts_and_ctrl_a_still_goes_to_line_start() {
        let (mut a, written, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('a'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.editor.cursor(), (1, 0), "ctrl+a is not select-all");
        assert!(!a.has_selection());
        click(&mut a, at(0, 0));
        a.on_key(key(KeyCode::End, KeyModifiers::SHIFT), &rex);
        a.on_key(key(KeyCode::Char('x'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.text(), "\nsecond line");
        assert_eq!(*written.borrow(), ["hello world"]);
    }

    #[test]
    fn ctrl_c_copies_a_selection_but_still_discards_without_one() {
        let (mut a, written, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        click(&mut a, at(0, 0));
        a.on_key(key(KeyCode::End, KeyModifiers::SHIFT), &rex);
        a.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), &rex);
        assert_eq!(*written.borrow(), ["hello world"]);
        assert!(!a.quit);
        assert!(!a.discard_armed, "copying is not the first half of a discard");
        a.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), &rex);
        assert!(a.discard_armed, "no selection: the documented discard behavior");
        a.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), &rex);
        assert!(a.quit);
    }

    #[test]
    fn copy_with_nothing_selected_does_not_touch_the_clipboard() {
        let (mut a, written, _d) = mouse_app(None);
        a.on_key(key(KeyCode::Char('C'), KeyModifiers::CONTROL | KeyModifiers::SHIFT), &Mock::new(BASH, true));
        assert!(written.borrow().is_empty());
        assert!(!a.quit);
    }

    #[test]
    fn ctrl_v_pastes_the_system_clipboard_over_the_selection() {
        let (mut a, _w, _d) = mouse_app(Some("SYS"));
        let rex = Mock::new(BASH, true);
        click(&mut a, at(0, 0));
        for _ in 0..5 {
            a.on_key(key(KeyCode::Right, KeyModifiers::SHIFT), &rex);
        }
        a.on_key(key(KeyCode::Char('v'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.text(), "SYS world\nsecond line");
    }

    #[test]
    fn ctrl_v_falls_back_to_the_internal_buffer_when_no_helper_reads() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Char('a'), KeyModifiers::ALT), &rex);
        a.on_key(key(KeyCode::Char('x'), KeyModifiers::CONTROL), &rex);
        a.on_key(key(KeyCode::Char('v'), KeyModifiers::CONTROL), &rex);
        assert_eq!(a.text(), "hello world\nsecond line");
    }

    #[test]
    fn terminal_paste_event_still_inserts_text() {
        let (mut a, _w, _d) = mouse_app(Some("ignored"));
        a.on_paste("X\r\nY");
        assert_eq!(a.text(), "hello world\nsecond lineX\nY");
    }

    #[test]
    fn mouse_does_nothing_while_confirming_a_send() {
        let (mut a, _w, _d) = mouse_app(None);
        let rex = Mock::new(SLEEP, true); // unknown program: asks first
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert!(matches!(a.mode, Mode::Confirm(_)));
        let before = (a.text(), a.editor.cursor());
        click(&mut a, at(0, 3));
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), 3, 3));
        a.on_mouse(mouse(MouseEventKind::Drag(LEFT), 9, 3));
        a.on_mouse(mouse(MouseEventKind::ScrollDown, 3, 3));
        assert!(matches!(a.mode, Mode::Confirm(_)));
        assert_eq!((a.text(), a.editor.cursor()), before);
        assert!(!a.has_selection());
        assert!(rex.calls().is_empty());
    }

    #[test]
    fn mouse_wheel_moves_the_history_selection_in_search() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let own = dir.path().join("history.jsonl");
        for t in ["one", "two", "three"] {
            history::append_own(&own, t, None).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut a = app_in(&dir, After::Stay);
        a.on_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL), &Mock::new(BASH, true));
        let sel = |a: &App| match &a.mode {
            Mode::Search(s) => (s.selected, s.results.len()),
            _ => panic!("not searching"),
        };
        assert_eq!(sel(&a), (0, 3));
        a.on_mouse(mouse(MouseEventKind::ScrollDown, 5, 5));
        a.on_mouse(mouse(MouseEventKind::ScrollDown, 5, 5));
        a.on_mouse(mouse(MouseEventKind::ScrollDown, 5, 5));
        assert_eq!(sel(&a), (2, 3), "stops at the last result");
        a.on_mouse(mouse(MouseEventKind::ScrollUp, 5, 5));
        assert_eq!(sel(&a), (1, 3));
        assert!(a.text().is_empty(), "wheel in search never edits the draft");
    }

    #[test]
    fn mouse_wheel_scrolls_the_editor() {
        let (mut a, _w, _d) = mouse_app(None);
        a.on_paste(&(0..40).map(|i| format!("\nline {i}")).collect::<String>());
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(50, 14)).unwrap();
        t.draw(|f| crate::ui::draw(f, &a)).unwrap();
        let top = a.editor.scroll_offset().0;
        assert!(top > 0, "the cursor at the end scrolled the view");
        let (c, r) = (a.editor_area.get().x + 2, a.editor_area.get().y + 1);
        a.on_mouse(mouse(MouseEventKind::ScrollUp, c, r));
        assert_eq!(a.editor.scroll_offset().0, top - WHEEL_ROWS as u16);
        assert!(a.text().starts_with("hello world"), "scrolling never edits");
    }

    #[test]
    fn drag_after_the_editor_area_shrinks_to_nothing_does_not_panic() {
        let (mut a, _w, _d) = mouse_app(None);
        a.on_mouse(mouse(MouseEventKind::Down(LEFT), 3, 2));
        a.editor_area.set(Rect::new(5, 5, 0, 0)); // pane resized away mid-drag
        a.on_mouse(mouse(MouseEventKind::Drag(LEFT), 9, 9));
        a.on_mouse(mouse(MouseEventKind::Up(LEFT), 9, 9));
    }

    #[test]
    fn a_draft_of_only_control_characters_says_why_nothing_was_sent() {
        let (mut a, _d) = app(After::Stay);
        let rex = Mock::new(BASH, true);
        a.on_paste("\u{1b}\u{7}");
        for press in [key(KeyCode::Enter, NONE), key(KeyCode::Char('o'), KeyModifiers::CONTROL)] {
            a.status = None;
            a.on_key(press, &rex);
            assert!(a.status.as_deref().is_some_and(|s| s.starts_with("Nothing to send")), "{:?}", a.status);
            assert!(matches!(a.mode, Mode::Compose));
        }
        assert!(rex.calls().is_empty());
        assert_eq!(a.text(), "\u{1b}\u{7}", "the draft is left alone");
    }

    // ---- random input must never panic -------------------------------------

    /// Small deterministic generator, so a failure names a seed that replays.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
            xs[self.below(xs.len())]
        }
    }

    /// Text that is awkward for an editor: wide, combining, joined, zero-width,
    /// control, tab, CRLF and a line far wider than any pane.
    const NASTY: &[&str] = &[
        "",
        "a",
        " ",
        "\t",
        "\n",
        "\r\n",
        "\r",
        "one\r\ntwo\rthree\n",
        "\tindented\ttabs\t",
        "日本語のテキスト",
        "e\u{301}e\u{301}",
        "👨‍👩‍👧‍👦🏳️‍🌈👍🏽",
        "\u{200b}\u{200d}\u{feff}",
        "\u{1b}[201~\u{0}\u{7}\u{7f}",
        "اختبار עברית",
        "word_one word-two  three\n\n\nfour",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
    ];

    fn random_key(r: &mut Rng) -> KeyEvent {
        let code = match r.below(22) {
            0 => KeyCode::Enter,
            1 => KeyCode::Esc,
            2 => KeyCode::Backspace,
            3 => KeyCode::Delete,
            4 => KeyCode::Left,
            5 => KeyCode::Right,
            6 => KeyCode::Up,
            7 => KeyCode::Down,
            8 => KeyCode::Home,
            9 => KeyCode::End,
            10 => KeyCode::PageUp,
            11 => KeyCode::PageDown,
            12 => KeyCode::Tab,
            13 => KeyCode::BackTab,
            14 => KeyCode::F(r.below(12) as u8 + 1),
            15 => KeyCode::Null,
            16 | 17 => KeyCode::Char(r.pick(&['é', '日', '👍', '\u{301}', '\u{200d}', ' ', '_', '-', 'x', 'Q'])),
            _ => KeyCode::Char((b'a' + r.below(26) as u8) as char),
        };
        let mut m = KeyModifiers::NONE;
        for bit in [KeyModifiers::CONTROL, KeyModifiers::ALT, KeyModifiers::SHIFT] {
            if r.below(4) == 0 {
                m |= bit;
            }
        }
        key(code, m)
    }

    fn random_mouse(r: &mut Rng) -> MouseEvent {
        let button = r.pick(&[MouseButton::Left, MouseButton::Left, MouseButton::Right, MouseButton::Middle]);
        let kind = match r.below(8) {
            0 | 1 => MouseEventKind::Down(button),
            2 | 3 => MouseEventKind::Drag(button),
            4 => MouseEventKind::Up(button),
            5 => MouseEventKind::ScrollUp,
            6 => MouseEventKind::ScrollDown,
            _ => MouseEventKind::Moved,
        };
        let cell = |r: &mut Rng| if r.below(20) == 0 { u16::MAX - r.below(2) as u16 } else { r.below(30) as u16 };
        let modifiers = if r.below(4) == 0 { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
        MouseEvent { kind, column: cell(r), row: cell(r), modifiers }
    }

    /// Runs `steps` random events against a fresh app; returns the log on a panic.
    fn fuzz_once(seed: u64, steps: usize, target: &'static str, after: After) -> Result<(), String> {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let own = dir.path().join("history.jsonl");
        for t in ["plain", "two\nlines", "日本語 👍", "tab\there", ""] {
            let _ = history::append_own(&own, t, None);
        }
        let mut a = app_in(&dir, after);
        a.set_wrap(!seed.is_multiple_of(4));
        let rex = Mock::new(target, true);
        // `sleep` is neither a shell nor an agent, so every send to it is confirmed first.
        let risky_target = target == SLEEP;
        let mut r = Rng(seed | 1);
        let log = RefCell::new(Vec::<String>::new());
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for _ in 0..steps {
                let before = rex.calls().len();
                let was = match a.mode {
                    Mode::Compose => 'c',
                    Mode::Search(_) => 's',
                    Mode::Confirm(_) => 'y',
                    Mode::EnterRetry(_) => 'r',
                };
                let mut pressed = None;
                match r.below(16) {
                    0..=8 => {
                        let k = random_key(&mut r);
                        log.borrow_mut().push(format!("key {:?} {:?}", k.code, k.modifiers));
                        pressed = Some(k);
                        a.on_key(k, &rex);
                    }
                    9 | 10 => {
                        let s = r.pick(NASTY);
                        log.borrow_mut().push(format!("paste {s:?}"));
                        a.on_paste(s);
                    }
                    11 | 12 => {
                        let m = random_mouse(&mut r);
                        log.borrow_mut().push(format!("mouse {m:?}"));
                        a.on_mouse(m);
                    }
                    13 => {
                        rex.fail_paste.set(r.below(3) == 0);
                        rex.fail_enter.set(r.below(3) == 0);
                        rex.fail_process.set(r.below(5) == 0);
                        a.on_target_update(if r.below(2) == 0 {
                            Err("gone".into())
                        } else {
                            Ok(TargetInfo::unknown())
                        });
                        a.history_dirty.store(true, Ordering::Relaxed);
                        log.borrow_mut().push("faults".into());
                    }
                    _ => {
                        let (w, h) = (r.below(40) as u16, r.below(14) as u16);
                        log.borrow_mut().push(format!("draw {w}x{h}"));
                        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
                        t.draw(|f| crate::ui::draw(f, &a)).unwrap();
                    }
                }
                // Nothing reaches the target except through the keys that say so.
                let sent = rex.calls()[before..].to_vec();
                let plain = pressed.is_some_and(|k| !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT));
                let is = |c: KeyCode| pressed.is_some_and(|k| k.code == c);
                let send_key = is(KeyCode::Enter) || (is(KeyCode::Char('o')) && !plain);
                let yes = plain && (is(KeyCode::Char('y')) || is(KeyCode::Char('Y')));
                if sent.iter().any(|c| c.starts_with("paste:")) {
                    assert!(was != 's' && was != 'r', "pasted from mode {was}: {sent:?}");
                    assert!(
                        if was == 'y' { yes } else { send_key },
                        "pasted on the wrong key from mode {was}: {sent:?}"
                    );
                    assert!(was == 'y' || !risky_target, "sent to a risky target without asking: {sent:?}");
                    assert_eq!(sent.iter().filter(|c| c.starts_with("paste:")).count(), 1, "{sent:?}");
                }
                if sent.iter().any(|c| c == "enter") {
                    assert!(
                        if was == 'y' { yes } else { is(KeyCode::Enter) || send_key },
                        "Enter pressed on the wrong key: {sent:?}"
                    );
                    assert!(was != 's', "{sent:?}");
                }
                // Invariants that hold whatever was pressed.
                let (row, col) = (a.editor.cursor().0, a.editor.cursor().1);
                assert!(row < a.editor.lines().len(), "cursor row {row} past the last line");
                assert!(col <= a.editor.lines()[row].chars().count(), "cursor col {col} past the line end");
                let _ = a.unsent_text();
                if a.quit {
                    break;
                }
            }
        }));
        run.map_err(|payload| {
            let why = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()));
            let log = log.borrow();
            let tail = &log[log.len().saturating_sub(25)..];
            format!("seed {seed} panicked ({why:?}) after {} events; last:\n{}", log.len(), tail.join("\n"))
        })
    }

    #[test]
    fn random_keys_pastes_clicks_and_resizes_never_panic() {
        let seeds: u64 = std::env::var("REX_COMPOSER_FUZZ_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(150);
        let mut failures = vec![];
        for seed in 1..=seeds {
            let target = [BASH, SLEEP, CLAUDE][(seed % 3) as usize];
            let after = if seed % 5 == 0 { After::Close } else { After::Stay };
            if let Err(e) = fuzz_once(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), 400, target, after) {
                failures.push(e);
                if failures.len() >= 3 {
                    break;
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }

    // ---- saved drafts ------------------------------------------------------

    fn ctrl(c: char) -> KeyEvent {
        key(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn saved_texts(dir: &Path) -> Vec<String> {
        drafts::Saved::load(dir).list.entries.into_iter().map(|e| e.text).collect()
    }

    #[test]
    fn a_saved_draft_is_announced_restored_and_leaves_the_disk() {
        let (mut a, d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        let dir = d.path().join("drafts");
        a.use_drafts(dir.clone());
        assert_eq!(a.status, None, "nothing to announce");
        a.on_key(ctrl('g'), &rex);
        assert_eq!(a.status.as_deref(), Some("No saved drafts"));
        assert!(matches!(a.mode, Mode::Compose));

        drafts::save(&dir, "one\ntwo").unwrap();
        a.use_drafts(dir.clone());
        assert!(a.status.as_deref().unwrap().contains("Ctrl+G"));
        a.on_key(ctrl('g'), &rex);
        a.on_key(key(KeyCode::Esc, NONE), &rex);
        assert_eq!(saved_texts(&dir), ["one\ntwo"], "looking does not take it");
        a.on_key(ctrl('g'), &rex);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.text(), "one\ntwo");
        assert_eq!(a.cursor(), (1, 3));
        assert!(saved_texts(&dir).is_empty());
        assert!(rex.calls().is_empty(), "restoring never sends");
        a.on_key(ctrl('z'), &rex);
        assert_eq!(a.text(), "one\ntwo", "undo cannot lose the only copy");
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(rex.calls(), ["paste:one\ntwo", "enter", "focus"]);
    }

    #[test]
    fn restoring_over_a_draft_swaps_them() {
        let (mut a, d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        let dir = d.path().join("drafts");
        a.use_drafts(dir.clone());
        drafts::save(&dir, "earlier").unwrap();
        type_str(&mut a, &rex, "current");
        a.on_key(ctrl('g'), &rex);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.text(), "earlier");
        assert_eq!(saved_texts(&dir), ["current"]);
        a.on_key(ctrl('g'), &rex);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.text(), "current");
        assert_eq!(saved_texts(&dir), ["earlier"]);
    }

    #[test]
    fn restoring_while_browsing_saves_the_draft_and_not_the_history_entry() {
        let (mut a, d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        let dir = d.path().join("drafts");
        history::append_own(&a.paths().own, "ls", None).unwrap();
        a.history_dirty.store(true, Ordering::Relaxed);
        a.use_drafts(dir.clone());
        drafts::save(&dir, "earlier").unwrap();
        type_str(&mut a, &rex, "current");
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.text(), "ls");
        a.on_key(ctrl('g'), &rex);
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.text(), "earlier");
        assert_eq!(saved_texts(&dir), ["current"]);
    }

    #[test]
    fn a_draft_another_composer_took_leaves_the_current_one_alone() {
        let (mut a, d) = app(After::Close);
        let rex = Mock::new(BASH, true);
        let dir = d.path().join("drafts");
        a.use_drafts(dir.clone());
        let path = drafts::save(&dir, "earlier").unwrap();
        type_str(&mut a, &rex, "current");
        a.on_key(ctrl('g'), &rex);
        std::fs::remove_file(path).unwrap();
        a.on_key(key(KeyCode::Enter, NONE), &rex);
        assert_eq!(a.text(), "current");
        assert!(a.status.as_deref().unwrap().contains("gone"));
        assert!(saved_texts(&dir).is_empty(), "no stray copy of the current draft");
    }

    #[test]
    fn startup_loads_history_lazily_on_first_browse_or_search() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        history::append_own(&dir.path().join("history.jsonl"), "echo lazy", None).unwrap();
        let mut a = app_in(&dir, After::Stay);
        assert_eq!(a.history_len(), 0, "App::new skips disk I/O until history is accessed");
        let rex = Mock::new(BASH, true);
        a.on_key(key(KeyCode::Up, NONE), &rex);
        assert_eq!(a.history_len(), 1);
        assert_eq!(a.text(), "echo lazy");
        assert_eq!(a.browse_position(), Some((1, 1)));
    }

    #[test]
    fn tab_loads_selected_search_result_and_stats_track_draft_and_selection() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        history::append_own(&dir.path().join("history.jsonl"), "cargo clippy", None).unwrap();
        let mut a = app_in(&dir, After::Stay);
        let rex = Mock::new(BASH, true);
        assert_eq!(a.draft_stats(), (0, 0));
        assert_eq!(a.selection_chars(), 0);
        a.on_key(key(KeyCode::Char('r'), KeyModifiers::CONTROL), &rex);
        a.on_key(key(KeyCode::Tab, NONE), &rex);
        assert!(matches!(a.mode, Mode::Compose));
        assert_eq!(a.text(), "cargo clippy");
        assert_eq!(a.draft_stats(), (1, 12));
        a.editor.select_all();
        assert_eq!(a.selection_chars(), 12);
    }
}
