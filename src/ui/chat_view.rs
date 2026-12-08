//! Chat view: scrollable transcript (with dimmed reasoning), live streaming
//! buffer and the message input line with a visible cursor.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::App;
use crate::ui::{ACCENT, DIM, ERR, OK, WARN};

pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let chunks =
        Layout::vertical([Constraint::Min(3), Constraint::Length(input_height(&app.chat.input))])
            .split(area);

    render_transcript(frame, chunks[0], app);
    render_input(frame, chunks[1], app);
}

fn input_height(input: &str) -> u16 {
    let lines = input.matches('\n').count() as u16 + 1;
    (lines + 2).clamp(3, 8) // borders + hint line
}

fn render_transcript(frame: &mut Frame, area: Rect, app: &App) {
    let width = area.width.saturating_sub(2) as usize; // inside borders/padding
    let mut lines: Vec<Line> = Vec::new();

    if app.chat.messages.is_empty() && !app.generating {
        lines.push(Line::from(Span::styled(
            " No messages yet. Type below and press Enter to chat.",
            Style::new().fg(DIM),
        )));
        lines.push(Line::from(""));
        if let Some(model) = app.resolve_active_model() {
            lines.push(Line::from(Span::styled(
                format!(" Active model: {model}"),
                Style::new().fg(DIM),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                " No loaded chat model — load one in the Models view (key 1, then l).",
                Style::new().fg(WARN),
            )));
        }
    }

    for msg in &app.chat.messages {
        push_message(&mut lines, msg.role.as_str(), &msg.reasoning, &msg.content, width);
    }

    // Live streaming buffer.
    if app.generating || !app.chat.stream_content.is_empty() || !app.chat.stream_reasoning.is_empty()
    {
        let role = if app.chat.stream_content.is_empty() {
            "assistant (thinking…)"
        } else {
            "assistant"
        };
        push_message(
            &mut lines,
            role,
            &app.chat.stream_reasoning,
            &app.chat.stream_content,
            width,
        );
    }

    let visible = area.height.saturating_sub(2) as usize; // borders
    let total = lines.len();
    let top = total
        .saturating_sub(visible)
        .saturating_sub(app.chat.scroll_up);

    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((top as u16, 0))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(DIM))
                    .title(" chat "),
            ),
        area,
    );
}

fn push_message(lines: &mut Vec<Line>, role: &str, reasoning: &str, content: &str, width: usize) {
    let (label, style) = if role.starts_with("user") {
        ("❯ you", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))
    } else if role.starts_with("assistant (thinking") {
        ("• thinking…", Style::new().fg(WARN).add_modifier(Modifier::ITALIC))
    } else {
        ("• assistant", Style::new().fg(OK).add_modifier(Modifier::BOLD))
    };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(label.to_string(), style)));

    if !reasoning.is_empty() {
        for l in wrap_text(reasoning, width) {
            lines.push(Line::from(Span::styled(
                format!("  ⋮ {l}"),
                Style::new().fg(DIM).add_modifier(Modifier::ITALIC),
            )));
        }
    }
    for l in wrap_text(content, width) {
        lines.push(Line::from(l));
    }
}

/// Greedy word wrap that also hard-breaks over-long words. Unit-tested.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        for word in paragraph.split_inclusive(' ') {
            if line.chars().count() + word.chars().count() > width && !line.is_empty() {
                let finished = std::mem::take(&mut line);
                out.push(finished.trim_end().to_string());
            }
            if word.chars().count() > width {
                // Hard-break the long word across lines.
                let mut rest = word.to_string();
                while rest.chars().count() > width {
                    let cut: String = rest.chars().take(width).collect();
                    let removed = cut.len();
                    out.push(cut);
                    rest = rest[removed..].to_string();
                }
                line = rest;
            } else {
                line.push_str(word);
            }
        }
        if !line.trim_end().is_empty() || out.is_empty() {
            out.push(line.trim_end().to_string());
        } else {
            out.push(String::new());
        }
    }
    out
}

fn render_input(frame: &mut Frame, area: Rect, app: &App) {
    let input = &app.chat.input;
    let cursor = app.chat.cursor.min(input.len());

    // Build the styled line with a block cursor over (or after) one char.
    let before = &input[..cursor];
    let (mid, after) = if cursor < input.len() {
        let c = input[cursor..].chars().next().unwrap();
        let mut buf = [0u8; 4];
        (c.encode_utf8(&mut buf).to_string(), &input[cursor + c.len_utf8()..])
    } else {
        (" ".to_string(), "")
    };

    let mut spans = vec![Span::styled(" ❯ ", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))];
    // Multi-line input: render newlines literally (Paragraph wraps them per line).
    for (i, segment) in before.split('\n').enumerate() {
        if i > 0 {
            spans.push(Span::raw("\n"));
        }
        spans.push(Span::raw(segment.to_string()));
    }
    let cursor_style = Style::new().bg(ACCENT).fg(ratatui::style::Color::Black);
    // Only highlight the cursor when it is on the last visible segment (simple heuristic:
    // always render; multi-line editing cursor is approximate in v1).
    spans.push(Span::styled(mid, cursor_style));
    for (i, segment) in after.split('\n').enumerate() {
        if i > 0 {
            spans.push(Span::raw("\n"));
        }
        spans.push(Span::raw(segment.to_string()));
    }

    let hint = if app.generating {
        " generating… Esc cancels"
    } else {
        " Enter send · Alt+Enter newline · Alt+↑/↓ history · PgUp/PgDn scroll"
    };

    frame.render_widget(
        Paragraph::new(vec![Line::from(spans), Line::from(Span::styled(hint, Style::new().fg(DIM)))])
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(if app.generating { WARN } else { DIM }))
                    .title(" message "),
            ),
        area,
    );
}

#[allow(dead_code)]
fn _style_ref() -> Style {
    Style::new().fg(ERR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_on_word_boundaries() {
        let lines = wrap_text("the quick brown fox", 10);
        assert_eq!(lines, vec!["the quick", "brown fox"]);
    }

    #[test]
    fn hard_breaks_long_words() {
        let lines = wrap_text("abcdefghij", 4);
        assert_eq!(lines, vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn preserves_paragraphs() {
        let lines = wrap_text("a\n\nb", 10);
        assert_eq!(lines, vec!["a", "", "b"]);
    }

    #[test]
    fn empty_input_yields_one_line() {
        assert_eq!(wrap_text("", 10), vec![String::new()]);
    }
}