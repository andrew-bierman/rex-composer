//! Rendering. Reads App, never mutates it.

use crate::app::{App, Mode, Search};
use crate::history::{Entry, Source};
use crate::target::Kind;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const DIM: Style = Style::new().fg(Color::DarkGray);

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
        (Mode::Compose, 88..) => {
            " Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history  C-z undo  Esc cancel"
        }
        (Mode::Compose, 52..=87) => " Enter send  C-j nl  C-r hist  C-z undo  Esc cancel",
        (Mode::Compose, _) => " Enter send  C-r hist  Esc quit",
        (Mode::Search(_), 88..) => " type to filter  Up/Down select  Enter load into editor  Esc back",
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

fn draw_editor(f: &mut Frame, area: Rect, app: &App) {
    // Render the real editor, not a clone: it records the scroll offset that
    // mouse positions are converted with.
    app.editor_area.set(editor_block().inner(area));
    f.render_widget(&app.editor, area);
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
        return;
    }
    let query_line = Line::from(vec![Span::styled("> ", DIM), Span::raw(s.query.clone())]);
    if inner.height == 1 {
        f.render_widget(Paragraph::new(query_line), inner);
        return;
    }
    let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    f.render_widget(Paragraph::new(query_line), q);
    let avail = inner.width.saturating_sub(2) as usize;
    let items: Vec<ListItem> = s
        .results
        .iter()
        .map(|e| {
            let tag = match e.source {
                Source::Composer => "c",
                Source::Ledger => "l",
                Source::Shell => "s",
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{tag} "), DIM),
                Span::raw(truncate_right(&one_line(&first_line(e)), avail)),
            ]))
        })
        .collect();
    let mut state = ListState::default().with_selected((!items.is_empty()).then_some(s.selected));
    f.render_stateful_widget(
        List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        list,
        &mut state,
    );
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
}
