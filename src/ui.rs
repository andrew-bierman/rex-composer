//! Rendering. Reads App, never mutates it.

use crate::app::{App, Mode, Search};
use crate::history::{Entry, Source};
use crate::target::Kind;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as MatcherConfig, Matcher, Utf32Str};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui_textarea::WrapMode;
use std::cell::RefCell;
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const DIM: Style = Style::new().fg(Color::DarkGray);
const MATCH_STYLE: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);

struct HighlightScratch {
    matcher: Matcher,
    buf: Vec<char>,
    indices: Vec<u32>,
}

thread_local! {
    static HIGHLIGHT_SCRATCH: RefCell<HighlightScratch> = RefCell::new(HighlightScratch {
        matcher: Matcher::new(MatcherConfig::DEFAULT),
        buf: Vec::new(),
        indices: Vec::new(),
    });
}

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let body = if area.height < 4 {
        area
    } else if area.height < 6 {
        let [header, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).areas(area);
        f.render_widget(Paragraph::new(header_line(app, header.width)), header);
        body
    } else {
        let [header, body, footer] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)]).areas(area);
        f.render_widget(Paragraph::new(header_line(app, header.width)), header);
        f.render_widget(Paragraph::new(footer_line(app, footer.width)), footer);
        body
    };
    match &app.mode {
        Mode::Search(s) => draw_search(f, body, s, app),
        _ => draw_editor(f, body, app),
    }
    if let Mode::Confirm(plan) = &app.mode {
        draw_confirm(f, area, plan.text.lines().count(), plan.confirm.as_deref().unwrap_or(""), plan.enter);
    }
}

/// `s` on one line. A cell never holds a control character, so a newline or tab
/// would otherwise vanish and glue the words around it together.
fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if !c.is_control() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out
}

fn truncate_right(s: &str, max_width: usize) -> String {
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let limit = max_width - 1;
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > limit {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn truncate_left(s: &str, max_width: usize) -> String {
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let limit = max_width - 1;
    for (idx, _) in s.match_indices('/') {
        let tail = &s[idx..];
        if tail.len() > 1 && tail.width() <= limit {
            return format!("…{tail}");
        }
    }
    let mut rev_chars = Vec::new();
    let mut used = 0;
    for ch in s.chars().rev() {
        let w = ch.width().unwrap_or(0);
        if used + w > limit {
            break;
        }
        rev_chars.push(ch);
        used += w;
    }
    let tail: String = rev_chars.into_iter().rev().collect();
    format!("…{tail}")
}

fn header_line(app: &App, width: u16) -> Line<'static> {
    let t = &app.target;
    let (label, color) = match &t.kind {
        Kind::Shell => ("shell".to_string(), Color::Green),
        Kind::Agent(a) => (format!("agent:{a}"), Color::Magenta),
        Kind::Other => ("running".to_string(), Color::Yellow),
        Kind::Unknown => ("unknown".to_string(), Color::Red),
    };
    let kind_str = format!(" [{label}]");
    let mut spans = vec![
        Span::styled(" -> ", DIM),
        Span::styled(t.name.clone(), Style::new().add_modifier(Modifier::BOLD)),
        Span::styled(kind_str.clone(), Style::new().fg(color)),
    ];
    if width >= 36 {
        let cwd = t.display_cwd();
        let base_width = 4 + t.name.width() + kind_str.width() + 2;
        let avail = (width as usize).saturating_sub(base_width);
        if !cwd.is_empty() && avail >= 3 {
            let shown = if width < 56 || cwd.width() > avail { truncate_left(&cwd, avail) } else { cwd };
            spans.push(Span::styled(format!("  {shown}"), DIM));
        }
    }
    Line::from(spans)
}

fn footer_line(app: &App, width: u16) -> Line<'static> {
    let w = width as usize;
    if let Some(s) = &app.status {
        return Line::styled(truncate_right(&one_line(&format!(" {s}")), w), Style::new().fg(Color::Yellow));
    }
    // The confirm and retry footers name the only keys that work, so they stay.
    if let (Some(e), Mode::Compose | Mode::Search(_)) = (&app.target_error, &app.mode) {
        return Line::styled(truncate_right(&one_line(&format!(" {e}")), w), Style::new().fg(Color::Yellow));
    }
    let hints = match (&app.mode, w) {
        // With --no-enter, Enter and Ctrl+O trade places.
        (Mode::Compose, 96..) if !app.enter_sends() => {
            " Enter paste  S-Enter/A-Enter/C-j newline  C-o send + Enter  C-r history  C-z undo  Esc cancel"
        }
        (Mode::Compose, 52..=95) if !app.enter_sends() => " Enter paste  C-o send  C-j nl  C-r hist  Esc cancel",
        (Mode::Compose, _) if !app.enter_sends() => " Enter paste  C-o send  Esc quit",
        (Mode::Compose, 96..) => {
            " Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history  C-z undo  Esc cancel"
        }
        (Mode::Compose, 52..=95) => " Enter send  C-j nl  C-r hist  C-z undo  Esc cancel",
        (Mode::Compose, _) => " Enter send  C-r hist  Esc quit",
        (Mode::Search(s), 52..) if s.drafts.is_some() => " type to filter  Up/Dn move  Enter restore  Esc back",
        (Mode::Search(s), _) if s.drafts.is_some() => " Up/Dn  Enter restore  Esc back",
        (Mode::Search(_), 88..) => " type to filter  Up/Down/PgUp/PgDn select  Enter or double-click load  Esc back",
        (Mode::Search(_), 52..=87) => " filter  Up/Dn move  Enter load  Esc back",
        (Mode::Search(_), _) => " Up/Dn  Enter load  Esc back",
        (Mode::Confirm(_), 52..) => " y send  n cancel",
        (Mode::Confirm(_), _) => " y send  n back",
        (Mode::EnterRetry(_), 88..) => " Enter retry Enter only  Esc give up",
        (Mode::EnterRetry(_), 52..=87) => " Enter retry  Esc give up",
        (Mode::EnterRetry(_), _) => " Enter retry  Esc quit",
    };
    Line::styled(truncate_right(hints, w), DIM)
}

pub fn editor_block() -> Block<'static> {
    Block::default().borders(Borders::ALL).title(" compose ")
}

fn compose_badge(app: &App) -> Option<String> {
    if let Some((pos, total)) = app.browse_position() {
        return Some(format!(" history {pos}/{total} "));
    }
    let sel = app.selection_chars();
    if sel > 0 {
        return Some(format!(" sel {sel}ch "));
    }
    let (lines, chars) = app.draft_stats();
    if chars == 0 {
        return (!app.enter_sends()).then(|| " paste-only ".to_string());
    }
    let suffix = if app.enter_sends() { "" } else { " · paste-only" };
    if lines > 1 { Some(format!(" {lines}L · {chars}ch{suffix} ")) } else { Some(format!(" {chars}ch{suffix} ")) }
}

/// With wrapping on, the cursor after a row that fills the width has no cell of
/// its own and the library leaves it out. Show it on the border next to the text.
fn draw_cursor_past_full_row(f: &mut Frame, inner: Rect, app: &App) {
    let cursor = app.editor.screen_cursor();
    if app.editor.wrap_mode() == WrapMode::None || cursor.col < usize::from(inner.width) {
        return;
    }
    let Some(y) = cursor.row.checked_sub(usize::from(app.editor.scroll_offset().0)) else { return };
    if y >= usize::from(inner.height) {
        return;
    }
    let y = inner.y + y as u16;
    let style = app.editor.cursor_style();
    let buf = f.buffer_mut();
    // Joined characters can take fewer cells than the library counts. Then the
    // cursor did fit, and must not show twice.
    let drawn = (inner.left()..inner.right()).any(|x| buf[(x, y)].modifier.contains(style.add_modifier));
    if !drawn && let Some(cell) = buf.cell_mut((inner.right(), y)) {
        cell.set_style(style);
    }
}

fn draw_editor(f: &mut Frame, area: Rect, app: &App) {
    // Render the real editor, not a clone: it records the scroll offset that
    // mouse positions are converted with. When the interior collapses to zero
    // cells (e.g., 1x1 or 2x2 panes), skip rendering the textarea so
    // `ratatui-textarea`'s `next_scroll_top(..., 0)` does not push viewport
    // scroll past the cursor and leave the editor looking blank after resize.
    let block = editor_block();
    let inner = block.inner(area);
    app.editor_area.set(inner);
    if inner.width == 0 || inner.height == 0 {
        f.render_widget(block, area);
        return;
    }
    f.render_widget(&app.editor, area);
    draw_cursor_past_full_row(f, inner, app);
    if area.height >= 3
        && area.width >= 32
        && let Some(badge) = compose_badge(app)
    {
        let badge_w = badge.width();
        // Leave clear breathing room past the left `" compose "` title and corners.
        if badge_w + 14 <= usize::from(area.width)
            && let Ok(w) = u16::try_from(badge_w)
        {
            let x = area.right().saturating_sub(1 + w);
            f.render_widget(Paragraph::new(Line::styled(badge, DIM)), Rect::new(x, area.y, w, 1));
        }
    }
}

fn highlighted_spans(text: &str, pat: Option<&Pattern>, scratch: &mut HighlightScratch) -> Vec<Span<'static>> {
    let Some(pat) = pat else {
        return vec![Span::raw(text.to_owned())];
    };
    scratch.buf.clear();
    scratch.indices.clear();
    let haystack = Utf32Str::new(text, &mut scratch.buf);
    if pat.indices(haystack, &mut scratch.matcher, &mut scratch.indices).is_none() || scratch.indices.is_empty() {
        return vec![Span::raw(text.to_owned())];
    }
    scratch.indices.sort_unstable();
    scratch.indices.dedup();
    let mut spans = Vec::new();
    let mut run = String::new();
    let mut run_highlighted = false;
    let mut idx_pos = 0;
    for (ci, ch) in text.chars().enumerate() {
        let matched = scratch.indices.get(idx_pos).is_some_and(|&m| m as usize == ci);
        if matched {
            idx_pos += 1;
        }
        if !run.is_empty() && matched != run_highlighted {
            let chunk = std::mem::take(&mut run);
            spans.push(if run_highlighted { Span::styled(chunk, MATCH_STYLE) } else { Span::raw(chunk) });
        }
        run_highlighted = matched;
        run.push(ch);
    }
    if !run.is_empty() {
        spans.push(if run_highlighted { Span::styled(run, MATCH_STYLE) } else { Span::raw(run) });
    }
    spans
}

/// Seconds as a short age: `now`, `5m`, `3h`, `12d`.
fn age(secs: f64) -> String {
    match secs.max(0.0) as u64 / 60 {
        0 => "now".to_string(),
        m @ 1..60 => format!("{m}m"),
        m @ 60..1440 => format!("{}h", m / 60),
        m => format!("{}d", m / 1440),
    }
}

fn first_line(e: &Entry) -> String {
    let mut lines = e.text.lines();
    let head = lines.next().unwrap_or("").to_string();
    match lines.count() {
        0 => head,
        n => format!("{head}  (+{n} lines)"),
    }
}

/// Rows of `list` given to the preview, border included. None unless an entry
/// has more to show than its row, and the list keeps at least half. It depends
/// on all results, not the selected one: the list must not change size, and so
/// move under the pointer, as the selection moves.
fn preview_height(list: Rect, results: &[Entry]) -> u16 {
    let more = |e: &Entry| e.text.trim_end().contains('\n') || e.text.width() + 2 > usize::from(list.width);
    if list.height >= 6 && results.iter().any(more) { list.height / 2 } else { 0 }
}

fn draw_preview(f: &mut Frame, area: Rect, e: &Entry) {
    let title = match e.text.lines().count() {
        1 => " preview ".to_string(),
        n => format!(" preview: {n} lines "),
    };
    let block = Block::default().borders(Borders::TOP).border_style(DIM).title(title);
    let inner = block.inner(area);
    // Each line takes a row or more, so later ones could not show anyway.
    let lines: Vec<Line> = e.text.lines().take(usize::from(inner.height)).map(|l| Line::from(one_line(l))).collect();
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), area);
}

fn draw_search(f: &mut Frame, area: Rect, s: &Search, app: &App) {
    let skipped = match app.ledger_skipped() {
        0 => String::new(),
        n => format!(", {n} unreadable ledger lines skipped"),
    };
    let title = match &s.drafts {
        Some(saved) => format!(" saved drafts: {} of {} ", s.results.len(), saved.list.entries.len()),
        None => format!(" history: {} of {}{skipped} ", s.results.len(), app.history_len()),
    };
    let title = truncate_right(&title, area.width.saturating_sub(2) as usize);
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    // Until a list is drawn below, there is nothing to click.
    let offset = app.results_view.get().1;
    app.results_view.set((Rect::default(), offset));
    let query_line = Line::from(vec![Span::styled("> ", DIM), Span::raw(s.query.clone())]);
    if inner.height == 1 {
        f.render_widget(Paragraph::new(query_line), inner);
        return;
    }
    let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    f.render_widget(Paragraph::new(query_line), q);
    let [list, preview] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(preview_height(list, &s.results))]).areas(list);
    if let Some(e) = s.results.get(s.selected).filter(|_| preview.height > 0) {
        draw_preview(f, preview, e);
    }
    if list.width == 0 || list.height == 0 {
        return;
    }
    if s.results.is_empty() {
        let msg = match (&s.drafts, s.query.trim().is_empty()) {
            (Some(_), _) => " No matching drafts",
            (None, true) => " No history yet",
            (None, false) => " No matching history",
        };
        f.render_widget(Paragraph::new(Line::styled(truncate_right(msg, usize::from(list.width)), DIM)), list);
        app.results_view.set((list, 0));
        return;
    }
    let height = usize::from(list.height);
    let selected = s.selected.min(s.results.len() - 1);
    let prev_offset = offset.min(s.results.len().saturating_sub(height));
    let new_offset = if selected < prev_offset {
        selected
    } else if selected >= prev_offset + height {
        selected + 1 - height
    } else {
        prev_offset
    };
    let visible = &s.results[new_offset..(new_offset + height).min(s.results.len())];
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let target_cwd = app.target.cwd.as_deref();
    let pat = (!s.query.trim().is_empty()).then(|| Pattern::parse(&s.query, CaseMatching::Smart, Normalization::Smart));

    let items: Vec<ListItem> = HIGHLIGHT_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        visible
            .iter()
            .map(|e| {
                let tag = match e.source {
                    _ if s.drafts.is_some() => format!("{:>4} ", age(now - e.ts.unwrap_or(now))),
                    Source::Composer => "c ".to_string(),
                    Source::Ledger => "l ".to_string(),
                    Source::Shell => "s ".to_string(),
                };
                let same_cwd = target_cwd.is_some() && e.cwd.as_deref() == target_cwd;
                let tag_style = if same_cwd {
                    Style::new().fg(Color::Green)
                } else if e.source == Source::Composer && s.drafts.is_none() {
                    Style::new().fg(Color::Cyan)
                } else {
                    DIM
                };
                let avail = usize::from(inner.width).saturating_sub(tag.len());
                let display = truncate_right(&one_line(&first_line(e)), avail);
                let mut spans = Vec::with_capacity(4);
                spans.push(Span::styled(tag, tag_style));
                spans.extend(highlighted_spans(&display, pat.as_ref(), &mut scratch));
                ListItem::new(Line::from(spans))
            })
            .collect()
    });
    let rel_selected = selected.checked_sub(new_offset).filter(|&i| i < items.len());
    let mut state = ListState::default().with_selected(rel_selected);
    f.render_stateful_widget(
        List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        list,
        &mut state,
    );
    app.results_view.set((list, new_offset));
}

fn draw_confirm(f: &mut Frame, area: Rect, lines: usize, reason: &str, enter: bool) {
    let margin = if area.width < 30 { 2 } else { 4 };
    let w = area.width.saturating_sub(margin).clamp(10, 70).min(area.width);
    let h = 7.min(area.height);
    let r = Rect::new(area.x + (area.width.saturating_sub(w)) / 2, area.y + (area.height.saturating_sub(h)) / 2, w, h);
    let inner_w = w.saturating_sub(2) as usize;
    let full_prompt = format!("Send {lines} lines{}?", if enter { " and press Enter" } else { "" });
    let prompt_text = if full_prompt.width() <= inner_w {
        full_prompt
    } else {
        truncate_right(&format!("Send {lines}L{}?", if enter { "+Enter" } else { "" }), inner_w)
    };
    let prompt = Line::from(prompt_text);
    let reason_text = if area.height < 7 { truncate_right(reason, inner_w) } else { reason.to_string() };
    let reason_line = Line::styled(reason_text, Style::new().fg(Color::Yellow));
    let hint = Line::from(if w < 26 { "y:send n:back" } else { "y: send    n / Esc: back" });
    let text = if area.height < 7 {
        if h < 5 { vec![prompt, hint] } else { vec![prompt, reason_line, hint] }
    } else {
        vec![prompt, Line::from(""), reason_line, Line::from(""), hint]
    };
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(text).wrap(Wrap { trim: true }).block(Block::default().borders(Borders::ALL).title(" confirm ")),
        r,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{After, Config};
    use crate::history::Paths;
    use crate::send::ConfirmMode;
    use crate::target::TargetInfo;
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::Duration;

    fn render(app: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_header_editor_and_hints_in_a_tiny_pane() {
        let paths =
            Paths { own: "/nonexistent/h.jsonl".into(), ledger_dir: "/nonexistent".into(), shell_files: vec![] };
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
        target.kind = Kind::Shell;
        target.cwd = Some("/home/u/x".into());
        target.home = Some("/home/u".into());
        let mut app = App::new(cfg, target);
        app.on_paste("echo hi\nsecond");
        let out = render(&app, 60, 8);
        assert!(out.contains("bash [shell]  ~/x"), "{out}");
        assert!(out.contains("echo hi"), "{out}");
        assert!(out.contains("second"), "{out}");
        assert!(out.contains("Enter send"), "{out}");
    }

    #[test]
    fn records_the_text_area_inside_the_border() {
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
        let app = App::new(cfg, TargetInfo::unknown());
        render(&app, 60, 8);
        // Header takes row 0 and the footer row 7; the border takes one cell on each side.
        assert_eq!(app.editor_area.get(), Rect::new(1, 2, 58, 4));
    }

    fn test_app(cwd: &str) -> App {
        let paths =
            Paths { own: "/nonexistent/h.jsonl".into(), ledger_dir: "/nonexistent".into(), shell_files: vec![] };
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
        target.kind = Kind::Shell;
        target.cwd = Some(cwd.into());
        target.home = Some("/home/u".into());
        App::new(cfg, target)
    }

    #[test]
    fn long_lines_wrap_at_words_unless_turned_off() {
        let mut app = test_app("/home/u/x");
        app.on_paste("please refactor the parser and keep every test green");
        let out = render(&app, 30, 10);
        for word in ["please", "parser", "green"] {
            assert!(out.contains(word), "{word} is off screen: {out}");
        }
        app.set_wrap(false);
        let out = render(&app, 30, 10);
        assert!(out.contains("green") && !out.contains("please"), "{out}");
    }

    #[test]
    fn the_cursor_shows_once_wherever_it_is_in_a_wrapped_line() {
        // Ends exactly at the edge: the cursor after it has no cell in the text area.
        for text in ["abcdefghij".repeat(2), "ab cd 日本e\u{301} 👨\u{200d}👩\u{200d}👧 xyz".into()] {
            let mut app = test_app("/home/u/x");
            app.on_paste(&text);
            for col in 0..=text.chars().count() {
                app.editor.move_cursor(ratatui_textarea::CursorMove::Jump(0, col as u16));
                let mut t = Terminal::new(TestBackend::new(12, 12)).unwrap();
                t.draw(|f| draw(f, &app)).unwrap();
                let buf = t.backend().buffer();
                let shown = buf.content.iter().filter(|c| c.modifier.contains(Modifier::REVERSED)).count();
                // Code points inside a joined character have no place of their own.
                let edge = text.chars().nth(col).is_none_or(|c| c.width().unwrap_or(0) > 0);
                if edge {
                    assert!((1..=2).contains(&shown), "{shown} cursor cells at {col} in {text:?}");
                }
            }
        }
    }

    #[test]
    fn narrow_pane_truncates_cwd_from_left_and_uses_compact_footer() {
        let mut app = test_app("/home/u/Code/very-long-workspace-name/packages/web");
        app.on_paste("echo hi");
        let out = render(&app, 50, 8);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].contains("bash [shell]"), "{out}");
        assert!(lines[0].contains("…/"), "{out}");
        assert!(lines[0].ends_with("packages/web") || lines[0].contains("…/packages/web"), "{out}");
        assert!(lines[7].contains("Enter send"), "{out}");
        assert!(lines[7].contains("Esc quit"), "{out}");
    }

    #[test]
    fn ultra_narrow_pane_omits_cwd_and_keeps_name_kind() {
        let mut app = test_app("/home/u/Code/very-long-workspace-name/packages/web");
        app.on_paste("echo hi");
        let out = render(&app, 34, 6);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].contains("bash [shell]"), "{out}");
        assert!(!lines[0].contains("packages/web"), "{out}");
        assert!(lines[5].contains("Enter send  C-r hist  Esc quit"), "{out}");
    }

    #[test]
    fn confirm_dialog_omits_spacers_on_short_pane() {
        let mut app = test_app("/home/u/x");
        app.mode = Mode::Confirm(crate::send::Plan {
            text: "a\nb".into(),
            enter: true,
            confirm: Some("2 lines".into()),
            stripped: 0,
        });
        let out = render(&app, 34, 6);
        assert!(out.contains("y: send    n / Esc: back"), "{out}");
    }

    #[test]
    fn search_truncates_long_history_entries_cleanly() {
        let mut app = test_app("/home/u/x");
        app.mode = Mode::Search(Search {
            drafts: None,
            query: "cmd".into(),
            selected: 0,
            results: vec![Entry {
                ts: None,
                source: Source::Composer,
                cwd: None,
                text: "echo this-is-a-very-long-command-that-exceeds-narrow-width".into(),
            }],
        });
        let out = render(&app, 34, 6);
        assert!(out.contains("…"), "{out}");
    }

    fn searching(texts: &[&str], selected: usize) -> App {
        let mut app = test_app("/home/u/x");
        let results = texts
            .iter()
            .map(|t| Entry { ts: None, source: Source::Composer, cwd: None, text: t.to_string() })
            .collect();
        app.mode = Mode::Search(Search { query: String::new(), selected, results, drafts: None });
        app
    }

    #[test]
    fn no_enter_changes_what_the_hints_say() {
        let mut app = test_app("/home/u/x");
        let sends = render(&app, 100, 8);
        assert!(sends.contains("Enter sends, Shift+Enter"), "{sends}");
        assert!(sends.contains("Enter send ") && sends.contains("C-o send w/o Enter"), "{sends}");

        for w in [96, 95, 88, 52, 34] {
            let out = render(&app, w, 8);
            let footer = out.lines().last().unwrap();
            assert!(footer.contains("Esc") && !footer.contains('…'), "{w}: {footer}");
        }

        let own = "/nonexistent/h.jsonl".into();
        let cfg = Config {
            after: After::Close,
            confirm: ConfirmMode::Auto,
            enter: false,
            enter_delay: Duration::ZERO,
            agents: vec![],
            paths: Paths { own, ledger_dir: "/nonexistent".into(), shell_files: vec![] },
            record_history: true,
        };
        app = App::new(cfg, TargetInfo::unknown());
        let pastes = render(&app, 100, 8);
        assert!(pastes.contains("Enter pastes, Shift+Enter"), "{pastes}");
        for w in [100, 96, 95, 88, 87, 52, 40, 34] {
            let out = render(&app, w, 8);
            let footer = out.lines().last().unwrap();
            assert!(footer.contains("Enter paste ") && footer.contains("C-o send"), "{w}: {footer}");
            assert!(footer.contains("Esc") && !footer.contains('…'), "{w}: {footer}");
        }
    }

    #[test]
    fn a_multi_line_entry_is_previewed_when_there_is_room() {
        let texts = ["Refactor the parser\n\tso errors carry spans\nand keep the API", "ls"];
        let app = searching(&texts, 0);
        let out = render(&app, 60, 16);
        assert!(out.contains("(+2 lines)"), "{out}");
        assert!(out.contains("preview: 3 lines"), "{out}");
        assert!(out.contains(" so errors carry spans") && out.contains("and keep the API"), "{out}");
        let (list, _) = app.results_view.get();

        for w in [88, 87, 52, 40] {
            let out = render(&app, w, 16);
            let footer = out.lines().last().unwrap();
            assert!(footer.contains("Esc back") && !footer.contains('…'), "{w}: {footer}");
        }

        // The list stays put when the selection moves to a one-line entry.
        let app = searching(&texts, 1);
        render(&app, 60, 16);
        assert_eq!(app.results_view.get().0, list);

        // No room, or nothing more to show
        assert!(!render(&searching(&texts, 0), 60, 9).contains("preview"));
        assert!(!render(&searching(&["ls", "pwd"], 0), 60, 16).contains("preview"));
        // One line that does not fit its row wraps in the preview.
        let long = format!("echo {} the-end", "word ".repeat(12));
        let out = render(&searching(&[&long], 0), 40, 16);
        assert!(out.contains(" preview ") && out.contains("the-end"), "{out}");
    }

    #[test]
    fn the_list_scrolls_only_when_the_selection_leaves_it() {
        let texts: Vec<String> = (0..20).map(|i| format!("cmd {i}")).collect();
        let mut app = searching(&texts.iter().map(String::as_str).collect::<Vec<_>>(), 10);
        // Header, border and query line above; border and footer below.
        render(&app, 60, 10);
        assert_eq!(app.results_view.get(), (Rect::new(1, 3, 58, 5), 6));
        // Clicking the top row keeps it there, so a double click hits it twice.
        if let Mode::Search(s) = &mut app.mode {
            s.selected = 6;
        }
        render(&app, 60, 10);
        assert_eq!(app.results_view.get().1, 6);
        // Too small for a list: nothing to click
        render(&app, 60, 3);
        assert_eq!(app.results_view.get().0, Rect::default());
    }

    #[test]
    fn a_multi_line_error_in_the_footer_keeps_its_words_apart() {
        // `rex` often fails with a message of several lines.
        let mut app = test_app("/home/u/x");
        app.status = Some("Target unreachable: rex api call: no session\nCaused by:\n\tsocket closed".into());
        let out = render(&app, 90, 8);
        let footer = out.lines().last().unwrap();
        assert!(footer.contains("no session Caused by: socket closed"), "{footer}");
    }

    #[test]
    fn a_tab_in_a_history_entry_does_not_glue_its_words_together() {
        let mut app = test_app("/home/u/x");
        app.mode = Mode::Search(Search {
            drafts: None,
            query: String::new(),
            selected: 0,
            results: vec![Entry { ts: None, source: Source::Shell, cwd: None, text: "git\tcommit\t-m x".into() }],
        });
        let out = render(&app, 40, 8);
        assert!(out.contains("git commit -m x"), "{out}");
    }

    #[test]
    fn micro_panes_render_without_panics_and_hide_bars() {
        let mut app = test_app("/home/u/Code/project");
        app.on_paste("hello");
        let out_20x5 = render(&app, 20, 5);
        assert!(!out_20x5.contains("Enter send"), "footer hidden when height < 6:\n{out_20x5}");
        assert!(out_20x5.contains("bash [shell]"), "{out_20x5}");

        let out_16x4 = render(&app, 16, 4);
        assert!(!out_16x4.contains("Enter send"), "{out_16x4}");
        assert!(out_16x4.contains("bash"), "{out_16x4}");

        let out_16x3 = render(&app, 16, 3);
        assert!(!out_16x3.contains("bash [shell]"), "header hidden when height < 4:\n{out_16x3}");

        app.mode = Mode::Search(Search {
            drafts: None,
            query: "hi".into(),
            selected: 0,
            results: vec![Entry { ts: None, source: Source::Shell, cwd: None, text: "echo micro-pane-test".into() }],
        });
        let _ = render(&app, 20, 5);

        app.mode = Mode::Confirm(crate::send::Plan {
            text: "a\nb".into(),
            enter: true,
            confirm: Some("confirm".into()),
            stripped: 0,
        });
        let out_confirm = render(&app, 20, 5);
        assert!(out_confirm.contains("y:send n:back"), "{out_confirm}");
    }

    #[test]
    fn saved_drafts_show_their_age_and_what_enter_does() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        crate::drafts::save(dir.path(), "fix the parser\nand the tests").unwrap();
        let mut app = test_app("/home/u/x");
        let saved = crate::drafts::Saved::load(dir.path());
        let results = saved.list.entries.clone();
        app.mode = Mode::Search(Search { query: String::new(), selected: 0, results, drafts: Some(saved) });
        let out = render(&app, 60, 8);
        assert!(out.contains("saved drafts: 1 of 1"), "{out}");
        assert!(out.contains(" now fix the parser  (+1 lines)"), "{out}");
        assert!(out.contains("Enter restore"), "{out}");
        for w in [87, 52, 34] {
            let out = render(&app, w, 8);
            let footer = out.lines().last().unwrap();
            assert!(footer.contains("Esc back") && !footer.contains('…'), "{w}: {footer}");
        }
    }

    #[test]
    fn age_is_short() {
        let ages = [-5.0, 59.0, 60.0, 3599.0, 3600.0, 86_399.0, 86_400.0].map(age);
        assert_eq!(ages, ["now", "now", "1m", "59m", "1h", "23h", "1d"]);
    }

    #[test]
    fn compose_badge_and_search_empty_and_highlights_render_cleanly() {
        let mut app = test_app("/home/u/x");
        app.on_paste("line1\nline2");
        let out = render(&app, 60, 8);
        assert!(out.contains("2L · 11ch"), "{out}");

        app.editor.select_all();
        let sel_out = render(&app, 60, 8);
        assert!(sel_out.contains("sel 11ch"), "{sel_out}");

        app.mode = Mode::Search(Search { query: "zzz".into(), selected: 0, results: vec![], drafts: None });
        let empty = render(&app, 50, 10);
        assert!(empty.contains("No matching history"), "{empty}");

        let mut scratch =
            HighlightScratch { matcher: Matcher::new(MatcherConfig::DEFAULT), buf: Vec::new(), indices: Vec::new() };
        let pat = Pattern::parse("gt", CaseMatching::Smart, Normalization::Smart);
        let spans = highlighted_spans("git status", Some(&pat), &mut scratch);
        let joined: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(joined, "git status");
        assert!(spans.iter().any(|s| s.style == MATCH_STYLE), "matched characters are highlighted");
    }

    #[test]
    fn resizing_through_zero_inner_area_preserves_visible_draft() {
        let mut app = test_app("/home/u/x");
        app.on_paste("line one\nline two\n\tthree");
        let before = render(&app, 80, 24);
        assert!(before.contains("line one") && before.contains("three"), "{before}");

        for (w, h) in [(1, 1), (2, 2), (200, 1), (1, 60)] {
            let _ = render(&app, w, h);
        }

        let after = render(&app, 80, 24);
        assert!(after.contains("line one"), "first line stayed visible after tiny resize:\n{after}");
        assert!(after.contains("line two"), "second line stayed visible after tiny resize:\n{after}");
        assert!(after.contains("three"), "last line stayed visible after tiny resize:\n{after}");
    }
}
