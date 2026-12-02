//! Canonical selection of a child's final assistant output.
//!
//! Backend run results and `subagent/end.lastAssistantMessage` apply the same
//! rule: select the last non-empty assistant message. An empty-content message
//! records usage only, so it does not replace earlier output. If no non-empty
//! message exists, select the accumulated assistant text. Selection is
//! independent of the run's stop reason.

use dsh_session::SessionEvent;
use serde_json::Value;

/// Incremental fold of the selection rule over a child's own events.
#[derive(Debug, Default)]
pub struct AssistantOutputFold {
    message: Option<Vec<Value>>,
    partial: String,
}

impl AssistantOutputFold {
    /// Create an empty fold.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one session event.
    pub fn push(&mut self, event: &SessionEvent) {
        let is_assistant = event.event_type == "assistant/message";
        if is_assistant
            && let Some(content) = event
                .data
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(Value::as_array)
                .filter(|content| !content.is_empty())
        {
            self.message = Some(content.clone());
            self.partial.clear();
        }
        if is_assistant || event.event_type == "assistant/attempt" {
            self.push_text(&join_assistant_stream_text(
                event.data.get("stream").and_then(Value::as_array),
            ));
        }
    }

    /// Extend the streamed fallback with text observed outside session events.
    pub fn push_text(&mut self, text: &str) {
        if self.message.is_none() && !text.is_empty() {
            self.partial.push_str(text);
        }
    }

    /// Select the final output folded so far; empty when the child produced none.
    #[must_use]
    pub fn collect(&self) -> Vec<Value> {
        if let Some(message) = &self.message {
            return message.clone();
        }
        if self.partial.is_empty() {
            Vec::new()
        } else {
            vec![serde_json::json!({"type": "text", "text": self.partial})]
        }
    }
}

/// Apply the selection rule to one complete child-owned event suffix.
#[must_use]
pub fn final_assistant_output(events: &[SessionEvent]) -> Vec<Value> {
    let mut fold = AssistantOutputFold::new();
    for event in events {
        fold.push(event);
    }
    fold.collect()
}

/// Join the visible text of one packed assistant stream.
///
/// Stream records are the session `text-chunks` form and the individual
/// `chunk` form; reasoning and tool-call records contribute no visible text.
#[must_use]
pub fn join_assistant_stream_text(records: Option<&Vec<Value>>) -> String {
    let mut text = String::new();
    let Some(records) = records else {
        return text;
    };
    for record in records {
        match record.get("type").and_then(Value::as_str) {
            Some("text-chunks") => {
                if let Some(texts) = record.get("texts").and_then(Value::as_array) {
                    for member in texts {
                        if let Some(member) = member.as_str() {
                            text.push_str(member);
                        }
                    }
                }
            }
            Some("chunk") => {
                let Some(chunk) = record.get("chunk") else {
                    continue;
                };
                match chunk.get("type").and_then(Value::as_str) {
                    Some("text-delta") => {
                        if let Some(delta) = chunk.get("text").and_then(Value::as_str) {
                            text.push_str(delta);
                        }
                    }
                    Some("text") => {
                        if let Some(delta) = chunk
                            .get("block")
                            .and_then(|block| block.get("text"))
                            .and_then(Value::as_str)
                        {
                            text.push_str(delta);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::SurfaceOp;
    use dsh_types::SessionSeq;
    use serde_json::json;

    fn event(event_type: &str, data: Value) -> SessionEvent {
        SessionEvent {
            seq: SessionSeq::new(0),
            time: 0,
            event_type: event_type.to_owned(),
            data,
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: Some(SurfaceOp::Append),
        }
    }

    fn assistant(content: Vec<Value>, stream: Vec<Value>) -> SessionEvent {
        event(
            "assistant/message",
            json!({
                "turn": 1,
                "step": 1,
                "message": {"role": "assistant", "content": content},
                "stream": stream,
            }),
        )
    }

    #[test]
    fn selects_the_last_non_empty_message() {
        let events = vec![
            assistant(vec![json!({"type": "text", "text": "first"})], Vec::new()),
            assistant(
                Vec::new(),
                vec![
                    json!({"type": "text-chunks", "time0": 0, "index": 0, "dt": [], "texts": ["ignored"]}),
                ],
            ),
            assistant(vec![json!({"type": "text", "text": "second"})], Vec::new()),
        ];
        assert_eq!(
            final_assistant_output(&events),
            vec![json!({"type": "text", "text": "second"})]
        );
    }

    #[test]
    fn falls_back_to_streamed_text_when_no_message_has_content() {
        let events = vec![assistant(
            Vec::new(),
            vec![
                json!({"type": "text-chunks", "time0": 0, "index": 0, "dt": [1], "texts": ["a", "b"]}),
            ],
        )];
        assert_eq!(
            final_assistant_output(&events),
            vec![json!({"type": "text", "text": "ab"})]
        );
        assert!(final_assistant_output(&[]).is_empty());
    }
}
