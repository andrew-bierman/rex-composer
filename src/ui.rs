//! Rendering. Reads App, never mutates it.

use crate::app::{App, Mode, Search};
use crate::history::{Entry, Source};
use crate::target::Kind;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

const DIM: Style = Style::new().fg(Color::DarkGray);

pub fn draw(f: &mut Frame, app: &App) {
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)]).areas(f.area());
    f.render_widget(Paragraph::new(header_line(app)), header);
    match &app.mode {
        Mode::Search(s) => draw_search(f, body, s, app),
        _ => draw_editor(f, body, app),
    }
    f.render_widget(Paragraph::new(footer_line(app)), footer);
    if let Mode::Confirm(plan) = &app.mode {
        draw_confirm(f, f.area(), plan.text.lines().count(), plan.confirm.as_deref().unwrap_or(""), plan.enter);
    }
}

fn header_line(app: &App) -> Line<'static> {
    let t = &app.target;
    let (label, color) = match &t.kind {
        Kind::Shell => ("shell".to_string(), Color::Green),
        Kind::Agent(a) => (format!("agent:{a}"), Color::Magenta),
        Kind::Other => ("running".to_string(), Color::Yellow),
        Kind::Unknown => ("unknown".to_string(), Color::Red),
    };
    Line::from(vec![
        Span::styled(" -> ", DIM),
        Span::styled(t.name.clone(), Style::new().add_modifier(Modifier::BOLD)),
        Span::styled(format!(" [{label}]"), Style::new().fg(color)),
        Span::styled(format!("  {}", t.display_cwd()), DIM),
    ])
}

fn footer_line(app: &App) -> Line<'static> {
    if let Some(s) = &app.status {
        return Line::styled(format!(" {s}"), Style::new().fg(Color::Yellow));
    }
    let hints = match app.mode {
        Mode::Compose => {
            " Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history  C-z undo  Esc cancel"
        }
        Mode::Search(_) => " type to filter  Up/Down select  Enter load into editor  Esc back",
        Mode::Confirm(_) => " y send  n cancel",
        Mode::EnterRetry(_) => " Enter retry Enter only  Esc give up",
    };
    Line::styled(hints, DIM)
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
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    f.render_widget(Paragraph::new(Line::from(vec![Span::styled("> ", DIM), Span::raw(s.query.clone())])), q);
    let items: Vec<ListItem> = s
        .results
        .iter()
        .map(|e| {
            let tag = match e.source {
                Source::Composer => "c",
                Source::Ledger => "l",
                Source::Shell => "s",
            };
            ListItem::new(Line::from(vec![Span::styled(format!("{tag} "), DIM), Span::raw(first_line(e))]))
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
    let w = area.width.saturating_sub(4).clamp(10, 70);
    let h = 7.min(area.height);
    let r = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w.min(area.width),
        h,
    );
    let text = vec![
        Line::from(format!("Send {lines} lines{}?", if enter { " and press Enter" } else { "" })),
        Line::from(""),
        Line::styled(reason.to_string(), Style::new().fg(Color::Yellow)),
        Line::from(""),
        Line::from("y: send    n / Esc: back"),
    ];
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
}
