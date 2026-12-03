//! One HTTP request to the DeepSeek speech synthesis API and the
//! classification of its response head.
//!
//! Port of `packages/experimental/text-to-speech-deepseek/src/request.ts`.
//! Raw 24 kHz signed 16-bit little-endian PCM is requested; diagnostics carry
//! the status and the service's message, never credentials or spoken text.

use std::collections::BTreeMap;
use std::pin::Pin;

use dsh_account::signal::RevocationSignal;
use dsh_text_to_speech::SynthesisFailureCode;
use futures::{Stream, StreamExt};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use tokio_util::sync::CancellationToken;

/// Most bytes of an error body that are read; a larger body is reported by its
/// status alone.
pub const ERROR_BODY_LIMIT: usize = 16 * 1024;
/// Longest service message kept in a diagnostic, in UTF-16 code units.
pub const MESSAGE_LIMIT: usize = 200;

/// Text, voice, endpoint, and authentication headers of one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisCall {
    /// Absolute API URL.
    pub endpoint: String,
    /// Request headers carrying the credential.
    pub headers: BTreeMap<String, String>,
    /// Text to speak.
    pub text: String,
    /// One of the provider's voices.
    pub voice: String,
}

/// Audio bytes in delivery order; a read failure is the transport error that
/// ended the body.
pub type AudioBody = Pin<Box<dyn Stream<Item = Result<Vec<u8>, TransportError>> + Send>>;

/// Classified response head.
pub enum Opened {
    /// A successful raw PCM body.
    Audio {
        /// Streamed audio.
        body: AudioBody,
    },
    /// The destination rejected the credential.
    CredentialsRejected {
        /// Status diagnostic; never contains the credential.
        diagnostic: String,
    },
    /// A documented or generic failure status.
    Failed {
        /// Failure class.
        code: SynthesisFailureCode,
        /// Status and optional service message.
        diagnostic: String,
    },
}

/// A request that could not reach a classified response head.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct TransportError {
    /// Diagnostic text.
    pub message: String,
}

impl TransportError {
    /// Build one transport failure.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl From<reqwest::Error> for TransportError {
    fn from(error: reqwest::Error) -> Self {
        Self::new(describe_transport(&error))
    }
}

/// Failure classes of the documented error statuses; any other status is
/// `service-error`.
#[must_use]
pub fn status_failure(status: u16) -> SynthesisFailureCode {
    match status {
        400 | 413 => SynthesisFailureCode::TextRejected,
        402 => SynthesisFailureCode::QuotaExceeded,
        404 => SynthesisFailureCode::ServiceUnavailable,
        408 | 504 => SynthesisFailureCode::Timeout,
        429 | 503 => SynthesisFailureCode::RateLimited,
        _ => SynthesisFailureCode::ServiceError,
    }
}

/// Send the request and classify the response head.
///
/// A JSON body under status 200 is an error report, not audio. Transport
/// failures and cancellation reject with [`TransportError`]; the caller
/// classifies them.
///
/// # Errors
///
/// A transport failure or the caller's cancellation.
pub async fn open_synthesis(
    client: &reqwest::Client,
    call: &SynthesisCall,
    cancellation: &CancellationToken,
    revoked: Option<&RevocationSignal>,
) -> Result<Opened, TransportError> {
    let mut headers = HeaderMap::new();
    for (name, value) in &call.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_error| TransportError::new("invalid credential header name"))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_error| TransportError::new("invalid credential header value"))?;
        headers.insert(name, value);
    }
    let payload = serde_json::json!({
        "text": call.text,
        "voice_id": call.voice,
        "format": "pcm",
        "filter_markdown": false,
    });
    let send = client
        .post(&call.endpoint)
        .headers(headers)
        .json(&payload)
        .send();
    let response = tokio::select! {
        biased;
        () = stopped(cancellation, revoked) => {
            return Err(TransportError::new("request cancelled"));
        }
        result = send => result.map_err(TransportError::from)?,
    };
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(Opened::CredentialsRejected {
            diagnostic: "HTTP 401".to_owned(),
        });
    }
    if status.is_redirection() {
        return Err(TransportError::new(format!(
            "redirect not allowed (HTTP {})",
            status.as_u16()
        )));
    }
    let described = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("application/json"));
    if status == reqwest::StatusCode::OK && !described {
        let body = response.bytes_stream().map(|chunk| {
            chunk
                .map(|bytes| bytes.to_vec())
                .map_err(TransportError::from)
        });
        return Ok(Opened::Audio {
            body: Box::pin(body),
        });
    }
    let detail = service_message(response, cancellation, revoked).await?;
    let diagnostic = match detail {
        Some(detail) => format!("HTTP {}: {detail}", status.as_u16()),
        None => format!("HTTP {}", status.as_u16()),
    };
    Ok(Opened::Failed {
        code: status_failure(status.as_u16()),
        diagnostic,
    })
}

/// Read the service's error message from a bounded body; a gateway page or an
/// oversized body yields none.
async fn service_message(
    response: reqwest::Response,
    cancellation: &CancellationToken,
    revoked: Option<&RevocationSignal>,
) -> Result<Option<String>, TransportError> {
    let mut body = response.bytes_stream();
    let mut chunks = Vec::new();
    let mut total = 0usize;
    loop {
        let next = tokio::select! {
            biased;
            () = stopped(cancellation, revoked) => {
                return Err(TransportError::new("request cancelled"));
            }
            next = body.next() => next,
        };
        let Some(chunk) = next else {
            break;
        };
        let chunk = chunk.map_err(TransportError::from)?;
        total += chunk.len();
        if total > ERROR_BODY_LIMIT {
            return Ok(None);
        }
        chunks.extend_from_slice(&chunk);
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&chunks) else {
        return Ok(None);
    };
    let Some(message) = value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(|message| message.as_str())
    else {
        return Ok(None);
    };
    Ok(Some(truncate_utf16(message, MESSAGE_LIMIT)))
}

/// Keep at most `limit` UTF-16 code units, as JavaScript's `slice` does.
fn truncate_utf16(text: &str, limit: usize) -> String {
    if text.encode_utf16().count() <= limit {
        return text.to_owned();
    }
    String::from_utf16_lossy(&text.encode_utf16().take(limit).collect::<Vec<u16>>())
}

/// Resolve when the caller cancels or the credential owner withdraws access.
pub async fn stopped(cancellation: &CancellationToken, revoked: Option<&RevocationSignal>) {
    match revoked {
        None => cancellation.cancelled().await,
        Some(signal) => {
            tokio::select! {
                () = cancellation.cancelled() => {}
                () = signal.revoked() => {}
            }
        }
    }
}

/// Name a transport failure with its underlying cause, which the HTTP client
/// wraps.
#[must_use]
pub fn describe_transport(error: &(dyn std::error::Error + 'static)) -> String {
    match error.source() {
        Some(cause) => format!("{error} ({cause})"),
        None => error.to_string(),
    }
}
