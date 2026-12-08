//! Models view: model list with state/quant/context columns plus load & unload modals.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph};
use ratatui::Frame;

use crate::app::{App, Modal};
use crate::ui::{centered_rect, ellipsize, humanize_count, ACCENT, DIM, ERR, OK, WARN};

pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let chunks = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).split(area);

    if app.models.is_empty() {
        let msg = if app.conn_error.is_some() {
            "cannot reach the server — see status bar"
        } else {
            "loading models…"
        };
        frame.render_widget(
            Paragraph::new(format!("  {msg}")).style(Style::new().fg(DIM)),
            chunks[0],
        );
    } else {
        let header = Line::from(vec![
            span("STATE     ", DIM),
            span(pad("MODEL", 42), Style::new().add_modifier(Modifier::BOLD)),
            span(pad("TYPE", 10), DIM),
            span(pad("QUANT", 10), DIM),
            span(pad("ARCH", 14), DIM),
            span(pad("MAX CTX", 9), DIM),
            span(pad("LOADED CTX", 11), DIM),
            span("CAPABILITIES", DIM),
        ]);
        let mut items = vec![ListItem::new(header)];
        for (i, m) in app.models.iter().enumerate() {
            items.push(model_line(m, i == app.selected_model, app));
        }
        frame.render_widget(
            List::new(items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(DIM))
                    .title(format!(" models ({}) ", app.models.len())),
            ),
            chunks[0],
        );
    }

    let hints = " ↑/↓ select · Enter use for chat · l load · u unload · r refresh";
    frame.render_widget(Paragraph::new(hints).style(Style::new().fg(DIM)), chunks[1]);
}

fn span(text: impl Into<String>, style: impl Into<ratatui::style::Style>) -> Span<'static> {
    Span::styled(text.into(), style.into())
}

fn pad(s: &str, w: usize) -> String {
    if s.chars().count() >= w {
        ellipsize(s, w)
    } else {
        format!("{s:<w$}")
    }
}

fn model_line(m: &crate::api::ModelInfo, selected: bool, app: &App) -> ListItem<'static> {
    let (dot, dot_style) = if m.is_loaded() {
        ('●', OK)
    } else if m.state == "not-loaded" {
        ('○', DIM)
    } else {
        ('?', WARN)
    };
    let active = app.resolve_active_model().as_deref() == Some(m.id.as_str());

    let mut style = Style::new();
    if selected {
        style = style.bg(ratatui::style::Color::Rgb(40, 44, 60));
    }

    let caps: String = m.capabilities.join(", ");
    let line = Line::from(vec![
        span(format!("{} ", dot), Style::new().fg(dot_style)),
        span(pad(&m.id, 42), if active {
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            style
        }),
        span(pad(&m.model_type, 10), style),
        span(pad(&m.quantization, 10), style),
        span(pad(&m.arch, 14), style),
        span(
            pad(
                &m.max_context_length.map(humanize_count).unwrap_or_else(|| "—".into()),
                9,
            ),
            style,
        ),
        span(
            pad(
                &m.loaded_context_length
                    .map(humanize_count)
                    .unwrap_or_else(|| "—".into()),
                11,
            ),
            style,
        ),
        span(caps, Style::new().fg(DIM).patch(style)),
    ]);
    ListItem::new(line)
}

pub fn render_load_modal(frame: &mut Frame, area: Rect, input: &str, ctx_input: &str, edit_ctx: bool) {
    let popup = centered_rect(62, 7, area);
    frame.render_widget(Clear, popup);

    let id_style = if edit_ctx { Style::new().fg(DIM) } else { Style::new() };
    let ctx_style = if edit_ctx { Style::new() } else { Style::new().fg(DIM) };
    let cursor = || Span::styled("█", Style::new().bg(ACCENT));

    let text = vec![
        Line::from(vec![
            Span::styled(" model id/path ", Style::new().fg(ACCENT)),
            Span::styled(input.to_string(), id_style),
            if edit_ctx { Span::raw("") } else { cursor() },
        ]),
        Line::from(vec![
            Span::styled(" context length ", Style::new().fg(ACCENT)),
            Span::styled(
                if ctx_input.is_empty() { "(default)".to_string() } else { ctx_input.to_string() },
                ctx_style,
            ),
            if edit_ctx { cursor() } else { Span::raw("") },
        ]),
        Line::from(Span::styled(
            " Tab switch field · Enter load · Esc cancel",
            Style::new().fg(DIM),
        )),
    ];
    frame.render_widget(
        Paragraph::new(text).block(
            Block::default()
                .title(" load model ")
                .borders(Borders::ALL)
                .border_style(Style::new().fg(ACCENT)),
        ),
        popup,
    );
}

pub fn render_unload_confirm(frame: &mut Frame, area: Rect, target: &str) {
    let popup = centered_rect(50, 5, area);
    frame.render_widget(Clear, popup);
    let text = vec![
        Line::from(format!(" unload {target}? ")),
        Line::from(Span::styled(" y/Enter confirm · n/Esc cancel ", Style::new().fg(DIM))),
    ];
    frame.render_widget(
        Paragraph::new(text).block(
            Block::default()
                .title(" confirm ")
                .borders(Borders::ALL)
                .border_style(Style::new().fg(ERR)),
        ),
        popup,
    );
}

/// Used by tests / potential future views.
#[allow(dead_code)]
fn _unused(modal: &Modal) -> bool {
    matches!(modal, Modal::None)
}