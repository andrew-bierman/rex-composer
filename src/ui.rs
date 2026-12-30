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
use std::cell::RefCell;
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
    let hints = match (&app.mode, app.enter_sends(), w) {
        (Mode::Compose, true, 88..) => {
            " Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history  C-z undo  Esc cancel"
        }
        (Mode::Compose, true, 52..=87) => " Enter send  C-j nl  C-r hist  C-z undo  Esc cancel",
        (Mode::Compose, true, _) => " Enter send  C-r hist  Esc quit",
        (Mode::Compose, false, 88..) => {
            " Enter paste  S-Enter/A-Enter/C-j newline  C-o send+Enter  C-r history  C-z undo  Esc cancel"
        }
        (Mode::Compose, false, 52..=87) => " Enter paste  C-j nl  C-o send+CR  C-r hist  Esc cancel",
        (Mode::Compose, false, _) => " Enter paste  C-r hist  Esc quit",
        (Mode::Search(_), _, 88..) => " type to filter  Up/Down/PgUp/PgDn select  Enter/Tab load  C-w word  Esc back",
        (Mode::Search(_), _, 52..=87) => " filter  Up/Dn move  Enter/Tab load  Esc back",
        (Mode::Search(_), _, _) => " Up/Dn  Enter load  Esc back",
        (Mode::Confirm(_), _, 52..) => " y send  n cancel",
        (Mode::Confirm(_), _, _) => " y send  n back",
        (Mode::EnterRetry(_), _, 88..) => " Enter retry Enter only  Esc give up",
        (Mode::EnterRetry(_), _, 52..=87) => " Enter retry  Esc give up",
        (Mode::EnterRetry(_), _, _) => " Enter retry  Esc quit",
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

fn draw_editor(f: &mut Frame, area: Rect, app: &App) {
    // Render the real editor, not a clone: it records the scroll offset that
    // mouse positions are converted with.
    app.editor_area.set(editor_block().inner(area));
    f.render_widget(&app.editor, area);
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

fn first_line(e: &Entry) -> String {
    let mut lines = e.text.lines();
    let head = lines.next().unwrap_or("").to_string();
    match lines.count() {
        0 => head,
        n => format!("{head}  (+{n} lines)"),
    }
}

fn draw_search(f: &mut Frame, area: Rect, s: &Search, app: &App) {
    let skipped = match app.ledger_skipped() {
        0 => String::new(),
        n => format!(", {n} unreadable ledger lines skipped"),
    };
    let title = format!(" history: {} of {}{skipped} ", s.results.len(), app.history_len());
    let title = truncate_right(&title, area.width.saturating_sub(2) as usize);
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        app.search_list_area.set(Rect::default());
        return;
    }
    let query_line = Line::from(vec![Span::styled("> ", DIM), Span::raw(s.query.clone())]);
    if inner.height == 1 {
        app.search_list_area.set(Rect::default());
        f.render_widget(Paragraph::new(query_line), inner);
        return;
    }
    let selected_idx = s.selected.min(s.results.len().saturating_sub(1));
    let selected_entry = s.results.get(selected_idx);
    let show_preview = inner.height >= 9 && selected_entry.is_some_and(|e| e.text.contains('\n'));
    let (q, list, preview_area) = if show_preview {
        let [q, list, preview] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(4)]).areas(inner);
        (q, list, Some(preview))
    } else {
        let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        (q, list, None)
    };
    f.render_widget(Paragraph::new(query_line), q);
    app.search_list_area.set(list);
    if list.width == 0 || list.height == 0 {
        return;
    }
    if s.results.is_empty() {
        app.search_scroll_offset.set(0);
        let msg = if s.query.trim().is_empty() { " No history yet" } else { " No matching history" };
        f.render_widget(Paragraph::new(Line::styled(truncate_right(msg, usize::from(list.width)), DIM)), list);
        return;
    }
    let height = usize::from(list.height);
    let prev_offset = app.search_scroll_offset.get();
    let offset = if selected_idx < prev_offset {
        selected_idx
    } else if selected_idx >= prev_offset + height {
        selected_idx + 1 - height
    } else {
        prev_offset
    }
    .min(s.results.len().saturating_sub(height));
    app.search_scroll_offset.set(offset);
    let visible = &s.results[offset..(offset + height).min(s.results.len())];
    let avail = usize::from(list.width).saturating_sub(2);
    let target_cwd = app.target.cwd.as_deref();
    let pat = (!s.query.trim().is_empty()).then(|| Pattern::parse(&s.query, CaseMatching::Smart, Normalization::Smart));

    let items: Vec<ListItem> = HIGHLIGHT_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        visible
            .iter()
            .map(|e| {
                let tag = match e.source {
                    Source::Composer => "c",
                    Source::Ledger => "l",
                    Source::Shell => "s",
                };
                let same_cwd = target_cwd.is_some() && e.cwd.as_deref() == target_cwd;
                let tag_style = if same_cwd {
                    Style::new().fg(Color::Green)
                } else if e.source == Source::Composer {
                    Style::new().fg(Color::Cyan)
                } else {
                    DIM
                };
                let display = truncate_right(&one_line(&first_line(e)), avail);
                let mut spans = Vec::with_capacity(4);
                spans.push(Span::styled(format!("{tag} "), tag_style));
                spans.extend(highlighted_spans(&display, pat.as_ref(), &mut scratch));
                ListItem::new(Line::from(spans))
            })
            .collect()
    });
    let rel_selected = selected_idx.checked_sub(offset).filter(|&i| i < items.len());
    let mut state = ListState::default().with_selected(rel_selected);
    f.render_stateful_widget(
        List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        list,
        &mut state,
    );

    if let (Some(preview_rect), Some(entry)) = (preview_area, selected_entry) {
        let total_lines = entry.text.lines().count();
        let w = usize::from(preview_rect.width);
        let sep_label = format!("── preview ({total_lines}L) ");
        let sep_fill = "─".repeat(w.saturating_sub(sep_label.width()));
        let mut preview_lines = vec![Line::styled(truncate_right(&format!("{sep_label}{sep_fill}"), w), DIM)];
        for line in entry.text.lines().take(3) {
            preview_lines.push(Line::raw(truncate_right(&one_line(line), w)));
        }
        f.render_widget(Paragraph::new(preview_lines), preview_rect);
    }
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
    fn compose_badge_and_no_enter_footer_hints_render_cleanly() {
        let paths =
            Paths { own: "/nonexistent/h.jsonl".into(), ledger_dir: "/nonexistent".into(), shell_files: vec![] };
        let cfg = Config {
            after: After::Close,
            confirm: ConfirmMode::Auto,
            enter: false,
            enter_delay: Duration::ZERO,
            agents: vec![],
            paths,
            record_history: true,
        };
        let mut target = TargetInfo::unknown();
        target.name = "bash".into();
        target.kind = Kind::Shell;
        let mut app = App::new(cfg, target);
        let empty_out = render(&app, 92, 8);
        assert!(empty_out.contains("Enter paste"), "{empty_out}");
        assert!(empty_out.contains("C-o send+Enter"), "{empty_out}");
        assert!(empty_out.contains("paste-only"), "{empty_out}");

        app.on_paste("line1\nline2");
        let filled_out = render(&app, 64, 8);
        assert!(filled_out.contains("2L · 11ch"), "{filled_out}");
    }

    #[test]
    fn search_renders_multiline_preview_empty_state_and_highlights() {
        let mut app = test_app("/home/u/x");
        app.mode = Mode::Search(Search { query: "zzz".into(), selected: 0, results: vec![] });
        let empty = render(&app, 50, 10);
        assert!(empty.contains("No matching history"), "{empty}");

        app.mode = Mode::Search(Search {
            query: "echo".into(),
            selected: 0,
            results: vec![Entry {
                ts: None,
                source: Source::Composer,
                cwd: Some("/home/u/x".into()),
                text: "echo first\necho second\necho third".into(),
            }],
        });
        let out = render(&app, 60, 14);
        assert!(out.contains("preview (3L)"), "{out}");
        assert!(out.contains("echo second"), "{out}");
        assert!(out.contains("echo third"), "{out}");
        assert!(app.search_list_area.get().height >= 3);
    }
}
