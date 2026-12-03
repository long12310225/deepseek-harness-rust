//! Streaming transport around the private worker protocol.
//!
//! Ports the streaming half of `recognizer.ts`: read one bounded readiness
//! frame from the worker's stdout, and read one bounded HTTP transcript.

use futures::StreamExt;
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _};
use tokio_util::sync::CancellationToken;

use crate::protocol::{
    ProtocolError, Transcript, TranscriptError, parse_ready_line, parse_transcript_body,
};

/// Why readiness was not published.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReadinessError {
    /// The readiness frame exceeded its byte bound.
    #[error("Speech worker readiness exceeded its byte limit")]
    Exceeded,
    /// The frame was malformed.
    #[error("Invalid speech worker readiness: {0}")]
    Invalid(ProtocolError),
    /// The stream ended before a newline.
    #[error("Speech worker exited before readiness")]
    Exited,
    /// The caller withdrew the wait.
    #[error("Speech worker readiness was cancelled")]
    Cancelled,
}

/// Read one bounded readiness frame and return its loopback port.
///
/// # Errors
///
/// An oversized, malformed, or incomplete frame, a read failure, or the
/// caller's cancellation.
pub async fn read_ready<R>(
    stdout: &mut R,
    limit: usize,
    cancellation: &CancellationToken,
) -> Result<u16, ReadinessError>
where
    R: AsyncBufRead + Unpin,
{
    let mut frame = Vec::new();
    loop {
        let available = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(ReadinessError::Cancelled),
            available = stdout.fill_buf() => available
                .map_err(|error| ReadinessError::Invalid(ProtocolError(error.to_string())))?,
        };
        if available.is_empty() {
            return Err(ReadinessError::Exited);
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |index| index + 1);
        if frame.len() + take > limit {
            return Err(ReadinessError::Exceeded);
        }
        frame.extend_from_slice(&available[..take]);
        stdout.consume(take);
        if newline.is_some() {
            break;
        }
    }
    let line = std::str::from_utf8(&frame).map_err(|_error| {
        ReadinessError::Invalid(ProtocolError(
            "Speech worker readiness frame is not valid UTF-8".to_owned(),
        ))
    })?;
    parse_ready_line(line, limit).map_err(ReadinessError::Invalid)
}

/// Read one bounded transcript response.
///
/// The body is retained only up to `limit` bytes; a larger body fails the same
/// way as [`parse_transcript_body`]'s size check.
///
/// # Errors
///
/// The marked input refusal, a transport failure, or a malformed body.
pub async fn read_transcript(
    response: reqwest::Response,
    limit: usize,
) -> Result<Transcript, TranscriptError> {
    let status = response.status().as_u16();
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| TranscriptError::Worker(error.to_string()))?;
        body.extend_from_slice(&chunk);
        if body.len() > limit {
            break;
        }
    }
    parse_transcript_body(&body, limit, status)
}
