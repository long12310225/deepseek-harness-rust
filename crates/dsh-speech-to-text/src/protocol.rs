//! Private worker readiness and response parsing.
//!
//! Ports the wire-shape half of `recognizer.ts` (`readReady`/`readTranscript`):
//! a one-line readiness frame carrying the loopback port, and the transcript
//! body with bounded bytes and marked input failures.

use serde::Serialize;
use serde_json::Value;

/// A malformed readiness frame.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ProtocolError(pub String);

/// A complete transcript.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    /// Recognized text.
    pub text: String,
    /// Duration of the recording in seconds.
    pub audio_seconds: f64,
    /// Inference duration in seconds.
    pub inference_seconds: f64,
}

/// A refused transcript response.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TranscriptError {
    /// The worker rejected the recording (400/413 with `invalid-input`).
    #[error("{0}")]
    Input(String),
    /// Any other worker or wire failure.
    #[error("{0}")]
    Worker(String),
}

/// Parse one readiness line.
///
/// # Errors
///
/// [`ProtocolError`] for an oversized, malformed, non-integer, or out-of-range
/// port, or extra members.
pub fn parse_ready_line(line: &str, max_bytes: usize) -> Result<u16, ProtocolError> {
    let line = line.trim_end_matches('\r');
    if line.len() > max_bytes {
        return Err(ProtocolError(
            "Speech worker readiness frame exceeds the byte limit".to_owned(),
        ));
    }
    let value: Value = serde_json::from_str(line)
        .map_err(|_| ProtocolError("Speech worker readiness frame is not valid JSON".to_owned()))?;
    let Some(object) = value.as_object() else {
        return Err(ProtocolError(
            "Speech worker readiness frame must be an object".to_owned(),
        ));
    };
    if object.len() != 1 || !object.contains_key("port") {
        return Err(ProtocolError(
            "Speech worker readiness frame must carry only a port".to_owned(),
        ));
    }
    let Some(port) = object.get("port").and_then(Value::as_u64) else {
        return Err(ProtocolError(
            "Speech worker readiness port must be an integer".to_owned(),
        ));
    };
    if !(1..=65535).contains(&port) {
        return Err(ProtocolError(
            "Speech worker readiness port is out of range".to_owned(),
        ));
    }
    Ok(port as u16)
}

/// Parse a transcript response body.
///
/// # Errors
///
/// [`TranscriptError::Input`] for a marked 400/413 rejection, and
/// [`TranscriptError::Worker`] for an empty, oversized, unparsable, or
/// structurally invalid body.
pub fn parse_transcript_body(
    body: &[u8],
    max_bytes: usize,
    status: u16,
) -> Result<Transcript, TranscriptError> {
    if body.is_empty() {
        return Err(TranscriptError::Worker(
            "Speech worker returned no response".to_owned(),
        ));
    }
    if body.len() > max_bytes {
        return Err(TranscriptError::Worker(
            "Speech transcript exceeds the byte limit".to_owned(),
        ));
    }
    let value: Value = serde_json::from_slice(body).map_err(|_| {
        TranscriptError::Worker("Speech worker response is not valid JSON".to_owned())
    })?;
    let Some(object) = value.as_object() else {
        return Err(TranscriptError::Worker(
            "Speech worker response must be an object".to_owned(),
        ));
    };
    if let Some(error) = object.get("error") {
        let message = error
            .as_str()
            .unwrap_or("Speech worker rejected the request")
            .to_owned();
        let input = matches!(status, 400 | 413)
            && object.get("code").and_then(Value::as_str) == Some("invalid-input");
        return Err(if input {
            TranscriptError::Input(message)
        } else {
            TranscriptError::Worker(message)
        });
    }
    let text = object
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| TranscriptError::Worker("Speech transcript has no text".to_owned()))?;
    let audio_seconds = seconds(object.get("audioSeconds"), "audioSeconds")?;
    let inference_seconds = seconds(object.get("inferenceSeconds"), "inferenceSeconds")?;
    Ok(Transcript {
        text: text.to_owned(),
        audio_seconds,
        inference_seconds,
    })
}

fn seconds(value: Option<&Value>, field: &str) -> Result<f64, TranscriptError> {
    let Some(seconds) = value.and_then(Value::as_f64) else {
        return Err(TranscriptError::Worker(format!(
            "Speech transcript {field} must be a number"
        )));
    };
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(TranscriptError::Worker(format!(
            "Speech transcript {field} must be non-negative"
        )));
    }
    Ok(seconds)
}
