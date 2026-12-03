//! PCM helpers shared by the SenseVoice recognizer: canonical WAV decoding,
//! VAD frame iteration, first-segment onset restoration, and transcript joining.
//!
//! Ports the preprocessing inside `inference.ts`.

use crate::wave::WaveError;

/// Sample rate the runtime is pinned to.
pub const SAMPLE_RATE: usize = 16_000;

/// The VAD frame length in samples.
pub const WINDOW: usize = 512;

/// Decode the body of a canonical 16 kHz mono PCM16 WAV into normalized samples.
///
/// # Errors
///
/// [`WaveError`] when the recording is not the canonical shape.
pub fn wav_samples(audio: &[u8]) -> Result<Vec<f32>, WaveError> {
    if audio.len() < 44 || !(audio.len() - 44).is_multiple_of(2) {
        return Err(WaveError::NotCanonical);
    }
    Ok(audio[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|sample| f32::from(i16::from_le_bytes(*sample)) / 32_768.0)
        .collect())
}

/// Sample ranges of consecutive VAD frames; the last frame may be short.
#[must_use]
pub fn frame_offsets(length: usize, window: usize) -> Vec<(usize, usize)> {
    if window == 0 {
        return Vec::new();
    }
    (0..length)
        .step_by(window)
        .map(|offset| (offset, (offset + window).min(length)))
        .collect()
}

/// Restore the onset a cold VAD detector reports late by prepending recording
/// audio before the first segment.
#[must_use]
pub fn restore_onset(
    samples: &[f32],
    segment_start: usize,
    speech: &[f32],
    padding_samples: usize,
) -> Vec<f32> {
    let from = segment_start.saturating_sub(padding_samples);
    if from >= segment_start || from >= samples.len() {
        return speech.to_vec();
    }
    let start = segment_start.min(samples.len());
    let mut restored = Vec::with_capacity(start - from + speech.len());
    restored.extend_from_slice(&samples[from..start]);
    restored.extend_from_slice(speech);
    restored
}

/// Join non-empty trimmed segment transcripts with single spaces.
#[must_use]
pub fn join_transcripts<I, S>(texts: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    texts
        .into_iter()
        .map(|text| text.as_ref().trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned()
}
