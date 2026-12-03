//! SenseVoice language support and input failures that leave native inference
//! untouched.
//!
//! Ports `input.ts`.

use crate::wave::{WaveError, validate_wave};

/// Language hints accepted by provider metadata and native inference.
pub const LANGS: [&str; 6] = ["auto", "zh", "en", "yue", "ja", "ko"];

/// A request rejected before native inference; the loaded worker remains
/// reusable.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SpeechInputError(pub String);

/// Validate a recording before touching the native recognizer.
///
/// # Errors
///
/// [`SpeechInputError`] for an unsupported language, an oversized recording, or
/// an invalid WAV.
pub fn validate_input(
    audio: &[u8],
    language: &str,
    max_audio_bytes: usize,
) -> Result<f64, SpeechInputError> {
    if !LANGS.contains(&language) {
        return Err(SpeechInputError(
            "Unsupported SenseVoice language".to_owned(),
        ));
    }
    if audio.len() > max_audio_bytes {
        return Err(SpeechInputError(
            "Speech audio exceeds the worker byte limit".to_owned(),
        ));
    }
    validate_wave(audio, max_audio_bytes as f64 / 32_000.0)
        .map_err(|_error: WaveError| SpeechInputError("Invalid speech WAV".to_owned()))
}
