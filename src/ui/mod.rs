//! Rendering: layout chrome (header tabs, status bar, toasts, help overlay)
//! plus the three views. All functions are pure over `&App`.

pub mod chat_view;
pub mod models_view;
pub mod params_view;

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::{Frame};

use crate::app::{App, Modal, View};

pub const ACCENT: ratatui::style::Color = ratatui::style::Color::Cyan;
pub const OK: ratatui::style::Color = ratatui::style::Color::Green;
pub const WARN: ratatui::style::Color = ratatui::style::Color::Yellow;
pub const ERR: ratatui::style::Color = ratatui::style::Color::Red;
pub const DIM: ratatui::style::Color = ratatui::style::Color::DarkGray;

/// Draw one full frame.
pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let chunks = Layout::vertical([Constraint::Length(3), Constraint::Min(3), Constraint::Length(1)])
        .split(area);

    render_header(frame, chunks[0], app);
    match app.view {
        View::Models => models_view::render(frame, chunks[1], app),
        View::Chat => chat_view::render(frame, chunks[1], app),
        View::Params => params_view::render(frame, chunks[1], app),
    }
    render_status_bar(frame, chunks[2], app);

    if let Some((msg, _)) = &app.notice {
        render_toast(frame, area, msg);
    }
    match &app.modal {
        Modal::Help => render_help(frame, area),
        Modal::LoadModel { input, ctx_input, edit_ctx } => {
            models_view::render_load_modal(frame, area, input, ctx_input, *edit_ctx)
        }
        Modal::UnloadConfirm { target } => models_view::render_unload_confirm(frame, area, target),
        Modal::ParamEdit { field, input } => params_view::render_edit_modal(frame, area, *field, input),
        Modal::None => {}
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = vec![Span::styled(
        " lmstudio-ratatui ",
        Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
    )];
    for (i, view) in [View::Models, View::Chat, View::Params].into_iter().enumerate() {
        let active = app.view == view;
        let style = if active {
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::new().fg(DIM)
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(format!("[{}]{}", i + 1, view.title()), style));
    }

    let (dot, dot_style, detail) = if app.demo_mode {
        ('◐', WARN, " demo mode".to_string())
    } else if let Some(err) = &app.conn_error {
        ('✗', ERR, format!(" {}", ellipsize(err, 48)))
    } else if !app.models.is_empty() {
        ('●', OK, String::new())
    } else {
        ('◌', DIM, " connecting…".to_string())
    };

    let right: Vec<Span> = vec![
        Span::styled(format!(" {dot}"), dot_style),
        Span::styled(app.base_url.clone(), Style::new().fg(DIM)),
        Span::styled(detail, Style::new().fg(if app.conn_error.is_some() { ERR } else { WARN })),
    ];

    let width = area.width as usize;
    let left_w: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let right_w: usize = right.iter().map(|s| s.content.chars().count()).sum();
    let pad = width.saturating_sub(left_w + right_w);
    spans.extend(std::iter::repeat_n(Span::raw(" "), pad));
    spans.extend(right);

    frame.render_widget(
        Paragraph::new(Line::from(spans)).block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::new().fg(DIM)),
        ),
        area,
    );
}

fn render_status_bar(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = Vec::new();

    let model_label = match app.resolve_active_model() {
        Some(m) => m,
        None => "—".into(),
    };
    spans.push(Span::styled(" model ", Style::new().fg(DIM)));
    spans.push(Span::styled(
        ellipsize(&model_label, 28),
        Style::new().add_modifier(Modifier::BOLD),
    ));

    if app.generating {
        spans.push(Span::styled(" · generating ", Style::new().fg(WARN)));
        spans.push(Span::styled("(Esc/Ctrl+C cancels)", Style::new().fg(DIM)));
    } else if let Some(u) = app.last_usage {
        spans.push(Span::styled(
            format!(" · last: {} tok ({} prompt / {} completion", u.total(), u.prompt_tokens, u.completion_tokens),
            Style::new().fg(DIM),
        ));
        if u.reasoning_tokens > 0 {
            spans.push(Span::styled(
                format!(", {} reasoning", u.reasoning_tokens),
                Style::new().fg(DIM),
            ));
        }
        spans.push(Span::styled(")", Style::new().fg(DIM)));
        if let Some(rate) = app.last_rate {
            spans.push(Span::styled(
                format!(" · {rate:.1} tok/s"),
                Style::new().fg(OK),
            ));
        }
    }

    if app.settings_dirty() {
        spans.push(Span::styled(" · params changed (Ctrl+S saves)", Style::new().fg(WARN)));
    }

    let hint = Span::styled(" ? help ", Style::new().fg(DIM));
    let width = area.width as usize;
    let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let pad = width.saturating_sub(used + hint.content.chars().count());    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(hint);

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(ratatui::style::Color::Rgb(30, 30, 40))),
        area,
    );
}

fn render_toast(frame: &mut Frame, area: Rect, msg: &str) {
    let width = (msg.chars().count() as u16 + 4).min(area.width.saturating_sub(4));
    let popup = centered_rect(width, 3, area);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(format!(" {msg} "))
            .style(Style::new().fg(WARN))
            .block(Block::default().borders(Borders::ALL).border_style(Style::new().fg(WARN))),
        popup,
    );
}

fn render_help(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(72.min(area.width.saturating_sub(4)), 80.min(area.height), area);
    frame.render_widget(Clear, popup);

    let key = |k: &str| Span::styled(format!(" {k:<14}"), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD));
    let desc = |d: &str| Span::styled(d.to_string(), Style::new());
    let heading = |t: &str| Line::styled(format!(" {t} "), Style::new().fg(OK).add_modifier(Modifier::BOLD));

    let mut lines = vec![heading("Global")];
    lines.push(Line::from(vec![key("1 / 2 / 3"), desc("switch view (Tab cycles)")]));
    lines.push(Line::from(vec![key("?"), desc("toggle this help")]));
    lines.push(Line::from(vec![key("Esc"), desc("close overlay · cancel generation · clear input")]));
    lines.push(Line::from(vec![key("Ctrl+S"), desc("save defaults + active model's profile")]));
    lines.push(Line::from(vec![key("Ctrl+C"), desc("cancel generation, else quit")]));
    lines.push(Line::from(""));
    lines.push(heading("Models"));
    lines.push(Line::from(vec![key("↑/↓"), desc("select model")]));
    lines.push(Line::from(vec![key("Enter"), desc("use for chat (applies its saved profile)")]));
    lines.push(Line::from(vec![key("l"), desc("load a model (+ optional context length)")]));
    lines.push(Line::from(vec![key("u"), desc("unload selected model")]));
    lines.push(Line::from(vec![key("r"), desc("refresh model list")]));
    lines.push(Line::from(""));
    lines.push(heading("Chat"));
    lines.push(Line::from(vec![key("type + Enter"), desc("send message")]));
    lines.push(Line::from(vec![key("Alt+Enter"), desc("newline in the input")]));
    lines.push(Line::from(vec![key("← → Home End"), desc("move cursor · Backspace/Del edit")]));
    lines.push(Line::from(vec![key("Alt+↑ / Alt+↓"), desc("previous/next history entry")]));
    lines.push(Line::from(vec![key("PgUp / PgDn"), desc("scroll transcript")]));
    lines.push(Line::from(""));
    lines.push(heading("Parameters"));
    lines.push(Line::from(vec![key("↑/↓"), desc("select parameter")]));
    lines.push(Line::from(vec![key("←/→ (h/l)"), desc("adjust by step (Shift = ×10)")]));
    lines.push(Line::from(vec![key("Enter"), desc("type an exact value")]));
    lines.push(Line::from(vec![key("d"), desc("reset parameter to default")]));

    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(" help — press ? or Esc to close ")
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(ACCENT))
                    .title_alignment(Alignment::Center),
            )
            .style(Style::new()),
        popup,
    );
}

/// Centered rectangle helper (percent-based).
pub fn centered_rect(percent_x: u16, max_height: u16, area: Rect) -> Rect {
    let wide = (area.width * percent_x / 100).max(10);
    let height = max_height.min(area.height);
    let x = area.x + (area.width.saturating_sub(wide)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, wide, height)
}

/// Truncate to `max` chars with an ellipsis.
pub fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

/// Humanize token counts: 1048576 -> "1.0M", 262144 -> "256K".
pub fn humanize_count(n: u64) -> String {
    const K: u64 = 1000;
    const M: u64 = 1_000_000;
    if n >= M {
        format!("{:.1}M", n as f64 / M as f64)
    } else if n >= K {
        format!("{}K", (n + K / 2) / K)
    } else {
        format!("{n}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_with_ellipsis() {
        assert_eq!(ellipsize("abc", 5), "abc");
        assert_eq!(ellipsize("abcdef", 4), "abc…");
        assert_eq!(ellipsize("héllo", 4), "hél…");
    }

    #[test]
    fn humanizes_counts() {
        assert_eq!(humanize_count(512), "512");
        assert_eq!(humanize_count(2048), "2K");
        assert_eq!(humanize_count(262_144), "262K");
        assert_eq!(humanize_count(1_048_576), "1.0M");
    }
}