//! Shared fixtures for compaction integration tests.

#![allow(dead_code)]

use dsh_llm::{BoxStream, GenerateOptions, LlmAdapter, StreamChunk};
use dsh_session::{SessionEvent, SessionHeader, SessionStore, SurfaceOp};
use dsh_types::{FinishReason, LlmFailure, SessionId};
use futures::stream;
use serde_json::{Value, json};
use std::sync::Mutex;

/// Provider route used by every fixture request header.
pub const PROVIDER: &str = "mock";
/// Model id used by every fixture request header.
pub const MODEL: &str = "mock-model";

/// One fresh session header.
#[must_use]
pub fn header(id: &str) -> SessionHeader {
    SessionHeader::new(SessionId::new(id), 1)
}

/// Closed two-message turns followed by one open turn for durable compaction
/// events. `system` puts a `system/message` at surface node 0 of turn 1.
#[must_use]
pub fn conversation(turns: usize, text: &str, system: Option<&str>) -> SessionStore {
    let mut store = SessionStore::new(header(&format!("conversation-{turns}")));
    for turn in 1..=turns {
        append(&mut store, "turn/start", json!({"turn": turn}), None);
        if turn == 1
            && let Some(system) = system
        {
            append(
                &mut store,
                "system/message",
                json!({
                    "turn": turn,
                    "step": 1,
                    "message": {
                        "role": "system",
                        "id": format!("sys-{turn}"),
                        "content": [{"type": "text", "text": system}],
                        "source": {"kind": "user"},
                    },
                }),
                Some(SurfaceOp::Append),
            );
        }
        append(
            &mut store,
            "user/message",
            json!({
                "role": "user",
                "id": format!("user-{turn}"),
                "content": [{"type": "text", "text": format!("{text} user {turn}")}],
                "source": {"kind": "user"},
            }),
            Some(SurfaceOp::Append),
        );
        append(
            &mut store,
            "step/start",
            json!({"turn": turn, "step": 1}),
            None,
        );
        if turn == 1 {
            append(
                &mut store,
                "request/header",
                json!({
                    "header": {"config": {"provider": PROVIDER, "model": MODEL}},
                    "reason": "initial",
                }),
                None,
            );
        }
        append(
            &mut store,
            "assistant/message",
            json!({
                "stream": [],
                "turn": turn,
                "step": 1,
                "message": {
                    "role": "assistant",
                    "id": format!("assistant-{turn}"),
                    "content": [{"type": "text", "text": format!("{text} assistant {turn}")}],
                    "source": {"kind": "model", "provider": PROVIDER, "model": MODEL},
                },
            }),
            Some(SurfaceOp::Append),
        );
        append(
            &mut store,
            "step/end",
            json!({"turn": turn, "step": 1}),
            None,
        );
        append(
            &mut store,
            "turn/end",
            json!({"turn": turn, "reason": {"kind": "completed"}}),
            None,
        );
    }
    append(&mut store, "turn/start", json!({"turn": turns + 1}), None);
    store
}

/// Append one event with a fixed fixture discipline.
pub fn append(
    store: &mut SessionStore,
    event_type: &str,
    data: Value,
    surface_op: Option<SurfaceOp>,
) -> SessionEvent {
    store
        .append(event_type, data, surface_op, Vec::new())
        .expect("fixture append")
}

/// Append one user message onto the surface.
pub fn append_user(store: &mut SessionStore, id: &str, content: Vec<Value>) -> SessionEvent {
    append(
        store,
        "user/message",
        json!({
            "role": "user",
            "id": id,
            "content": content,
            "source": {"kind": "user"},
        }),
        Some(SurfaceOp::Append),
    )
}

/// One durable image block.
#[must_use]
pub fn image(name: &str) -> Value {
    json!({
        "type": "image",
        "attachment": {
            "attachmentId": format!("sha256:{}", "a".repeat(64)),
            "name": name,
            "mediaType": "image/png",
            "bytes": 1,
            "width": 1,
            "height": 1,
        },
    })
}

/// One flat text response script.
#[must_use]
pub fn text_response(text: &str) -> Vec<StreamChunk> {
    vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: "text".to_owned(),
        },
        StreamChunk::TextDelta {
            index: 0,
            text: text.to_owned(),
        },
        StreamChunk::BlockEnd {
            index: 0,
            block: json!({"type": "text", "text": text}),
        },
        StreamChunk::Finish {
            reason: FinishReason::Stop,
            replay_state: None,
        },
    ]
}

/// A scripted adapter that records every request it receives.
pub struct RecordingAdapter {
    provider: String,
    scripts: Mutex<Vec<Result<Vec<StreamChunk>, LlmFailure>>>,
    requests: Mutex<Vec<GenerateOptions>>,
}

impl RecordingAdapter {
    /// Build one adapter from an ordered script list.
    #[must_use]
    pub fn new(
        provider: impl Into<String>,
        scripts: Vec<Result<Vec<StreamChunk>, LlmFailure>>,
    ) -> Self {
        Self {
            provider: provider.into(),
            scripts: Mutex::new(scripts),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// Build one adapter replaying a single successful text response.
    #[must_use]
    pub fn replying(text: &str) -> Self {
        Self::new(PROVIDER, vec![Ok(text_response(text))])
    }

    /// Every recorded request, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<GenerateOptions> {
        self.requests
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl LlmAdapter for RecordingAdapter {
    fn provider(&self) -> &str {
        &self.provider
    }

    async fn stream(
        &self,
        options: GenerateOptions,
    ) -> Result<BoxStream<Result<StreamChunk, LlmFailure>>, LlmFailure> {
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(options);
        }
        let script = self
            .scripts
            .lock()
            .map(|mut scripts| {
                if scripts.is_empty() {
                    Err(LlmFailure {
                        message: "script exhausted".to_owned(),
                        code: "SCRIPT_EXHAUSTED".to_owned(),
                        status: None,
                        provider_retry_after_ms: None,
                        request_id: None,
                        offload_images: None,
                    })
                } else {
                    scripts.remove(0)
                }
            })
            .unwrap_or_else(|_| {
                Err(LlmFailure {
                    message: "script lock poisoned".to_owned(),
                    code: "SCRIPT_LOCK".to_owned(),
                    status: None,
                    provider_retry_after_ms: None,
                    request_id: None,
                    offload_images: None,
                })
            });
        match script {
            Ok(chunks) => {
                let stream: BoxStream<Result<StreamChunk, LlmFailure>> =
                    Box::pin(stream::iter(chunks.into_iter().map(Ok)));
                Ok(stream)
            }
            Err(failure) => Err(failure),
        }
    }
}

/// One offload-required provider failure.
#[must_use]
pub fn offload_required(count: u64) -> LlmFailure {
    LlmFailure {
        message: "request images exceed the route budget".to_owned(),
        code: "IMAGE_OFFLOAD_REQUIRED".to_owned(),
        status: None,
        provider_retry_after_ms: None,
        request_id: None,
        offload_images: Some(count),
    }
}
