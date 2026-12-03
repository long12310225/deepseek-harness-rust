//! One inference call to a started worker over loopback HTTP.
//!
//! Ports `SenseVoiceWorker.execute`: a bounded POST with the language hint and
//! bearer token, a whole-call inference deadline fused with caller
//! cancellation, and the bounded transcript reader.

use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::protocol::{Transcript, TranscriptError};
use crate::transport::read_transcript;

/// Default inference deadline (`inferenceTimeoutMs`).
pub const DEFAULT_INFERENCE_TIMEOUT: Duration = Duration::from_secs(120);
/// Default transcript body bound (`maxResponseBytes`, 128 KiB).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 128 * 1024;

/// Inference call bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InferenceSettings {
    /// Deadline for the whole request, including reading the body.
    pub timeout: Duration,
    /// Most response bytes retained.
    pub max_response_bytes: usize,
}

impl Default for InferenceSettings {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_INFERENCE_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

/// Why one inference call did not return a transcript.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InferenceError {
    /// The caller withdrew the call.
    #[error("Speech inference was cancelled")]
    Cancelled,
    /// The whole-call deadline elapsed.
    #[error("SPEECH_INFERENCE_TIMEOUT after {}ms", .millis)]
    Timeout {
        /// The configured deadline.
        millis: u64,
    },
    /// The request could not be sent or its body could not be read.
    #[error("{0}")]
    Transport(String),
    /// The worker answered with a protocol refusal or a malformed transcript.
    #[error("{0}")]
    Transcript(TranscriptError),
}

/// Send one recording to the started worker and read its transcript.
///
/// # Errors
///
/// The caller's cancellation, the inference deadline, a transport failure, or
/// the worker's marked refusal or malformed answer.
pub async fn transcribe_http(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    audio: &[u8],
    language: &str,
    settings: &InferenceSettings,
    cancellation: &CancellationToken,
) -> Result<Transcript, InferenceError> {
    let deadline = Instant::now() + settings.timeout;
    let request = client
        .post(format!("{}/transcribe", base_url.trim_end_matches('/')))
        .query(&[("language", language)])
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "audio/wav")
        .body(audio.to_vec())
        .send();
    let response = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(InferenceError::Cancelled),
        () = tokio::time::sleep_until(deadline) => return Err(timeout(settings)),
        response = request => response.map_err(|error| InferenceError::Transport(error.to_string()))?,
    };
    let reading = read_transcript(response, settings.max_response_bytes);
    tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(InferenceError::Cancelled),
        () = tokio::time::sleep_until(deadline) => Err(timeout(settings)),
        transcript = reading => transcript.map_err(InferenceError::Transcript),
    }
}

fn timeout(settings: &InferenceSettings) -> InferenceError {
    InferenceError::Timeout {
        millis: u64::try_from(settings.timeout.as_millis()).unwrap_or(u64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{Request, Response, StatusCode};
    use serde_json::{Value, json};

    #[derive(Clone)]
    struct Fixture {
        mode: String,
        hits: Arc<Mutex<Seen>>,
    }

    #[derive(Default)]
    struct Seen {
        count: usize,
        path: String,
        query: String,
        authorization: String,
        content_type: String,
        body: Vec<u8>,
    }

    async fn handle(State(fixture): State<Fixture>, request: Request<Body>) -> Response<Body> {
        let path = request.uri().path().to_owned();
        let query = request.uri().query().unwrap_or_default().to_owned();
        let authorization = request
            .headers()
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let content_type = request
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = axum::body::to_bytes(request.into_body(), usize::MAX)
            .await
            .unwrap_or_default()
            .to_vec();
        {
            let mut seen = fixture.hits.lock().expect("seen");
            seen.count += 1;
            seen.path = path;
            seen.query = query;
            seen.authorization = authorization;
            seen.content_type = content_type.clone();
            seen.body = body;
        }
        match fixture.mode.as_str() {
            "ok" => reply(
                StatusCode::OK,
                json!({"text": "hello", "audioSeconds": 1.5, "inferenceSeconds": 0.25}),
            ),
            "refuse" => reply(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid speech WAV", "code": "invalid-input"}),
            ),
            "fail" => reply(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "model broke"}),
            ),
            _ => {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                reply(StatusCode::OK, json!({}))
            }
        }
    }

    fn reply(status: StatusCode, value: Value) -> Response<Body> {
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .expect("response")
    }

    async fn server(mode: &str) -> (String, Arc<Mutex<Seen>>, tokio::task::JoinHandle<()>) {
        let hits = Arc::new(Mutex::new(Seen::default()));
        let fixture = Fixture {
            mode: mode.to_owned(),
            hits: Arc::clone(&hits),
        };
        let app = Router::new().fallback(handle).with_state(fixture);
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("listener");
        let addr = listener.local_addr().expect("address");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), hits, task)
    }

    fn settings() -> InferenceSettings {
        InferenceSettings {
            timeout: Duration::from_secs(5),
            max_response_bytes: 1_024,
        }
    }

    #[tokio::test]
    async fn sends_the_language_token_and_recording() {
        let (base, hits, task) = server("ok").await;
        let transcript = transcribe_http(
            &reqwest::Client::new(),
            &base,
            "secret",
            b"wave",
            "zh",
            &settings(),
            &CancellationToken::new(),
        )
        .await
        .expect("transcript");
        assert_eq!(transcript.text, "hello");
        let seen = hits.lock().expect("seen");
        assert_eq!(seen.count, 1);
        assert_eq!(seen.path, "/transcribe");
        assert_eq!(seen.query, "language=zh");
        assert_eq!(seen.authorization, "Bearer secret");
        assert_eq!(seen.content_type, "audio/wav");
        assert_eq!(seen.body, b"wave");
        task.abort();
    }

    #[tokio::test]
    async fn classifies_a_refusal_and_a_worker_failure() {
        let (base, _hits, task) = server("refuse").await;
        let error = transcribe_http(
            &reqwest::Client::new(),
            &base,
            "secret",
            b"wave",
            "auto",
            &settings(),
            &CancellationToken::new(),
        )
        .await
        .expect_err("refused");
        assert_eq!(
            error,
            InferenceError::Transcript(TranscriptError::Input("Invalid speech WAV".to_owned()))
        );
        task.abort();

        let (base, _hits, task) = server("fail").await;
        let error = transcribe_http(
            &reqwest::Client::new(),
            &base,
            "secret",
            b"wave",
            "auto",
            &settings(),
            &CancellationToken::new(),
        )
        .await
        .expect_err("failed");
        assert_eq!(
            error,
            InferenceError::Transcript(TranscriptError::Worker("model broke".to_owned()))
        );
        task.abort();
    }

    #[tokio::test]
    async fn times_out_the_whole_call() {
        let (base, _hits, task) = server("stall").await;
        let mut settings = settings();
        settings.timeout = Duration::from_millis(40);
        let error = transcribe_http(
            &reqwest::Client::new(),
            &base,
            "secret",
            b"wave",
            "auto",
            &settings,
            &CancellationToken::new(),
        )
        .await
        .expect_err("timeout");
        assert_eq!(error, InferenceError::Timeout { millis: 40 });
        task.abort();
    }

    #[tokio::test]
    async fn cancels_without_a_request() {
        let (base, hits, task) = server("ok").await;
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let error = transcribe_http(
            &reqwest::Client::new(),
            &base,
            "secret",
            b"wave",
            "auto",
            &settings(),
            &cancellation,
        )
        .await
        .expect_err("cancelled");
        assert_eq!(error, InferenceError::Cancelled);
        assert_eq!(hits.lock().expect("seen").count, 0);
        task.abort();
    }
}
