//! Interactive CLI state: the transcript, the editor, commands, and the
//! projection of Session events onto chat lines.
//!
//! Everything here is synchronous and free of terminal I/O so the behaviour can
//! be unit tested without a real TTY.

use dsh_session::SessionEvent;
use serde_json::Value;

/// Who produced one chat line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A human turn.
    User,
    /// Model output.
    Assistant,
    /// A status or error notice.
    System,
    /// A tool call or tool result.
    Tool,
}

/// One rendered conversation entry.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatLine {
    /// Producer.
    pub role: Role,
    /// Visible body.
    pub text: String,
    /// Thinking text shown ahead of an assistant body.
    pub reasoning: String,
    /// Tool name, for [`Role::Tool`].
    pub label: Option<String>,
    /// Whether the entry reports a failure.
    pub error: bool,
}

impl ChatLine {
    fn user(text: String) -> Self {
        Self {
            role: Role::User,
            text,
            reasoning: String::new(),
            label: None,
            error: false,
        }
    }

    fn assistant(text: String, reasoning: String) -> Self {
        Self {
            role: Role::Assistant,
            text,
            reasoning,
            label: None,
            error: false,
        }
    }

    /// Build a committed assistant entry (used when a failed turn leaves a
    /// partially streamed body).
    #[must_use]
    pub fn committed_assistant(text: String, reasoning: String) -> Self {
        Self::assistant(text, reasoning)
    }

    fn system(text: String) -> Self {
        Self {
            role: Role::System,
            text,
            reasoning: String::new(),
            label: None,
            error: false,
        }
    }

    fn tool(label: String, text: String, error: bool) -> Self {
        Self {
            role: Role::Tool,
            text,
            reasoning: String::new(),
            label: Some(label),
            error,
        }
    }
}

/// Token accounting accumulated from assistant messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Input tokens of the most recent request.
    pub input: u64,
    /// Output tokens accumulated across the conversation.
    pub output: u64,
}

/// The running-state badge shown in the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// Automatic approval.
    Auto,
    /// Fully automatic.
    Yolo,
    /// Review each step.
    Review,
}

impl Badge {
    /// The next badge in the cycle.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Yolo,
            Self::Yolo => Self::Review,
            Self::Review => Self::Auto,
        }
    }

    /// The label shown in the badge.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Yolo => "YOLO",
            Self::Review => "Review",
        }
    }

    /// Parse a badge name (case-insensitive).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "yolo" => Some(Self::Yolo),
            "review" => Some(Self::Review),
            _ => None,
        }
    }

    /// Cycle through the badges.
    #[must_use]
    pub fn cycle(self) -> Self {
        self.next()
    }
}

/// A single-line editor with a character cursor.
#[derive(Clone, Debug, Default)]
pub struct InputState {
    /// Current text (may contain newlines).
    pub buffer: String,
    /// Cursor position in characters.
    pub cursor: usize,
}

impl InputState {
    /// Whether the editor is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Character count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffer.chars().count()
    }

    /// Take the buffer and leave the editor empty.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.buffer)
    }

    /// Insert one character at the cursor.
    pub fn insert(&mut self, character: char) {
        let byte = self.byte_at(self.cursor);
        self.buffer.insert(byte, character);
        self.cursor += 1;
    }

    /// Insert a string at the cursor.
    pub fn insert_str(&mut self, text: &str) {
        let byte = self.byte_at(self.cursor);
        self.buffer.insert_str(byte, text);
        self.cursor += text.chars().count();
    }

    /// Insert a newline at the cursor.
    pub fn insert_newline(&mut self) {
        self.insert('\n');
    }

    /// Remove the character before the cursor.
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.byte_at(self.cursor - 1);
        let end = self.byte_at(self.cursor);
        self.buffer.replace_range(start..end, "");
        self.cursor -= 1;
    }

    /// Remove the character under the cursor.
    pub fn delete(&mut self) {
        if self.cursor >= self.len() {
            return;
        }
        let start = self.byte_at(self.cursor);
        let end = self.byte_at(self.cursor + 1);
        self.buffer.replace_range(start..end, "");
    }

    /// Move the cursor one character left.
    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// Move the cursor one character right.
    pub fn right(&mut self) {
        if self.cursor < self.len() {
            self.cursor += 1;
        }
    }

    /// Move the cursor to the start of the buffer.
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// Move the cursor to the end of the buffer.
    pub fn end(&mut self) {
        self.cursor = self.len();
    }

    /// Byte offset of a character index.
    fn byte_at(&self, index: usize) -> usize {
        self.buffer
            .char_indices()
            .nth(index)
            .map_or(self.buffer.len(), |(byte, _)| byte)
    }

    /// The text split into logical lines.
    #[must_use]
    pub fn lines(&self) -> Vec<&str> {
        self.buffer.split('\n').collect()
    }

    /// The number of logical lines.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.buffer.split('\n').count()
    }
}

/// One slash command the editor completes and the app executes.
#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    /// Command name without the slash.
    pub name: &'static str,
    /// Argument hint.
    pub args: &'static str,
    /// One-line description.
    pub description: &'static str,
}

/// Commands in menu order.
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "help",
        args: "",
        description: "显示命令帮助",
    },
    CommandSpec {
        name: "clear",
        args: "",
        description: "清空当前对话视图",
    },
    CommandSpec {
        name: "new",
        args: "",
        description: "清空对话视图并开始新话题",
    },
    CommandSpec {
        name: "stop",
        args: "",
        description: "中断正在运行的任务",
    },
    CommandSpec {
        name: "status",
        args: "",
        description: "显示会话与模型状态",
    },
    CommandSpec {
        name: "model",
        args: "<id>",
        description: "查看或切换模型",
    },
    CommandSpec {
        name: "mode",
        args: "auto|yolo|review",
        description: "切换运行模式徽章",
    },
    CommandSpec {
        name: "theme",
        args: "<name>",
        description: "切换配色主题",
    },
    CommandSpec {
        name: "themes",
        args: "",
        description: "列出配色主题",
    },
    CommandSpec {
        name: "session",
        args: "",
        description: "显示当前会话 id",
    },
    CommandSpec {
        name: "quit",
        args: "",
        description: "退出交互模式",
    },
    CommandSpec {
        name: "exit",
        args: "",
        description: "退出交互模式",
    },
];

/// Commands whose name starts with `prefix` (the part after `/`).
#[must_use]
pub fn complete_commands(prefix: &str) -> Vec<&'static CommandSpec> {
    let prefix = prefix.trim();
    if prefix.contains(char::is_whitespace) {
        return Vec::new();
    }
    let prefix = prefix.to_ascii_lowercase();
    COMMANDS
        .iter()
        .filter(|command| command.name.starts_with(&prefix))
        .collect()
}

/// The command-text prefix being completed, when the input is a command.
#[must_use]
pub fn command_prefix(input: &str) -> Option<&str> {
    let rest = input.strip_prefix('/')?;
    if rest.contains(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

/// The complete `/help` menu as one block of text.
#[must_use]
pub fn help_text() -> String {
    let mut text = String::from("可用命令:");
    for command in COMMANDS {
        let args = if command.args.is_empty() {
            String::new()
        } else {
            format!(" {}", command.args)
        };
        text.push_str(&format!(
            "\n  /{:<9}{:<18} {}",
            command.name, args, command.description
        ));
    }
    text.push_str("\n\nEnter 发送 · Alt+Enter 换行 · Tab 补全 · ↑/↓ 历史 · PgUp/PgDn 滚动");
    text
}

/// Interactive application state.
pub struct App {
    /// Current palette index into [`super::theme::THEMES`].
    pub theme: usize,
    /// Mode badge.
    pub badge: Badge,
    /// Committed conversation entries.
    pub lines: Vec<ChatLine>,
    /// Live assistant text that has not reached `assistant/message` yet.
    pub streaming_text: String,
    /// Live reasoning text.
    pub streaming_reasoning: String,
    /// Editor.
    pub input: InputState,
    /// Submitted prompts, oldest first.
    pub history: Vec<String>,
    /// History cursor: `None` means editing a fresh draft.
    history_pos: Option<usize>,
    /// Draft saved while browsing history.
    draft: String,
    /// Whether a turn is running.
    pub running: bool,
    /// Token accounting.
    pub usage: Usage,
    /// Lines scrolled up from the bottom.
    pub scroll_back: usize,
    /// Provider route.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Session identity.
    pub session_id: String,
    /// Working directory basename.
    pub workspace: String,
    /// Current Git branch, when the workspace is a repository.
    pub branch: Option<String>,
    /// Conversation title, when the Session has one.
    pub title: Option<String>,
    /// One-line status notice (last event).
    pub notice: String,
    /// Next Session sequence the projection has consumed.
    pub next_seq: u64,
    /// tool call id -> tool name, for labelling results.
    tool_names: std::collections::HashMap<String, String>,
    /// Set when the app should exit.
    pub quit: bool,
    /// Set when the view needs a redraw.
    pub dirty: bool,
}

impl App {
    /// Build empty state for one session.
    #[must_use]
    pub fn new(provider: String, model: String, session_id: String, workspace: String) -> Self {
        Self {
            theme: super::theme::DEFAULT_THEME,
            badge: Badge::Auto,
            lines: Vec::new(),
            streaming_text: String::new(),
            streaming_reasoning: String::new(),
            input: InputState::default(),
            history: Vec::new(),
            history_pos: None,
            draft: String::new(),
            running: false,
            usage: Usage::default(),
            scroll_back: 0,
            provider,
            model,
            session_id,
            workspace,
            branch: None,
            title: None,
            notice: String::new(),
            next_seq: 0,
            tool_names: std::collections::HashMap::new(),
            quit: false,
            dirty: true,
        }
    }

    /// Append a system notice.
    pub fn push_system(&mut self, text: impl Into<String>) {
        self.lines.push(ChatLine::system(text.into()));
        self.scroll_back = 0;
        self.dirty = true;
    }

    /// Append an error notice.
    pub fn push_error(&mut self, text: impl Into<String>) {
        let mut line = ChatLine::system(text.into());
        line.error = true;
        self.lines.push(line);
        self.scroll_back = 0;
        self.dirty = true;
    }

    /// Clear the conversation view.
    pub fn clear_view(&mut self) {
        self.lines.clear();
        self.streaming_text.clear();
        self.streaming_reasoning.clear();
        self.scroll_back = 0;
        self.dirty = true;
    }

    /// Remember a submitted prompt.
    pub fn remember(&mut self, prompt: impl Into<String>) {
        let prompt = prompt.into();
        if self.history.last() != Some(&prompt) {
            self.history.push(prompt);
        }
        self.history_pos = None;
        self.draft.clear();
    }

    /// Previous history entry, saving the draft on first use.
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let position = match self.history_pos {
            Some(position) => position.saturating_sub(1),
            None => {
                self.draft = self.input.buffer.clone();
                self.history.len() - 1
            }
        };
        self.history_pos = Some(position);
        self.input.buffer = self.history[position].clone();
        self.input.end();
        self.dirty = true;
    }

    /// Next history entry, restoring the draft past the newest entry.
    pub fn history_next(&mut self) {
        let Some(position) = self.history_pos else {
            return;
        };
        if position + 1 >= self.history.len() {
            self.history_pos = None;
            self.input.buffer = std::mem::take(&mut self.draft);
        } else {
            self.history_pos = Some(position + 1);
            self.input.buffer = self.history[position + 1].clone();
        }
        self.input.end();
        self.dirty = true;
    }

    /// Scroll the transcript up by `lines`.
    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_back = self.scroll_back.saturating_add(lines);
        self.dirty = true;
    }

    /// Scroll the transcript down by `lines`, stopping at the bottom.
    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_back = self.scroll_back.saturating_sub(lines);
        self.dirty = true;
    }

    /// Live reasoning delta from the model stream.
    pub fn reasoning_delta(&mut self, text: &str) {
        self.streaming_reasoning.push_str(text);
        self.dirty = true;
    }

    /// Live visible-text delta from the model stream.
    pub fn text_delta(&mut self, text: &str) {
        self.streaming_text.push_str(text);
        self.dirty = true;
    }

    /// Project one Session event onto the transcript.
    pub fn apply_event(&mut self, event: &SessionEvent) {
        self.next_seq = event.seq.get().saturating_add(1);
        match event.event_type.as_str() {
            "user/message" => {
                if source_kind(&event.data) == Some("user")
                    && let Some(text) = content_text(&event.data)
                    && !text.trim().is_empty()
                {
                    self.lines.push(ChatLine::user(text));
                    self.notice = "已发送".to_owned();
                }
            }
            "assistant/message" => {
                let (text, reasoning) = message_parts(&event.data);
                self.streaming_text.clear();
                self.streaming_reasoning.clear();
                if !text.trim().is_empty() || !reasoning.trim().is_empty() {
                    self.lines.push(ChatLine::assistant(text, reasoning));
                }
                if let Some(usage) = event.data.get("usage") {
                    self.usage.input = usage
                        .get("inputTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(self.usage.input);
                    self.usage.output = self.usage.output.saturating_add(
                        usage
                            .get("outputTokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    );
                }
            }
            "tool/call" => {
                let name = event
                    .data
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                if let Some(call_id) = event.data.get("callId").and_then(Value::as_str) {
                    self.tool_names.insert(call_id.to_owned(), name.clone());
                }
                let arguments = event
                    .data
                    .get("arguments")
                    .map(|value| match value {
                        Value::String(text) => summarize_arguments(text),
                        other => summarize_arguments(&other.to_string()),
                    })
                    .unwrap_or_default();
                self.lines.push(ChatLine::tool(
                    name,
                    if arguments.is_empty() {
                        "调用中…".to_owned()
                    } else {
                        arguments
                    },
                    false,
                ));
                self.notice = "调用工具".to_owned();
            }
            "tool/result" => {
                let message = event.data.get("message");
                let text = message
                    .and_then(|message| message.get("content"))
                    .and_then(Value::as_array)
                    .map(|blocks| text_blocks(blocks))
                    .unwrap_or_default();
                let error = message
                    .and_then(|message| message.get("isError"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let call_id = message
                    .and_then(|message| message.get("toolCallId"))
                    .and_then(Value::as_str)
                    .or_else(|| event.data.get("callId").and_then(Value::as_str));
                let name = call_id
                    .and_then(|call_id| self.tool_names.get(call_id).cloned())
                    .unwrap_or_else(|| "tool".to_owned());
                let summary = truncate(&text.replace('\n', " "), 240);
                self.lines.push(ChatLine::tool(
                    format!("{name} 结果"),
                    if summary.is_empty() {
                        "完成".to_owned()
                    } else {
                        summary
                    },
                    error,
                ));
                self.notice = if error {
                    "工具失败"
                } else {
                    "工具完成"
                }
                .to_owned();
                self.scroll_back = 0;
            }
            "system/message" => {
                let kind = event
                    .data
                    .get("message")
                    .and_then(|message| message.get("source"))
                    .and_then(|source| source.get("kind"))
                    .and_then(Value::as_str);
                if kind != Some("system-prompt")
                    && let Some(message) = event.data.get("message")
                    && let Some(content) = message.get("content").and_then(Value::as_array)
                {
                    let text = text_blocks(content);
                    if !text.trim().is_empty() {
                        self.lines.push(ChatLine::system(text));
                        self.scroll_back = 0;
                    }
                }
            }
            "session/title" => {
                if let Some(title) = event.data.get("title").and_then(Value::as_str) {
                    self.title = Some(title.to_owned());
                }
            }
            "turn/start" => {
                self.running = true;
                self.notice = "模型运行中".to_owned();
            }
            "turn/end" => {
                self.running = false;
                let reason = event
                    .data
                    .get("reason")
                    .and_then(|reason| reason.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                self.notice = match reason {
                    "completed" => "回合完成",
                    "cancelled" => "已中断",
                    "max-steps" => "达到步数上限",
                    "error" => "回合失败",
                    other => other,
                }
                .to_owned();
            }
            "compaction/start" => {
                self.push_system("正在压缩上下文…");
            }
            "compaction/end" => {
                self.push_system("上下文已压缩");
            }
            "llm/error" => {
                let message = event
                    .data
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("模型调用失败");
                self.push_error(message.to_owned());
            }
            _ => {}
        }
        self.dirty = true;
    }
}

/// The `source.kind` of a message event.
fn source_kind(data: &Value) -> Option<&str> {
    data.get("source")
        .and_then(|source| source.get("kind"))
        .and_then(Value::as_str)
}

/// Join the text blocks of a user/runtime message.
fn content_text(data: &Value) -> Option<String> {
    let blocks = data.get("content")?.as_array()?;
    Some(text_blocks(blocks))
}

/// Join every `text` block.
#[must_use]
pub fn text_blocks(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter_map(|block| {
            (block.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| block.get("text").and_then(Value::as_str))
                .flatten()
        })
        .collect::<Vec<_>>()
        .join("")
}

/// Visible text and reasoning of one assistant message.
fn message_parts(data: &Value) -> (String, String) {
    let Some(blocks) = data
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)
    else {
        return (String::new(), String::new());
    };
    let mut text = String::new();
    let mut reasoning = String::new();
    for block in blocks {
        let kind = block.get("type").and_then(Value::as_str);
        let body = block.get("text").and_then(Value::as_str).unwrap_or("");
        match kind {
            Some("text") => text.push_str(body),
            Some("reasoning") => reasoning.push_str(body),
            _ => {}
        }
    }
    (text, reasoning)
}

/// Summarize a tool-call argument document for display.
#[must_use]
pub fn summarize_arguments(raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return truncate(raw.replace('\n', " ").trim(), 200);
    };
    let Some(object) = value.as_object() else {
        return truncate(&value.to_string(), 200);
    };
    let mut parts = Vec::new();
    for (key, value) in object {
        let rendered = match value {
            Value::String(text) => truncate(text.lines().next().unwrap_or(""), 80),
            Value::Null => continue,
            other => truncate(&other.to_string(), 80),
        };
        parts.push(format!("{key}={rendered}"));
        if parts.len() == 5 {
            parts.push("…".to_owned());
            break;
        }
    }
    parts.join("  ")
}

/// Truncate text to `max` characters, appending an ellipsis.
#[must_use]
pub fn truncate(text: &str, max: usize) -> String {
    let mut result = text.chars().take(max).collect::<String>();
    if text.chars().count() > max {
        result.push('…');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SessionEvent;
    use dsh_types::SessionSeq;
    use serde_json::json;

    fn event(event_type: &str, data: Value, seq: u64) -> SessionEvent {
        SessionEvent {
            event_type: event_type.to_owned(),
            data,
            seq: SessionSeq::new(seq),
            time: seq,
            ignorable: false,
            surface_op: None,
            source_event_seqs: Vec::new(),
        }
    }

    fn app() -> App {
        App::new(
            "deepseek-official".to_owned(),
            "deepseek-v4-flash".to_owned(),
            "s1".to_owned(),
            "repo".to_owned(),
        )
    }

    #[test]
    fn editor_inserts_and_deletes_by_character_not_byte() {
        let mut input = InputState::default();
        input.insert_str("héllo");
        input.home();
        input.right();
        input.delete();
        assert_eq!(input.buffer, "hllo");
        input.backspace();
        assert_eq!(input.buffer, "llo");
        input.end();
        input.insert_newline();
        assert_eq!(input.buffer, "llo\n");
        assert_eq!(input.line_count(), 2);
    }

    #[test]
    fn history_saves_and_restores_the_draft() {
        let mut app = app();
        app.remember("one");
        app.remember("two");
        app.input.insert_str("draft");
        app.history_prev();
        assert_eq!(app.input.buffer, "two");
        app.history_prev();
        assert_eq!(app.input.buffer, "one");
        app.history_next();
        app.history_next();
        assert_eq!(app.input.buffer, "draft");
    }

    #[test]
    fn completion_matches_command_prefixes() {
        let matches: Vec<_> = complete_commands("th")
            .into_iter()
            .map(|command| command.name)
            .collect();
        assert_eq!(matches, vec!["theme", "themes"]);
        assert!(complete_commands("").len() > 5);
        assert!(complete_commands("help now").is_empty());
        assert_eq!(command_prefix("/he"), Some("he"));
        assert_eq!(command_prefix("/help now"), None);
        assert_eq!(command_prefix("hello"), None);
    }

    #[test]
    fn turn_end_clears_running_even_when_projection_lags_finish() {
        let mut app = app();
        app.apply_event(&event("turn/start", serde_json::json!({}), 0));
        assert!(app.running);
        app.apply_event(&event(
            "turn/end",
            serde_json::json!({"reason": {"kind": "completed"}}),
            1,
        ));
        assert!(!app.running);
        assert_eq!(app.notice, "回合完成");
    }

    #[test]
    fn projects_user_assistant_and_tool_events() {
        let mut app = app();
        app.apply_event(&event(
            "user/message",
            json!({
                "content": [{"type": "text", "text": "hi"}],
                "source": {"kind": "user"}
            }),
            0,
        ));
        app.apply_event(&event(
            "user/message",
            json!({
                "content": [{"type": "text", "text": "runtime"}],
                "source": {"kind": "runtime-context"}
            }),
            1,
        ));
        app.apply_event(&event(
            "assistant/message",
            json!({
                "message": {"content": [
                    {"type": "reasoning", "text": "think"},
                    {"type": "text", "text": "hello"}
                ]},
                "usage": {"inputTokens": 10, "outputTokens": 4}
            }),
            2,
        ));
        app.apply_event(&event(
            "tool/call",
            json!({"callId": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}),
            3,
        ));
        app.apply_event(&event(
            "tool/result",
            json!({"message": {"toolCallId": "c1", "isError": false, "content": [
                {"type": "text", "text": "a\nb"}
            ]}}),
            4,
        ));
        assert_eq!(app.next_seq, 5);
        assert_eq!(app.lines.len(), 4);
        assert_eq!(app.lines[0].role, Role::User);
        assert_eq!(app.lines[1].role, Role::Assistant);
        assert_eq!(app.lines[1].text, "hello");
        assert_eq!(app.lines[1].reasoning, "think");
        assert_eq!(app.lines[2].label.as_deref(), Some("bash"));
        assert_eq!(app.lines[3].label.as_deref(), Some("bash 结果"));
        assert_eq!(app.usage.input, 10);
        assert_eq!(app.usage.output, 4);
    }

    #[test]
    fn summarizes_only_small_argument_values() {
        let summary = summarize_arguments("{\"command\":\"cargo test\",\"timeout\":30}");
        assert!(summary.contains("command=cargo test"));
        assert!(summary.contains("timeout=30"));
        assert_eq!(summarize_arguments("not json"), "not json");
    }
}
