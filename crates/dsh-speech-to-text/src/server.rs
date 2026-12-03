//! Authenticated loopback transport for one serial native recognizer.
//!
//! Ports `packages/experimental/speech-to-text-sensevoice/src/process-server.ts`.
//! The worker binds an ephemeral loopback listener after loading its model and
//! accepts one recognized recording per authenticated `POST /transcribe`.

use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::input::SpeechInputError;
use crate::protocol::Transcript;

/// Smallest accepted recording: a 44-byte WAV header and one sample.
pub const MIN_AUDIO_BYTES: u64 = 46;

/// Why the process could not perform one transcription.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TranscribeError {
    /// The recording was refused before or during inference.
    #[error("{0}")]
    Input(#[from] SpeechInputError),
    /// Any other inference failure.
    #[error("{0}")]
    Failed(String),
}

/// Synchronous inference owned by the worker process.
pub type Transcriber =
    Arc<dyn Fn(&[u8], &str) -> Result<Transcript, TranscribeError> + Send + Sync>;

struct ServerState {
    expected: String,
    max_audio_bytes: u64,
    transcribe: Transcriber,
}

/// A running loopback recognition listener.
pub struct RecognitionServer {
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for RecognitionServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecognitionServer")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl RecognitionServer {
    /// The dynamically assigned loopback port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Stop the listener.
    pub fn shutdown(self) {
        self.task.abort();
    }
}

impl Drop for RecognitionServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Bind an ephemeral loopback listener; model loading completes before
/// readiness is published.
///
/// # Errors
///
/// The listener cannot bind to `127.0.0.1`.
pub async fn start_recognition_server(
    token: &str,
    max_audio_bytes: u64,
    transcribe: Transcriber,
) -> std::io::Result<RecognitionServer> {
    let state = Arc::new(ServerState {
        expected: format!("Bearer {token}"),
        max_audio_bytes,
        transcribe,
    });
    let app = Router::new()
        .fallback(handle)
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(RecognitionServer { port, task })
}

async fn handle(State(state): State<Arc<ServerState>>, request: Request<Body>) -> Response {
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !constant_time_eq(authorization.as_bytes(), state.expected.as_bytes()) {
        return reply(StatusCode::UNAUTHORIZED, json!({"error": "Unauthorized"}));
    }
    if request.method() != axum::http::Method::POST || request.uri().path() != "/transcribe" {
        return reply(StatusCode::NOT_FOUND, json!({"error": "Unknown endpoint"}));
    }
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let Some(declared) = declared else {
        return invalid_size();
    };
    if !(MIN_AUDIO_BYTES..=state.max_audio_bytes).contains(&declared) {
        return invalid_size();
    }
    let language = language_of(request.uri().query().unwrap_or_default());
    let body = match axum::body::to_bytes(
        request.into_body(),
        usize::try_from(state.max_audio_bytes).unwrap_or(usize::MAX),
    )
    .await
    {
        Ok(body) => body,
        Err(_) => return invalid_size(),
    };
    let transcribe = Arc::clone(&state.transcribe);
    let audio = body.to_vec();
    let outcome = tokio::task::spawn_blocking(move || transcribe(&audio, &language))
        .await
        .unwrap_or_else(|_| Err(TranscribeError::Failed("Speech worker panicked".to_owned())));
    match outcome {
        Ok(transcript) => reply(StatusCode::OK, json!(transcript)),
        Err(TranscribeError::Input(error)) => reply(
            StatusCode::BAD_REQUEST,
            json!({"error": error.0, "code": "invalid-input"}),
        ),
        Err(TranscribeError::Failed(message)) => {
            reply(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": message}))
        }
    }
}

fn invalid_size() -> Response {
    reply(
        StatusCode::PAYLOAD_TOO_LARGE,
        json!({"error": "Invalid speech audio size", "code": "invalid-input"}),
    )
}

fn reply(status: StatusCode, value: Value) -> Response {
    (status, axum::Json(value)).into_response()
}

fn language_of(query: &str) -> String {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == "language")
        .map_or_else(|| "auto".to_owned(), |(_, value)| value.into_owned())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (first, second) in left.iter().zip(right) {
        difference |= first ^ second;
    }
    difference == 0
}
