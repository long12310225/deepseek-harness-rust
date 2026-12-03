//! Validate browser PCM WAV headers before retaining or forwarding audio.
//!
//! Ports `packages/experimental/speech-to-text/src/wave.ts`.

/// A refused WAV recording.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum WaveError {
    /// The header is not the canonical 16 kHz mono PCM16 shape or is inconsistent.
    #[error("Audio must be a canonical 16 kHz mono PCM16 WAV recording")]
    NotCanonical,
    /// The recording exceeds the caller's duration limit.
    #[error("Audio exceeds {0} seconds")]
    TooLong(f64),
}

/// Read a canonical 16 kHz mono PCM16 WAV recording.
///
/// # Errors
///
/// [`WaveError`] for a malformed header, inconsistent lengths, or a duration
/// beyond `max_duration_seconds`.
pub fn validate_wave(audio: &[u8], max_duration_seconds: f64) -> Result<f64, WaveError> {
    if audio.len() < 46
        || &audio[0..4] != b"RIFF"
        || &audio[8..12] != b"WAVE"
        || &audio[12..16] != b"fmt "
        || u32_at(audio, 16) != Some(16)
        || u16_at(audio, 20) != Some(1)
        || u16_at(audio, 22) != Some(1)
        || u32_at(audio, 24) != Some(16_000)
        || u32_at(audio, 28) != Some(32_000)
        || u16_at(audio, 32) != Some(2)
        || u16_at(audio, 34) != Some(16)
        || &audio[36..40] != b"data"
        || u32_at(audio, 4) != Some(audio.len() as u32 - 8)
        || u32_at(audio, 40) != Some(audio.len() as u32 - 44)
        || !(audio.len() - 44).is_multiple_of(2)
    {
        return Err(WaveError::NotCanonical);
    }
    let seconds = (audio.len() - 44) as f64 / 32_000.0;
    if seconds > max_duration_seconds {
        return Err(WaveError::TooLong(max_duration_seconds));
    }
    Ok(seconds)
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}
