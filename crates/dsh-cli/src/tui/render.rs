//! Ratatui drawing for the interactive CLI.
//!
//! The layout mirrors the reference agent terminal: a one-line banner, a
//! bordered transcript, a command-completion panel, the editor, two status bars,
//! and a footer. Colours come from [`super::theme`]; the transcript is wrapped
//! here so every frame respects the current terminal width.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border::Set;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::state::{App, Role, command_prefix, complete_commands};
use super::theme::Theme;

/// Maximum editor lines shown at once.
const MAX_INPUT_LINES: usize = 4;
/// Maximum completion rows shown at once.
const MAX_COMPLETION_ROWS: usize = 6;

/// ASCII borders keep the frame one cell wide in CJK terminals where the
/// box-drawing characters are ambiguous-width and can wrap the whole line.
const ASCII_BORDER: Set = Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

/// Draw one frame.
pub fn draw(frame: &mut Frame<'_>, app: &mut App) {
    let theme = *Theme::at(app.theme);
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(theme.bg)), area);

    let completion = completion_items(app);
    let completion_height = completion
        .as_ref()
        .map_or(0, |items| items.len().min(MAX_COMPLETION_ROWS) as u16 + 2);
    let input_height = app
        .input
        .line_count()
        .clamp(1, MAX_INPUT_LINES)
        .try_into()
        .unwrap_or(1);

    let [
        header,
        chat,
        completion_area,
        input,
        status,
        status_alt,
        footer,
    ] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(completion_height),
        Constraint::Length(input_height),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(frame, header, app, &theme);
    draw_chat(frame, chat, app, &theme);
    if let Some(items) = &completion {
        draw_completion(frame, completion_area, items, &theme);
    }
    draw_input(frame, input, app, &theme);
    draw_status(frame, status, status_alt, app, &theme);
    draw_footer(frame, footer, app, &theme);
}

fn draw_header(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme) {
    let mut spans = vec![
        Span::styled(
            " ⚡ DeepSeek Harness ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("| ", Style::default().fg(theme.border)),
        Span::styled(
            format!("模型: {} ", app.model),
            Style::default().fg(theme.muted),
        ),
    ];
    if let Some(title) = &app.title {
        spans.push(Span::styled("| ", Style::default().fg(theme.border)));
        spans.push(Span::styled(
            format!(
                "{} ",
                truncate_width(title, area.width.saturating_sub(40) as usize)
            ),
            Style::default().fg(theme.fg),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(theme.panel)),
        area,
    );
}

fn draw_chat(frame: &mut Frame<'_>, area: Rect, app: &mut App, theme: &Theme) {
    let block = Block::bordered()
        .border_set(ASCII_BORDER)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().fg(theme.fg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let mut lines = transcript_lines(app, inner.width as usize, theme);
    // While a response streams, show the uncommitted tail. A finished turn
    // never renders stale streaming state over the committed transcript.
    if app.running {
        append_streaming(&mut lines, app, inner.width as usize, theme);
    }
    let height = inner.height as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(height);
    app.scroll_back = app.scroll_back.min(max_scroll);
    let end = total.saturating_sub(app.scroll_back);
    let start = end.saturating_sub(height);
    let visible = lines.drain(start..end).collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Text::from(visible)), inner);
}

fn draw_completion(frame: &mut Frame<'_>, area: Rect, items: &[String], theme: &Theme) {
    let block = Block::bordered()
        .border_set(ASCII_BORDER)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            " 命令 ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(theme.panel).fg(theme.fg));
    let lines = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let marker = if index == 0 { "▸ " } else { "  " };
            Line::from(vec![
                Span::styled(marker, Style::default().fg(theme.primary)),
                Span::styled(item.clone(), Style::default().fg(theme.fg)),
            ])
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Text::from(lines)).block(block), area);
}

fn draw_input(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme) {
    let prompt = Span::styled(
        "❯ ",
        Style::default()
            .fg(theme.primary)
            .add_modifier(Modifier::BOLD),
    );
    let lines = input_lines(app, theme, prompt);
    frame.render_widget(Paragraph::new(Text::from(lines)), area);
}

fn draw_status(frame: &mut Frame<'_>, status: Rect, status_alt: Rect, app: &App, theme: &Theme) {
    let left = Line::from(vec![
        Span::styled(
            format!(" {} ", app.badge.label()),
            Style::default()
                .bg(theme.badge_bg)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  ⇧Tab 主题  Ctrl+Y 模式  Ctrl+L 清屏  PgUp/PgDn 滚动 ",
            Style::default().fg(theme.muted),
        ),
    ]);
    let (state, color) = if app.running {
        ("* Running ", theme.ok)
    } else {
        ("* Idle ", theme.muted)
    };
    frame.render_widget(
        Paragraph::new(left).style(Style::default().bg(theme.status_bg)),
        status,
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            state,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )))
        .alignment(Alignment::Right)
        .style(Style::default().bg(theme.status_bg)),
        status,
    );

    let branch = app.branch.as_deref().unwrap_or("main");
    let left = Line::from(vec![Span::styled(
        format!("  {} @ {} ", app.workspace, branch),
        Style::default().fg(theme.status_fg),
    )]);
    let right = Line::from(Span::styled(
        format!(
            "ctx {} · out {} · {} ",
            app.usage.input, app.usage.output, app.provider
        ),
        Style::default().fg(theme.muted),
    ));
    frame.render_widget(
        Paragraph::new(left).style(Style::default().bg(theme.status_bg)),
        status_alt,
    );
    frame.render_widget(
        Paragraph::new(right)
            .alignment(Alignment::Right)
            .style(Style::default().bg(theme.status_bg)),
        status_alt,
    );
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme) {
    let notice = if app.notice.is_empty() {
        "Enter 发送 · Alt+Enter 换行 · Tab 补全 · ↑/↓ 历史 · Ctrl+C 退出（/stop 中断）".to_owned()
    } else {
        app.notice.clone()
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("  {notice}"),
            Style::default().fg(theme.muted),
        )))
        .style(Style::default().bg(theme.panel)),
        area,
    );
}

fn draw_completion_items(app: &App) -> Option<Vec<String>> {
    let prefix = command_prefix(&app.input.buffer)?;
    let items = complete_commands(prefix);
    if items.is_empty() {
        return None;
    }
    Some(
        items
            .into_iter()
            .map(|command| {
                let args = if command.args.is_empty() {
                    String::new()
                } else {
                    format!(" {}", command.args)
                };
                format!("/{:<9}{:<18} {}", command.name, args, command.description)
            })
            .collect(),
    )
}

fn completion_items(app: &App) -> Option<Vec<String>> {
    draw_completion_items(app)
}

/// Every committed conversation entry as wrapped, styled lines.
fn transcript_lines(app: &App, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for entry in &app.lines {
        match entry.role {
            Role::User => {
                lines.push(right_line(
                    Line::from(Span::styled(
                        "你",
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                    )),
                    width,
                ));
                for wrapped in wrap_text(&entry.text, width) {
                    lines.push(right_line(
                        Line::from(Span::styled(
                            wrapped,
                            Style::default().fg(theme.user).add_modifier(Modifier::BOLD),
                        )),
                        width,
                    ));
                }
            }
            Role::Assistant => {
                if !entry.reasoning.trim().is_empty() {
                    lines.push(Line::from(Span::styled(
                        "· 思考",
                        Style::default()
                            .fg(theme.muted)
                            .add_modifier(Modifier::ITALIC),
                    )));
                    for wrapped in wrap_text(entry.reasoning.trim(), width.saturating_sub(2)) {
                        lines.push(Line::from(Span::styled(
                            format!("  {wrapped}"),
                            Style::default()
                                .fg(theme.muted)
                                .add_modifier(Modifier::ITALIC),
                        )));
                    }
                }
                if !entry.text.trim().is_empty() {
                    lines.push(Line::from(Span::styled(
                        "◆ 助手",
                        Style::default()
                            .fg(theme.primary)
                            .add_modifier(Modifier::BOLD),
                    )));
                    for wrapped in wrap_text(entry.text.trim(), width) {
                        lines.push(Line::from(Span::styled(
                            wrapped,
                            Style::default().fg(theme.ai),
                        )));
                    }
                }
            }
            Role::Tool => {
                let label = entry.label.as_deref().unwrap_or("tool");
                let color = if entry.error {
                    theme.warn
                } else {
                    theme.accent
                };
                lines.push(Line::from(Span::styled(
                    format!("⚙ {label}"),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )));
                let body_color = if entry.error { theme.warn } else { theme.muted };
                for wrapped in wrap_text(&entry.text, width.saturating_sub(2)) {
                    lines.push(Line::from(Span::styled(
                        format!("  {wrapped}"),
                        Style::default().fg(body_color),
                    )));
                }
            }
            Role::System => {
                let color = if entry.error { theme.warn } else { theme.muted };
                for wrapped in wrap_text(&entry.text, width.saturating_sub(2)) {
                    lines.push(Line::from(Span::styled(
                        format!("· {wrapped}"),
                        Style::default().fg(color).add_modifier(Modifier::ITALIC),
                    )));
                }
            }
        }
        lines.push(Line::from(""));
    }
    lines
}

/// The live, uncommitted assistant tail.
fn append_streaming(lines: &mut Vec<Line<'static>>, app: &App, width: usize, theme: &Theme) {
    let width = width.max(1);
    if !app.streaming_reasoning.is_empty() {
        lines.push(Line::from(Span::styled(
            "· 思考中…",
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::ITALIC),
        )));
        for wrapped in wrap_text(
            app.streaming_reasoning.trim_start(),
            width.saturating_sub(2),
        ) {
            lines.push(Line::from(Span::styled(
                format!("  {wrapped}"),
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::ITALIC),
            )));
        }
    }
    if app.streaming_text.is_empty() {
        if app.running {
            lines.push(Line::from(Span::styled(
                "◆ 思考中…",
                Style::default().fg(theme.primary),
            )));
        }
        return;
    }
    let mut text = app.streaming_text.clone();
    if app.running {
        text.push('▌');
    }
    for wrapped in wrap_text(&text, width) {
        lines.push(Line::from(Span::styled(
            wrapped,
            Style::default().fg(theme.ai),
        )));
    }
}

fn right_line(line: Line<'static>, width: usize) -> Line<'static> {
    let used: usize = line
        .spans
        .iter()
        .map(|span| UnicodeWidthStr::width_cjk(span.content.as_ref()))
        .sum();
    if used >= width {
        return line;
    }
    let padding = " ".repeat(width - used);
    let mut spans = vec![Span::raw(padding)];
    spans.extend(line.spans);
    Line::from(spans)
}

/// The editor lines with a visible block cursor.
fn input_lines(app: &App, theme: &Theme, prompt: Span<'static>) -> Vec<Line<'static>> {
    let entries = app.input.lines();
    let total = entries.len();
    let (cursor_line, cursor_col) = cursor_position(&app.input.buffer, app.input.cursor);
    let start = cursor_line.saturating_sub(MAX_INPUT_LINES - 1);
    let end = (start + MAX_INPUT_LINES).min(total);
    let mut lines = Vec::new();
    for (offset, text) in entries[start..end].iter().enumerate() {
        let line_index = start + offset;
        let prefix = if offset == 0 {
            vec![prompt.clone()]
        } else {
            vec![Span::raw("  ")]
        };
        let mut spans = prefix;
        if line_index == cursor_line {
            let chars: Vec<char> = text.chars().collect();
            let before: String = chars[..cursor_col.min(chars.len())].iter().collect();
            spans.push(Span::styled(before, Style::default().fg(theme.fg)));
            let cursor_char = chars.get(cursor_col).copied();
            let cursor_text = cursor_char.map_or_else(|| " ".to_owned(), |c| c.to_string());
            spans.push(Span::styled(
                cursor_text,
                Style::default()
                    .bg(theme.primary)
                    .fg(theme.badge_fg)
                    .add_modifier(Modifier::BOLD),
            ));
            let after: String = chars.iter().skip(cursor_col.saturating_add(1)).collect();
            if !after.is_empty() {
                spans.push(Span::styled(after, Style::default().fg(theme.fg)));
            }
        } else {
            spans.push(Span::styled(
                (*text).to_owned(),
                Style::default().fg(theme.fg),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// Line/column of a character cursor in a multi-line buffer.
fn cursor_position(buffer: &str, cursor: usize) -> (usize, usize) {
    let mut line = 0;
    let mut column = 0;
    for (index, character) in buffer.chars().enumerate() {
        if index >= cursor {
            break;
        }
        if character == '\n' {
            line += 1;
            column = 0;
        } else {
            column += 1;
        }
    }
    (line, column)
}

/// Wrap text to `width` display columns, honouring explicit newlines.
///
/// Control sequences are stripped before measuring: raw ANSI escapes and
/// carriage returns from tool output otherwise move the terminal cursor while
/// ratatui is painting cells, corrupting the whole frame.
#[must_use]
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let raw = sanitize_line(raw);
        if raw.is_empty() {
            out.push(String::new());
            continue;
        }
        let raw = raw.as_str();
        let before = out.len();
        let mut current = String::new();
        let mut current_width = 0usize;
        for word in raw.split_inclusive(' ') {
            let word_width = UnicodeWidthStr::width_cjk(word);
            if current_width > 0 && current_width + word_width > width {
                let trimmed = current.trim_end();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                current.clear();
                current_width = 0;
            }
            if word_width > width && current.is_empty() {
                for character in word.chars() {
                    let char_width = UnicodeWidthChar::width_cjk(character).unwrap_or(0);
                    if current_width + char_width > width && !current.is_empty() {
                        let trimmed = current.trim_end();
                        if !trimmed.is_empty() {
                            out.push(trimmed.to_owned());
                        }
                        current.clear();
                        current_width = 0;
                    }
                    current.push(character);
                    current_width += char_width;
                }
            } else {
                current.push_str(word);
                current_width += word_width;
            }
        }
        let trimmed = current.trim_end();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
        if out.len() == before {
            out.push(String::new());
        }
    }
    out
}

fn sanitize_line(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' {
                            break;
                        }
                        if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                Some(_) | None => {}
            },
            '\r' => output.push(' '),
            '\t' => output.push_str("    "),
            character if character.is_control() => {}
            character => output.push(character),
        }
    }
    output
}

/// Truncate to a display width, appending an ellipsis.
fn truncate_width(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width_cjk(text) <= width {
        return text.to_owned();
    }
    let mut result = String::new();
    let mut used = 0;
    for character in text.chars() {
        let char_width = UnicodeWidthChar::width_cjk(character).unwrap_or(0);
        if used + char_width + 1 > width {
            break;
        }
        result.push(character);
        used += char_width;
    }
    result.push('…');
    result
}

/// The help block used by `/help`.
#[must_use]
pub fn help_block() -> String {
    super::state::help_text()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::ChatLine;

    #[test]
    fn strips_control_sequences_before_wrapping() {
        assert_eq!(wrap_text("a\rb", 10), vec!["a b"]);
        assert_eq!(wrap_text("\u{1b}[31mred\u{1b}[0m", 10), vec!["red"]);
        assert_eq!(wrap_text("a\tb", 10), vec!["a    b"]);
        assert_eq!(wrap_text("a\u{0}b", 10), vec!["ab"]);
    }

    #[test]
    fn wraps_at_words_and_hard_splits_long_tokens() {
        assert_eq!(wrap_text("hello world", 5), vec!["hello", "world"]);
        assert_eq!(wrap_text("abcdefgh", 4), vec!["abcd", "efgh"]);
        assert_eq!(wrap_text("a\nb", 8), vec!["a", "b"]);
        assert_eq!(wrap_text("", 8), vec![""]);
    }

    #[test]
    fn cursor_position_tracks_newlines() {
        assert_eq!(cursor_position("abc", 2), (0, 2));
        assert_eq!(cursor_position("a\nbc", 3), (1, 1));
        assert_eq!(cursor_position("a\n", 2), (1, 0));
    }

    #[test]
    fn truncates_by_display_width() {
        assert_eq!(truncate_width("abc", 5), "abc");
        assert_eq!(truncate_width("abcdef", 4), "abc…");
        assert_eq!(truncate_width("abc", 0), "");
    }

    #[test]
    fn keeps_user_lines_right_aligned() {
        let line = right_line(Line::from(Span::raw("hi")), 5);
        assert_eq!(line.width(), 5);
    }

    #[test]
    fn every_role_is_drawn_without_panicking() {
        let mut app = App::new(
            "deepseek-official".to_owned(),
            "deepseek-v4-flash".to_owned(),
            "s".to_owned(),
            "repo".to_owned(),
        );
        app.lines.push(ChatLine {
            role: Role::User,
            text: "hi there".to_owned(),
            reasoning: String::new(),
            label: None,
            error: false,
        });
        app.lines.push(ChatLine {
            role: Role::Assistant,
            text: "hello".to_owned(),
            reasoning: "thinking".to_owned(),
            label: None,
            error: false,
        });
        app.lines.push(ChatLine {
            role: Role::Tool,
            text: "ok".to_owned(),
            reasoning: String::new(),
            label: Some("bash".to_owned()),
            error: false,
        });
        app.lines.push(ChatLine {
            role: Role::System,
            text: "notice".to_owned(),
            reasoning: String::new(),
            label: None,
            error: true,
        });
        let theme = Theme::at(0);
        let lines = transcript_lines(&app, 40, theme);
        assert!(!lines.is_empty());
    }

    #[test]
    fn transcript_strips_tool_control_sequences() {
        let mut app = App::new(
            "deepseek-official".to_owned(),
            "deepseek-v4-flash".to_owned(),
            "s".to_owned(),
            "repo".to_owned(),
        );
        app.lines.push(ChatLine {
            role: Role::Tool,
            text: "first\rsecond \u{1b}[31mred\u{1b}[0m".to_owned(),
            reasoning: String::new(),
            label: Some("bash".to_owned()),
            error: false,
        });
        let text = transcript_lines(&app, 40, Theme::at(0))
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains('\r'), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(text.contains("first second red"), "{text}");
    }

    #[test]
    fn frames_use_ascii_borders() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = App::new(
            "deepseek-official".to_owned(),
            "deepseek-v4-flash".to_owned(),
            "s".to_owned(),
            "repo".to_owned(),
        );
        let backend = TestBackend::new(50, 12);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains('+'), "{text}");
        assert!(text.contains('|'), "{text}");
        assert!(!text.contains('┌'), "{text}");
        assert!(!text.contains('│'), "{text}");
    }

    #[test]
    fn idle_frames_hide_stale_streaming_text() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = App::new(
            "deepseek-official".to_owned(),
            "deepseek-v4-flash".to_owned(),
            "s".to_owned(),
            "repo".to_owned(),
        );
        app.streaming_text = "STALE_STREAM".to_owned();
        app.running = false;
        let backend = TestBackend::new(60, 12);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(!text.contains("STALE_STREAM"), "{text}");
    }

    #[test]
    fn draws_a_frame_at_each_extreme_size() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = App::new(
            "deepseek-official".to_owned(),
            "deepseek-v4-flash".to_owned(),
            "s".to_owned(),
            "repo".to_owned(),
        );
        app.lines.push(ChatLine {
            role: Role::Assistant,
            text: "streaming body".to_owned(),
            reasoning: "reasoning".to_owned(),
            label: None,
            error: false,
        });
        app.input.insert_str("/the");
        app.streaming_text = "tail".to_owned();
        app.running = true;
        for (width, height) in [(20u16, 8u16), (80, 24), (200, 60)] {
            let backend = TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).expect("terminal");
            terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        }
    }
}
