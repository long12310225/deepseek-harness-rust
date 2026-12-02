//! Model-visible messages owned by subagent orchestration: one Agent's message
//! to another, the result-delivery guidance appended to a child's first task,
//! and the runtime's settlement notice for a finished child.

use serde_json::{Value, json};

/// Durable attribution for one model-authored message between Agents.
#[must_use]
pub fn agent_message_source(sender_session_id: &str) -> Value {
    json!({
        "kind": "agent-message",
        "form": "relay",
        "senderSessionId": sender_session_id,
    })
}

/// Build the model-visible blocks of one Agent message.
#[must_use]
pub fn agent_message_content(sender_name: &str, content: &[Value]) -> Vec<Value> {
    let mut blocks =
        vec![json!({"type": "text", "text": format!("Agent {sender_name} sent a message: ")})];
    blocks.extend(content.iter().cloned());
    blocks
}

/// Guidance appended to a parent-delivered child's initial task.
pub const RESULT_DELIVERY_GUIDANCE: &str = "Your final answer is delivered automatically if your \
parent is still online. Include the result and relevant evidence in that answer; the parent does not \
receive your full transcript, tool output, or reasoning. If your last action is a message to your \
parent, the completion notice omits your final answer; include the result and relevant evidence in that message.";

/// Append automatic result-delivery guidance to a parent-delivered task.
#[must_use]
pub fn with_result_delivery_guidance(prompt: Vec<Value>) -> Vec<Value> {
    let mut blocks = prompt;
    blocks.push(json!({"type": "text", "text": RESULT_DELIVERY_GUIDANCE}));
    blocks
}

/// Why a subagent run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The child finished its turn normally.
    Completed,
    /// Cancelled through the request signal or disposal.
    Aborted,
    /// Model or transport failure.
    Error,
    /// The child hit its token ceiling before finishing.
    MaxTokens,
    /// The child declined the task.
    Refusal,
}

impl StopReason {
    /// Stable wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Aborted => "aborted",
            Self::Error => "error",
            Self::MaxTokens => "max-tokens",
            Self::Refusal => "refusal",
        }
    }
}

/// One line telling a parent that a background child is finished and why.
#[must_use]
pub fn settlement_summary(child_name: &str, stop_reason: StopReason, continuable: bool) -> String {
    let subject = format!("Background subagent {child_name}");
    match stop_reason {
        StopReason::Completed if continuable => {
            format!("{subject} finished and will do no further work unless you send it more.")
        }
        StopReason::Completed => {
            format!("{subject} finished. It cannot receive follow-up messages.")
        }
        StopReason::Aborted => format!("{subject} was stopped before it finished."),
        StopReason::MaxTokens => format!("{subject} ran out of room before it finished."),
        StopReason::Refusal => format!("{subject} declined the task."),
        StopReason::Error => format!("{subject} failed before it finished."),
    }
}

/// The terminal outcome of one subagent run.
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentResult {
    /// The child's final assistant output.
    pub output: Vec<Value>,
    /// The structured result after a requested schema was satisfied.
    pub structured: Option<Value>,
    /// Provider-authored, non-assistant failure detail.
    pub diagnostic: Option<String>,
    /// Why the run ended.
    pub stop_reason: StopReason,
}

impl SubagentResult {
    /// An empty error result, used when no output was captured.
    #[must_use]
    pub fn error() -> Self {
        Self {
            output: Vec::new(),
            structured: None,
            diagnostic: None,
            stop_reason: StopReason::Error,
        }
    }
}

/// Build the runtime-owned settlement notice from the child's closing text.
///
/// `omit_closing_text` replaces the closing text when the child's last action
/// was a message to its direct parent, because that message already carried it.
#[must_use]
pub fn settlement_message(
    child_id: &str,
    child_name: &str,
    terminal: &SubagentResult,
    continuable: bool,
    omit_closing_text: bool,
) -> (Vec<Value>, Value) {
    let summary = settlement_summary(child_name, terminal.stop_reason, continuable);
    let closing_text: Vec<Value> = terminal
        .output
        .iter()
        .filter(|block| {
            block.get("type").and_then(Value::as_str) == Some("text")
                && block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
        })
        .cloned()
        .collect();
    let mut content = vec![json!({"type": "text", "text": summary})];
    if omit_closing_text {
        content.push(json!({
            "type": "text",
            "text": "It sent you a message just before finishing, so its closing message is omitted.",
        }));
    } else if closing_text.is_empty() {
        content.push(json!({"type": "text", "text": "It left no closing message."}));
    } else {
        content.push(json!({"type": "text", "text": "Its closing message:"}));
        content.extend(closing_text);
    }
    if let Some(structured) = &terminal.structured {
        content.push(json!({
            "type": "text",
            "text": format!("Structured result: {structured}"),
        }));
    }
    if let Some(diagnostic) = &terminal.diagnostic {
        content.push(json!({"type": "text", "text": diagnostic}));
    }
    let source = json!({
        "kind": "subagent-settled",
        "form": "notice",
        "summary": summary,
        "stopReason": terminal.stop_reason.as_str(),
        "senderSessionId": child_id,
    });
    (content, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(result: &[Value]) -> String {
        result
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect()
    }

    #[test]
    fn agent_messages_carry_the_sender_prefix() {
        let content = agent_message_content("lead", &[json!({"type": "text", "text": "do it"})]);
        assert_eq!(content[0]["text"], "Agent lead sent a message: ");
        assert_eq!(content[1]["text"], "do it");
        assert!(agent_message_content("agent-1", &[]).len() == 1);
        assert_eq!(
            agent_message_source("s1"),
            json!({"kind": "agent-message", "form": "relay", "senderSessionId": "s1"})
        );
    }

    #[test]
    fn result_delivery_guidance_is_pinned() {
        let prompt = with_result_delivery_guidance(vec![json!({"type": "text", "text": "task"})]);
        assert_eq!(prompt.len(), 2);
        assert!(text(&prompt[1..]).starts_with("Your final answer is delivered automatically"));
    }

    #[test]
    fn settlement_notices_follow_each_terminal_reason() {
        let result = SubagentResult {
            output: vec![json!({"type": "text", "text": "done"})],
            structured: None,
            diagnostic: None,
            stop_reason: StopReason::Completed,
        };
        let (content, source) = settlement_message("child-1", "agent-1", &result, true, false);
        assert_eq!(
            text(&content),
            "Background subagent agent-1 finished and will do no further work unless you send it more.\
             Its closing message:done"
        );
        assert_eq!(source["kind"], "subagent-settled");
        assert_eq!(source["form"], "notice");
        assert_eq!(source["stopReason"], "completed");
        assert_eq!(source["senderSessionId"], "child-1");

        let stopped = SubagentResult {
            output: Vec::new(),
            structured: None,
            diagnostic: None,
            stop_reason: StopReason::Aborted,
        };
        let (content, _) = settlement_message("child-1", "agent-1", &stopped, true, false);
        assert_eq!(
            text(&content),
            "Background subagent agent-1 was stopped before it finished.It left no closing message."
        );
        let (content, _) = settlement_message("child-1", "agent-1", &stopped, true, true);
        assert_eq!(
            text(&content),
            "Background subagent agent-1 was stopped before it finished.It sent you a message just before finishing, so its closing message is omitted."
        );
        let (content, _) = settlement_message("child-1", "agent-1", &result, false, false);
        assert!(text(&content).contains("finished. It cannot receive follow-up messages."));
    }

    #[test]
    fn settlement_carries_structured_and_diagnostic_text() {
        let result = SubagentResult {
            output: Vec::new(),
            structured: Some(json!({"ok": true})),
            diagnostic: Some("protocol failure".to_owned()),
            stop_reason: StopReason::Error,
        };
        let (content, source) = settlement_message("c", "n", &result, true, false);
        let text = text(&content);
        assert!(text.contains("Structured result: {\"ok\":true}"));
        assert!(text.contains("protocol failure"));
        assert_eq!(source["stopReason"], "error");
    }
}
