//! Parameters view: editable generation defaults + numeric edit modal.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::params::{ParamField, FIELDS};
use crate::ui::{centered_rect, humanize_count, ACCENT, DIM, OK, WARN};

pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let chunks = Layout::vertical([Constraint::Min(3), Constraint::Length(3)]).split(area);

    // Context-length info row: shows the loaded model's context; loading a new
    // model (l) lets you choose the context length.
    let ctx_line = match app
        .resolve_active_model()
        .and_then(|id| app.models.iter().find(|m| m.id == id))
    {
        Some(m) => match m.loaded_context_length.or(m.max_context_length) {
            Some(ctx) => format!(
                " context: {} tokens ({}) — change it when loading (Models view, l)",
                humanize_count(ctx),
                m.id
            ),
            None => format!(" context: unknown for {}", m.id),
        },
        None => " no chat model loaded".to_string(),
    };

    // Which profile the current settings belong to.
    let profile_line = match app.resolve_active_model() {
        Some(id) if app.model_profiles.contains_key(&id) => format!(
            " parameters: saved profile for {id} (Ctrl+S updates it)"
        ),
        _ => " parameters: global defaults (saved per active model with Ctrl+S)".to_string(),
    };

    let mut items = Vec::new();
    for (i, field) in FIELDS.iter().enumerate() {
        let selected = i == app.param_selected;
        let value = field.get(&app.settings);
        let default = field.default_value();
        let dirty = (value - default).abs() > f64::EPSILON;

        let base = if selected {
            Style::new().bg(ratatui::style::Color::Rgb(40, 44, 60))
        } else {
            Style::new()
        };
        let marker = if selected { "▶ " } else { "  " };

        items.push(ListItem::new(Line::from(vec![
            Span::styled(marker.to_string(), if selected { Style::new().fg(ACCENT) } else { base }),
            Span::styled(format!("{:<28}", field.label()), base),
            Span::styled(
                format!("{:>10}", field.format(value)),
                if dirty {
                    Style::new().fg(WARN).add_modifier(Modifier::BOLD).patch(base)
                } else {
                    base
                },
            ),
            Span::styled(format!("   default {}", field.format(default)), Style::new().fg(DIM).patch(base)),
            Span::styled(
                format!(
                    "   range {}…{}",
                    field.format(field.range().0),
                    field.format(field.range().1)
                ),
                Style::new().fg(DIM).patch(base),
            ),
        ])));
    }

    frame.render_widget(
        List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::new().fg(DIM))
                .title(" generation parameters (sent with every request) "),
        ),
        chunks[0],
    );

    let help = FIELDS
        .get(app.param_selected)
        .map(|f| format!(" {}: step {} · ←/→ adjust (Shift ×10) · Enter exact value · d reset", f.help(), f.format(f.step())))
        .unwrap_or_default();
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(help, Style::new().fg(DIM))),
            Line::from(Span::styled(profile_line, Style::new().fg(DIM))),
            Line::from(Span::styled(ctx_line, Style::new().fg(DIM))),
        ]),
        chunks[1],
    );
}

pub fn render_edit_modal(frame: &mut Frame, area: Rect, field: ParamField, input: &str) {
    let popup = centered_rect(50, 5, area);
    frame.render_widget(Clear, popup);
    let text = vec![
        Line::from(vec![
            Span::styled(format!(" {} ", field.label()), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(input.to_string(), Style::new()),
            Span::styled("█", Style::new().bg(ACCENT)),
        ]),
        Line::from(Span::styled(
            format!(
                " range {}…{} · Enter apply · Esc cancel",
                field.format(field.range().0),
                field.format(field.range().1)
            ),
            Style::new().fg(DIM),
        )),
    ];
    frame.render_widget(
        Paragraph::new(text).block(
            Block::default()
                .title(format!(" set {} ", field.label()))
                .borders(Borders::ALL)
                .border_style(Style::new().fg(OK)),
        ),
        popup,
    );
}

/// Exposed for tests.
#[allow(dead_code)]
pub fn field_count() -> usize {
    FIELDS.len()
}