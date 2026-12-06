//! The shared live turn loop: one agent turn per accepted prompt with events
//! published to the host hub.

//! The loop is the same one the headless app runs: the Messages adapter, the
//! agent loop, and the Session handle; only the adapter and surface differ per
//! host.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{AgentLoop, LoopConfig};
use dsh_llm::LlmAdapter;
use dsh_session::SessionHandle;
use dsh_tools::{ToolPipeline, ToolRegistry};
use dsh_web::{EventHub, SessionEventNotice};
use serde_json::Value;

/// How often the runner drains newly appended events while a turn runs.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(20);

/// One host turn: the model route, the composed tool surface, and the Session.
pub struct TurnContext {
    /// Model adapter.
    pub adapter: Arc<dyn LlmAdapter>,
    /// Provider label.
    pub provider: String,
    /// Model name.
    pub model: String,
    /// Composed system prompt.
    pub system: Option<String>,
    /// Tool registry the loop executes against.
    pub registry: Arc<ToolRegistry>,
    /// Tool pipeline (permissions, post policies, spill).
    pub pipeline: Arc<ToolPipeline>,
    /// Session working directory the tools and shell use.
    pub working_dir: std::path::PathBuf,
    /// Session handle the turn appends to.
    pub handle: SessionHandle,
    /// Next sequence number the reader has not seen.
    pub cursor: u64,
    /// Prompt content blocks.
    pub input: Vec<Value>,
    /// Prompt source metadata.
    pub source: Value,
    /// Cancellation for this turn (the Client's stop action).
    pub cancel: tokio_util::sync::CancellationToken,
    /// Host event hub.
    pub hub: Option<Arc<EventHub>>,
    /// Subagent manager when the surface mounts delegation.
    pub manager: Option<Arc<dsh_subagent::SubagentManager>>,
}

/// Run one turn for the context's Session, publishing every newly appended
/// event to its hub.
pub async fn run_turn(context: TurnContext) {
    drive(context, false).await;
}

/// Run one turn from a user message already present in the Session log
/// (schedule delivery), publishing every newly appended event to its hub.
pub async fn run_continuation(context: TurnContext) {
    drive(context, true).await;
}

async fn drive(context: TurnContext, continuation: bool) {
    let TurnContext {
        adapter,
        provider,
        model,
        system,
        registry,
        pipeline,
        working_dir,
        handle,
        cursor,
        input,
        source,
        cancel,
        hub,
        manager,
    } = context;
    let mut config = LoopConfig::new(provider, model);
    config.working_dir = working_dir;
    config.system = system;
    let first_prompt = first_text_block(&input);
    let agent_loop = AgentLoop::new(adapter.as_ref(), &registry, &pipeline, config);
    let agent_id = AgentId::new(format!("agent-{}", handle.header().id));
    let mut agent = Agent::new(agent_id, handle.clone());
    let done = Arc::new(AtomicBool::new(false));
    let publisher = tokio::spawn(publish_loop(
        handle.clone(),
        hub.clone(),
        cursor,
        Arc::clone(&done),
    ));
    let run_signal = cancel;
    let mut result = if continuation {
        agent_loop
            .continue_turn(&mut agent, run_signal.clone())
            .await
    } else {
        agent_loop
            .run_turn(&mut agent, input, source, run_signal.clone())
            .await
    };
    if let Some(manager) = &manager {
        let root_id = agent.id.to_string();
        while result.is_ok() {
            let pending = has_pending_settlement(&handle);
            if !manager.subtree_running(&root_id) && !pending {
                break;
            }
            if pending {
                result = agent_loop
                    .continue_turn(&mut agent, run_signal.clone())
                    .await;
            } else if manager
                .wait_for_subtree_settlement(&root_id, &run_signal)
                .await
                .is_err()
            {
                break;
            }
        }
    }
    if handle.latest_event_data("session/title").is_none() {
        let text = first_prompt.or_else(|| first_user_text(&handle));
        if let Some(title) = text.as_deref().and_then(fallback_title)
            && let Some(seq) = first_user_seq(&handle)
            && let Ok(event) = handle.append(
                "session/title",
                serde_json::json!({
                    "title": title,
                    "messageSeqs": [seq],
                    "source": { "kind": "fallback" },
                }),
                None,
                Vec::new(),
            )
            && let Some(hub) = &hub
        {
            hub.publish(SessionEventNotice {
                session_id: handle.header().id.to_string(),
                event,
            });
        }
    }
    done.store(true, Ordering::SeqCst);
    let _ = publisher.await;
    if let Err(error) = result {
        eprintln!("dsh-host: turn failed: {error}");
    }
}

/// First text block from a prompt's content array.
fn first_text_block(input: &[Value]) -> Option<String> {
    input
        .iter()
        .find_map(|block| block.get("text").and_then(Value::as_str).map(str::to_owned))
}

/// First text block of the Session's earliest human message.
fn first_user_text(session: &SessionHandle) -> Option<String> {
    let snapshot = session.snapshot();
    snapshot
        .events
        .iter()
        .find(|event| event.event_type == "user/message")
        .and_then(|event| event.data.get("content"))
        .and_then(Value::as_array)
        .and_then(|content| first_text_block(content))
}

/// Seq of the Session's earliest human message.
fn first_user_seq(session: &SessionHandle) -> Option<u64> {
    session
        .snapshot()
        .events
        .iter()
        .find(|event| event.event_type == "user/message")
        .map(|event| event.seq.get())
}

/// The oracle's deterministic first-prompt fallback: five words, 40 UTF-8 bytes.
fn fallback_title(text: &str) -> Option<String> {
    let cleaned: String = text
        .chars()
        .map(|character| {
            if character.is_control() && character != '\n' && character != '\t' {
                ' '
            } else {
                character
            }
        })
        .collect();
    let title = cleaned
        .split_whitespace()
        .take(5)
        .collect::<Vec<_>>()
        .join(" ");
    let mut end = title.len().min(40);
    while end > 0 && !title.is_char_boundary(end) {
        end -= 1;
    }
    let title = title[..end].trim_end();
    (!title.is_empty()).then(|| title.to_owned())
}

fn has_pending_settlement(session: &SessionHandle) -> bool {
    let events = session.snapshot().events;
    let start = events
        .iter()
        .rposition(|event| event.event_type == "turn/end")
        .map_or(0, |index| index + 1);
    events[start..].iter().any(|event| {
        event.event_type == "user/message"
            && event
                .data
                .get("source")
                .and_then(|source| source.get("kind"))
                .and_then(Value::as_str)
                == Some("subagent-settled")
    })
}

async fn publish_loop(
    handle: SessionHandle,
    hub: Option<Arc<EventHub>>,
    cursor: u64,
    done: Arc<AtomicBool>,
) {
    let mut next = cursor;
    loop {
        let snapshot = handle.snapshot();
        for event in &snapshot.events {
            if event.seq.get() < next {
                continue;
            }
            next = event.seq.get().saturating_add(1);
            if let Some(hub) = &hub {
                hub.publish(SessionEventNotice {
                    session_id: snapshot.header.id.to_string(),
                    event: event.clone(),
                });
            }
        }
        if done.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(PUBLISH_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::fallback_title;

    #[test]
    fn fallback_title_uses_five_words_and_forty_bytes() {
        assert_eq!(
            fallback_title("Fix the login bug in the Rust server please").as_deref(),
            Some("Fix the login bug in")
        );
        assert_eq!(fallback_title("   ").as_deref(), None);
        let long = "é".repeat(30);
        let title = fallback_title(&long).expect("title");
        assert!(title.len() <= 40);
        assert!(title.is_char_boundary(title.len()));
    }
}
