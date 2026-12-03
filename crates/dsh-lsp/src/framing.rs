//! LSP base-protocol framing: `Content-Length`-delimited JSON-RPC over a byte
//! stream.
//!
//! Ports `packages/lsp/lsp-stdio/src/framing.ts`. The decoder buffers incoming
//! bytes, bounds the header block and each body, ignores headers other than
//! `Content-Length`, and yields one parsed JSON value per complete frame.

use crate::error::LspError;
use serde_json::Value;

/// Cap on the header section, so a server that never sends the separator cannot
/// grow the buffer forever.
pub const MAX_HEADER_BYTES: usize = 1 << 16;

const HEADER_SEPARATOR: &[u8] = b"\r\n\r\n";

/// Encode one JSON-RPC message as a framed LSP buffer.
#[must_use]
pub fn encode_message(message: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(message).unwrap_or_else(|_| b"null".to_vec());
    let mut framed = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    framed.extend_from_slice(&body);
    framed
}

/// A streaming decoder for `Content-Length`-framed JSON-RPC.
#[derive(Debug)]
pub struct MessageDecoder {
    buffer: Vec<u8>,
    max_message_bytes: usize,
}

impl MessageDecoder {
    /// Build a decoder that rejects a frame body larger than `max_message_bytes`.
    #[must_use]
    pub fn new(max_message_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_message_bytes,
        }
    }

    /// Append one chunk and return every message body that is now complete.
    ///
    /// # Errors
    ///
    /// `LSP_PROTOCOL_ERROR` for a malformed header or body, or
    /// `LSP_MESSAGE_TOO_LARGE` when a body exceeds the limit.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Value>, LspError> {
        self.buffer.extend_from_slice(chunk);
        let mut messages = Vec::new();
        while let Some(message) = self.next()? {
            messages.push(message);
        }
        Ok(messages)
    }

    fn next(&mut self) -> Result<Option<Value>, LspError> {
        let Some(separator) = find_separator(&self.buffer) else {
            if self.buffer.len() > MAX_HEADER_BYTES {
                return Err(LspError::protocol(format!(
                    "LSP header exceeded {MAX_HEADER_BYTES} bytes without a terminator"
                )));
            }
            return Ok(None);
        };
        if separator > MAX_HEADER_BYTES {
            return Err(LspError::protocol(format!(
                "LSP header exceeded {MAX_HEADER_BYTES} bytes"
            )));
        }
        let header = String::from_utf8_lossy(&self.buffer[..separator]);
        let content_length = parse_content_length(&header)?;
        if content_length > self.max_message_bytes {
            return Err(LspError::too_large(format!(
                "LSP message length {content_length} exceeds the {}-byte limit",
                self.max_message_bytes
            )));
        }
        let body_start = separator + HEADER_SEPARATOR.len();
        let body_end = body_start.saturating_add(content_length);
        if self.buffer.len() < body_end {
            return Ok(None);
        }
        let body = self.buffer[body_start..body_end].to_vec();
        self.buffer.drain(..body_end);
        let message = serde_json::from_slice(&body).map_err(|error| {
            LspError::protocol(format!("LSP message body was not valid JSON: {error}"))
        })?;
        Ok(Some(message))
    }
}

fn find_separator(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(HEADER_SEPARATOR.len())
        .position(|window| window == HEADER_SEPARATOR)
}

fn parse_content_length(header: &str) -> Result<usize, LspError> {
    for line in header.split("\r\n") {
        let Some(colon) = line.find(':') else {
            continue;
        };
        if !line[..colon].trim().eq_ignore_ascii_case("content-length") {
            continue;
        }
        let value = line[colon + 1..].trim();
        let Some(length) = javascript_number(value) else {
            return Err(LspError::protocol(format!(
                "invalid Content-Length header: {}",
                quote(line)
            )));
        };
        if length < 0.0 || length.fract() != 0.0 || length > usize::MAX as f64 {
            return Err(LspError::protocol(format!(
                "invalid Content-Length header: {}",
                quote(line)
            )));
        }
        return Ok(length as usize);
    }
    Err(LspError::protocol(format!(
        "LSP header block missing Content-Length: {}",
        quote(header)
    )))
}

/// `Number(value)`'s acceptance for the values a header can carry.
fn javascript_number(value: &str) -> Option<f64> {
    if value.is_empty() {
        return Some(0.0);
    }
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        return u64::from_str_radix(hex, 16)
            .ok()
            .map(|number| number as f64);
    }
    value.parse::<f64>().ok()
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}
