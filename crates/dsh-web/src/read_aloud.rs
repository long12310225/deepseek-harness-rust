//! The `readAloud` Remote namespace and the Session-backed reply source.
//!
//! Ports the Remote registration half of
//! `packages/experimental/read-aloud/src/index.ts`. The planning, validation,
//! pacing, and PCM framing live in [`dsh_read_aloud::service`]; this module
//! binds them to the Web protocol, reads finalized assistant messages from a
//! [`SessionSource`], and turns the three stream methods into mux frames.

use std::sync::Arc;

use async_trait::async_trait;
use dsh_read_aloud::{
    Config, FrameStream, ReadAloudError, ReadAloudService, ReadingTarget, RemoteError,
    ReplyProvider, SampleRequest, SegmentRequest,
};
use dsh_read_aloud::{ReplyError, ReplyLog, StoredEvent, StoredReply, find_reply, reply_at};
use dsh_session::SessionEvent;
use dsh_text_to_speech::TextToSpeech;
use futures::StreamExt;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure, assert_arguments, decode_payload};
use crate::sessions::SessionSource;

/// The `readAloud` namespace methods this host implements.
pub const READ_ALOUD_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "readAloud/follow",
        parameters: &[],
        required: &[],
        stream: true,
    },
    MethodSpec {
        endpoint: "readAloud/configure",
        parameters: &["selection"],
        required: &["selection"],
        stream: false,
    },
    MethodSpec {
        endpoint: "readAloud/plan",
        parameters: &["target"],
        required: &["target"],
        stream: false,
    },
    MethodSpec {
        endpoint: "readAloud/synthesize",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
    MethodSpec {
        endpoint: "readAloud/sample",
        parameters: &["request"],
        required: &["request"],
        stream: true,
    },
];

/// Finalized assistant messages read from one Session source.
pub struct SessionReplies {
    source: Arc<dyn SessionSource>,
}

impl std::fmt::Debug for SessionReplies {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionReplies")
            .finish_non_exhaustive()
    }
}

impl SessionReplies {
    /// Read replies from the host's Session source.
    #[must_use]
    pub fn new(source: Arc<dyn SessionSource>) -> Self {
        Self { source }
    }

    fn log(&self, session_id: &str) -> Result<EventLog, ReplyError> {
        self.source
            .flush(session_id)
            .map_err(|failure| ReplyError(failure.message))?;
        let artifact = self
            .source
            .artifact(session_id)
            .map_err(|failure| ReplyError(failure.message))?;
        Ok(EventLog(artifact.events.iter().map(stored_event).collect()))
    }
}

#[async_trait]
impl ReplyProvider for SessionReplies {
    async fn find(
        &self,
        target: &ReadingTarget,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<StoredReply>, ReplyError> {
        let log = self.log(&target.session_id)?;
        let length = log.0.len();
        find_reply(&log, &target.message_id, Some(length), cancellation).await
    }

    async fn at(
        &self,
        target: &ReadingTarget,
        seq: u64,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<StoredReply>, ReplyError> {
        let log = self.log(&target.session_id)?;
        reply_at(&log, &target.message_id, seq, cancellation).await
    }
}

struct EventLog(Vec<StoredEvent>);

#[async_trait]
impl ReplyLog for EventLog {
    async fn read(
        &self,
        offset: usize,
        length: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<StoredEvent>, ReplyError> {
        if cancellation.is_some_and(CancellationToken::is_cancelled) {
            return Err(ReplyError("read-aloud: the caller cancelled".to_owned()));
        }
        let start = offset.min(self.0.len());
        let end = start.saturating_add(length).min(self.0.len());
        Ok(self.0[start..end].to_vec())
    }
}

fn stored_event(event: &SessionEvent) -> StoredEvent {
    if event.event_type != "assistant/message" {
        return StoredEvent::Other;
    }
    let Some(message) = event.data.get("message") else {
        return StoredEvent::Other;
    };
    let Some(message_id) = message.get("id").and_then(Value::as_str) else {
        return StoredEvent::Other;
    };
    let text = message
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| {
                    if block.get("type").and_then(Value::as_str) == Some("text") {
                        block.get("text").and_then(Value::as_str).map(str::to_owned)
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    StoredEvent::Assistant {
        message_id: message_id.to_owned(),
        text,
    }
}

/// The mounted `readAloud` namespace.
#[derive(Clone)]
pub struct ReadAloudApi {
    service: Option<Arc<ReadAloudService>>,
}

impl std::fmt::Debug for ReadAloudApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReadAloudApi")
            .field("mounted", &self.service.is_some())
            .finish()
    }
}

impl ReadAloudApi {
    /// A deployment that mounts no read-aloud controller.
    #[must_use]
    pub fn unavailable() -> Self {
        Self { service: None }
    }

    /// Mount the controller over one synthesis registry and Session source.
    #[must_use]
    pub fn new(service: Arc<ReadAloudService>) -> Self {
        Self {
            service: Some(service),
        }
    }

    /// Compose the controller from the host's registry and Session source.
    ///
    /// # Errors
    ///
    /// The pacing configuration is out of range.
    pub fn with_source(
        speech: Arc<TextToSpeech>,
        source: Arc<dyn SessionSource>,
        config: Config,
    ) -> Result<Self, RemoteError> {
        let replies = Arc::new(SessionReplies::new(source));
        let service = Arc::new(ReadAloudService::new(speech, replies, config)?);
        Ok(Self::new(service))
    }

    /// Whether a controller is mounted.
    #[must_use]
    pub fn mounted(&self) -> bool {
        self.service.is_some()
    }

    /// Dispatch one unary `readAloud` method (`configure`, `plan`).
    ///
    /// # Errors
    ///
    /// The controller's coded refusal, a storage failure, or the not-mounted
    /// diagnostic.
    pub async fn call(
        &self,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let Some(service) = &self.service else {
            return Err(unavailable(endpoint));
        };
        match endpoint {
            "readAloud/configure" => {
                let selection = decode(endpoint, args, "selection")?;
                service
                    .configure(&selection)
                    .map_err(|error| remote_failure(endpoint, error))?;
                Ok(Value::Null)
            }
            "readAloud/plan" => {
                let target = decode(endpoint, args, "target")?;
                let plan = service
                    .plan(&target, None)
                    .await
                    .map_err(|error| read_aloud_failure(endpoint, error))?;
                serde_json::to_value(plan).map_err(|error| {
                    RpcFailure::new("gateway/internal", error.to_string(), json!({}))
                })
            }
            other => Err(unavailable(other)),
        }
    }

    /// Start one stream method and return the token that cancels it.
    ///
    /// The immediate frames are written to `sender`; later frames are produced
    /// by a task that ends with `end` or `error`, exactly like the mux.
    ///
    /// # Errors
    ///
    /// A malformed open payload, the not-mounted diagnostic, or a controller
    /// refusal raised before the stream starts.
    pub fn open(
        &self,
        endpoint: &str,
        payload: Option<&Value>,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> Result<CancellationToken, RpcFailure> {
        let spec = READ_ALOUD_METHODS
            .iter()
            .find(|spec| spec.endpoint == endpoint)
            .ok_or_else(|| unavailable(endpoint))?;
        if !spec.stream {
            return Err(RpcFailure::gateway(
                "gateway/signature-invalid",
                endpoint,
                "unary Remote methods cannot be opened through the stream carrier",
            ));
        }
        let Some(service) = self.service.clone() else {
            return Err(unavailable(endpoint));
        };
        let args = decode_payload(payload)?;
        assert_arguments(spec, &args)?;
        let cancellation = CancellationToken::new();
        match endpoint {
            "readAloud/follow" => {
                let sender = sender.clone();
                let stream_id = stream_id.to_owned();
                let token = cancellation.clone();
                tokio::spawn(async move {
                    let mut stream = service.follow(token);
                    while let Some(status) = stream.next().await {
                        if send_item(&sender, &stream_id, to_value(status)).is_err() {
                            return;
                        }
                    }
                    send_end(&sender, &stream_id);
                });
            }
            "readAloud/synthesize" => {
                let request: SegmentRequest = decode(endpoint, &args, "request")?;
                let sender = sender.clone();
                let stream_id = stream_id.to_owned();
                let token = cancellation.clone();
                let endpoint = endpoint.to_owned();
                tokio::spawn(async move {
                    let caller = token.clone();
                    match service.synthesize(&request, caller, Some(&token)).await {
                        Ok(frames) => pump(frames, &sender, &stream_id).await,
                        Err(error) => {
                            send_error(&sender, &stream_id, read_aloud_failure(&endpoint, error));
                        }
                    }
                });
            }
            "readAloud/sample" => {
                let request: SampleRequest = decode(endpoint, &args, "request")?;
                let frames = service
                    .sample(&request, cancellation.clone())
                    .map_err(|error| remote_failure(endpoint, error))?;
                let sender = sender.clone();
                let stream_id = stream_id.to_owned();
                tokio::spawn(async move {
                    pump(frames, &sender, &stream_id).await;
                });
            }
            other => return Err(unavailable(other)),
        }
        Ok(cancellation)
    }
}

fn decode<T>(endpoint: &str, args: &Map<String, Value>, field: &str) -> Result<T, RpcFailure>
where
    T: serde::de::DeserializeOwned,
{
    let Some(value) = args.get(field) else {
        return Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            endpoint,
            &format!("args field {} must be an object", crate::rpc::quoted(field)),
        ));
    };
    serde_json::from_value(value.clone()).map_err(|error| {
        RpcFailure::gateway(
            "gateway/arguments-invalid",
            endpoint,
            &format!(
                "args field {} is malformed: {error}",
                crate::rpc::quoted(field)
            ),
        )
    })
}

async fn pump(mut frames: FrameStream, sender: &mpsc::UnboundedSender<Value>, stream_id: &str) {
    while let Some(item) = frames.next().await {
        match item {
            Ok(frame) => {
                if send_item(sender, stream_id, to_value(frame)).is_err() {
                    return;
                }
            }
            Err(error) => {
                send_error(
                    sender,
                    stream_id,
                    remote_failure("readAloud/synthesize", error),
                );
                return;
            }
        }
    }
    send_end(sender, stream_id);
}

fn to_value<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn send_item(
    sender: &mpsc::UnboundedSender<Value>,
    stream_id: &str,
    value: Value,
) -> Result<(), ()> {
    sender
        .send(json!({ "type": "item", "streamId": stream_id, "value": value }))
        .map_err(|_| ())
}

fn send_end(sender: &mpsc::UnboundedSender<Value>, stream_id: &str) {
    let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
}

fn send_error(sender: &mpsc::UnboundedSender<Value>, stream_id: &str, failure: RpcFailure) {
    let _ = sender.send(json!({
        "type": "error",
        "streamId": stream_id,
        "error": failure.to_wire(),
    }));
}

fn unavailable(endpoint: &str) -> RpcFailure {
    RpcFailure::gateway(
        "gateway/invocation-unavailable",
        endpoint,
        "no active Remote method exports this endpoint",
    )
}

fn remote_failure(_endpoint: &str, error: dsh_read_aloud::RemoteError) -> RpcFailure {
    RpcFailure::new(error.code, error.message, error.details)
}

fn read_aloud_failure(endpoint: &str, error: ReadAloudError) -> RpcFailure {
    match error {
        ReadAloudError::Remote(error) => remote_failure(endpoint, error),
        ReadAloudError::Reply(error) => {
            RpcFailure::new("gateway/internal", error.0, json!({ "endpoint": endpoint }))
        }
    }
}
