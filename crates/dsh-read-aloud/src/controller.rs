//! JSON-safe read-aloud inputs/results and the pure planning/validation rules of
//! the Remote controller.
//!
//! Ports the types and the non-I/O logic of `read-aloud/src/{types,index}.ts`.
//! TTS registry access, session-log reads, synthesis streaming, and the Typert
//! registration stay host-side.

use crate::segments::{SegmentRule, TextRange, segment_speech};
use crate::speech_text::speech_text;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Audio sent to the client in one frame, in milliseconds.
const FRAME_MS: f64 = 200.0;
/// Bytes per sample of 16-bit mono PCM.
const SAMPLE_BYTES: usize = 2;
/// The sentence `sample` speaks, by language.
const FALLBACK_SAMPLE: &str = "Hello, this is how read aloud sounds.";

/// Pacing of one reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    /// Estimated spoken length, in seconds, of the text one synthesis request
    /// carries.
    pub segment_seconds: f64,
    /// The client requests the next segment once this many seconds of received
    /// audio, or fewer, remain unplayed.
    pub dispatch_below_seconds: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            segment_seconds: 30.0,
            dispatch_below_seconds: 15.0,
        }
    }
}

impl Config {
    /// Validate the oracle's ranges.
    ///
    /// # Errors
    ///
    /// `readAloud/synthesis-failed` for an out-of-range value.
    pub fn validate(&self) -> Result<(), RemoteError> {
        for (name, value, low, high) in [
            ("segmentSeconds", self.segment_seconds, 5.0, 300.0),
            (
                "dispatchBelowSeconds",
                self.dispatch_below_seconds,
                1.0,
                300.0,
            ),
        ] {
            if !value.is_finite() || value < low || value > high {
                return Err(RemoteError::new(
                    "readAloud/synthesis-failed",
                    format!("{name} must be between {low} and {high}"),
                    json!({"reason": "configuration"}),
                ));
            }
        }
        Ok(())
    }
}

/// Whether a reading can start now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadAloudState {
    /// A provider is ready.
    Ready,
    /// Neither a DeepSeek account sign-in nor an API key is available.
    SignInRequired,
    /// The provider is not registered or its settings do not resolve.
    Unavailable,
}

/// Voices and audio rate of the configured provider.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SynthesisFacts {
    /// Voice ids in menu order; never empty.
    pub voices: Vec<String>,
    /// Voice a reading started now uses.
    pub voice: String,
    /// Samples per second of the 16-bit mono PCM.
    pub sample_rate: u32,
}

/// The current read-aloud status.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ReadAloudStatus {
    /// Readiness.
    pub state: ReadAloudState,
    /// Provider facts; absent while no provider is selected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synthesis: Option<SynthesisFacts>,
}

/// A provider's availability phase as the TTS registry reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Availability {
    /// `ready`, `unavailable`, or any other phase.
    pub phase: String,
}

/// The configured provider's facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisProviderView {
    /// Provider id.
    pub id: String,
    /// Voice ids.
    pub voices: Vec<String>,
    /// Selected voice.
    pub voice: String,
    /// Samples per second.
    pub sample_rate: u32,
    /// Largest text one request may carry.
    pub max_characters: usize,
    /// Availability phase.
    pub availability: Availability,
}

/// One snapshot of the synthesis registry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SynthesisSnapshot {
    /// Registered providers.
    pub providers: Vec<SynthesisProviderView>,
    /// Selected provider id.
    pub selected: Option<String>,
}

impl SynthesisSnapshot {
    /// The selected provider, when it is registered.
    #[must_use]
    pub fn selected_provider(&self) -> Option<&SynthesisProviderView> {
        let selected = self.selected.as_deref()?;
        self.providers
            .iter()
            .find(|provider| provider.id == selected)
    }
}

/// JSON-safe Remote error.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RemoteError {
    /// Stable code.
    pub code: &'static str,
    /// Message.
    pub message: String,
    /// Structured details.
    pub details: Value,
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl RemoteError {
    /// Build one error.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code,
            message: message.into(),
            details,
        }
    }
}

/// The saved voice preference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceSelection {
    /// One of the provider's voices.
    pub voice: String,
}

/// One audition of a voice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleRequest {
    /// Voice to hear.
    pub voice: String,
    /// Language of the Host's sample sentence.
    pub language: String,
}

/// One finalized assistant message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingTarget {
    /// Session identity.
    pub session_id: String,
    /// Message identity.
    pub message_id: String,
}

/// How to read one message.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingPlan {
    /// Session event sequence of the message.
    pub seq: u64,
    /// Segments in reading order.
    pub segments: Vec<TextRange>,
    /// The next segment is requested once this many milliseconds remain.
    pub dispatch_below_ms: u64,
    /// Samples per second.
    pub sample_rate: u32,
    /// Voice fixed when the plan is made.
    pub voice: String,
}

/// One segment of a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentRequest {
    /// Session identity.
    pub session_id: String,
    /// Message identity.
    pub message_id: String,
    /// Plan's `seq`.
    pub seq: u64,
    /// Plan's voice.
    pub voice: String,
    /// Segment start in UTF-16 units.
    pub start: usize,
    /// Segment end in UTF-16 units.
    pub end: usize,
}

/// A run of whole 16-bit little-endian mono PCM samples.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AudioFrame {
    /// Base64 of the samples.
    pub pcm: String,
}

/// The status of one synthesis snapshot.
#[must_use]
pub fn status_of(snapshot: &SynthesisSnapshot) -> ReadAloudStatus {
    match snapshot.selected_provider() {
        None => ReadAloudStatus {
            state: ReadAloudState::Unavailable,
            synthesis: None,
        },
        Some(provider) => ReadAloudStatus {
            state: match provider.availability.phase.as_str() {
                "ready" => ReadAloudState::Ready,
                "unavailable" => ReadAloudState::SignInRequired,
                _ => ReadAloudState::Unavailable,
            },
            synthesis: Some(SynthesisFacts {
                voices: provider.voices.clone(),
                voice: provider.voice.clone(),
                sample_rate: provider.sample_rate,
            }),
        },
    }
}

/// The Host's audition sentence for a language, or the English fallback.
#[must_use]
pub fn sample_text(language: &str) -> &'static str {
    match language {
        "zh" => "你好，这是语音朗读的试听。",
        "en" => "Hello, this is how read aloud sounds.",
        "ja" => "こんにちは、読み上げの試聴です。",
        _ => FALLBACK_SAMPLE,
    }
}

/// Bytes in one 200 ms frame at `sample_rate` samples per second.
#[must_use]
pub fn frame_bytes(sample_rate: u32) -> usize {
    ((f64::from(sample_rate) * FRAME_MS / 1000.0).round() as usize) * SAMPLE_BYTES
}

/// Segment rule for one provider and configuration.
#[must_use]
pub fn rule(config: Config, provider: &SynthesisProviderView) -> SegmentRule {
    SegmentRule {
        target_ms: config.segment_seconds * 1000.0,
        max_characters: provider.max_characters,
    }
}

/// Build a reading plan from a message's Markdown.
#[must_use]
pub fn plan(
    markdown: &str,
    seq: u64,
    provider: &SynthesisProviderView,
    config: Config,
) -> ReadingPlan {
    let segments = segment_speech(&speech_text(markdown), rule(config, provider));
    ReadingPlan {
        seq,
        segments,
        dispatch_below_ms: (config.dispatch_below_seconds * 1000.0).round() as u64,
        sample_rate: provider.sample_rate,
        voice: provider.voice.clone(),
    }
}

/// Refuse a segment that is not part of the message or a voice the provider
/// does not offer.
///
/// # Errors
///
/// `readAloud/stale-plan` with reason `range-mismatch` or `voice-not-offered`.
pub fn validate_segment(
    reduced_text: &str,
    request: &SegmentRequest,
    provider: &SynthesisProviderView,
    config: Config,
) -> Result<(), RemoteError> {
    let segments = segment_speech(reduced_text, rule(config, provider));
    if !segments
        .iter()
        .any(|segment| segment.start == request.start && segment.end == request.end)
    {
        return Err(stale_plan(
            "range-mismatch",
            "The range is not a segment of this message",
        ));
    }
    if !provider.voices.contains(&request.voice) {
        return Err(stale_plan(
            "voice-not-offered",
            "The provider does not offer the voice of this plan",
        ));
    }
    Ok(())
}

/// A stale plan refusal.
#[must_use]
pub fn stale_plan(reason: &str, message: &str) -> RemoteError {
    RemoteError::new("readAloud/stale-plan", message, json!({"reason": reason}))
}

/// The Session holds no such assistant message.
#[must_use]
pub fn message_not_found() -> RemoteError {
    RemoteError::new(
        "readAloud/message-not-found",
        "The Session holds no such assistant message",
        json!({"reason": "message-not-found"}),
    )
}

/// The configured provider is not available.
#[must_use]
pub fn provider_unavailable(selected: Option<&str>) -> RemoteError {
    let selected = selected.unwrap_or_default();
    let reason = format!("Speech synthesis provider is unavailable: {selected}");
    RemoteError::new(
        "readAloud/synthesis-failed",
        reason.clone(),
        json!({"reason": reason, "code": "service-unavailable"}),
    )
}

/// A synthesis failure with an optional provider code.
#[must_use]
pub fn synthesis_failure(reason: &str, code: Option<&str>) -> RemoteError {
    let details = match code {
        Some(code) => json!({"reason": reason, "code": code}),
        None => json!({"reason": reason}),
    };
    RemoteError::new("readAloud/synthesis-failed", reason, details)
}

/// A refused audition voice.
#[must_use]
pub fn refused_voice(provider_id: &str, voice: &str) -> RemoteError {
    synthesis_failure(
        &format!("Speech synthesis provider {provider_id} offers no voice {voice}"),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_the_pacing_ranges() {
        assert!(Config::default().validate().is_ok());
        for config in [
            Config {
                segment_seconds: 4.0,
                ..Config::default()
            },
            Config {
                segment_seconds: 301.0,
                ..Config::default()
            },
            Config {
                dispatch_below_seconds: 0.0,
                ..Config::default()
            },
            Config {
                dispatch_below_seconds: 301.0,
                ..Config::default()
            },
        ] {
            assert!(config.validate().is_err());
        }
    }

    #[test]
    fn serializes_status_and_plan_shapes() {
        let provider = SynthesisProviderView {
            id: "tone".to_owned(),
            voices: vec!["low".to_owned(), "high".to_owned()],
            voice: "low".to_owned(),
            sample_rate: 1000,
            max_characters: 1000,
            availability: Availability {
                phase: "ready".to_owned(),
            },
        };
        let snapshot = SynthesisSnapshot {
            providers: vec![provider.clone()],
            selected: Some("tone".to_owned()),
        };
        assert_eq!(
            status_of(&snapshot),
            ReadAloudStatus {
                state: ReadAloudState::Ready,
                synthesis: Some(SynthesisFacts {
                    voices: vec!["low".to_owned(), "high".to_owned()],
                    voice: "low".to_owned(),
                    sample_rate: 1000,
                }),
            }
        );
        assert_eq!(
            serde_json::to_value(status_of(&snapshot)).expect("json"),
            json!({
                "state": "ready",
                "synthesis": {"voices": ["low", "high"], "voice": "low", "sampleRate": 1000},
            })
        );
        let plan = plan("第一句话。", 1, &provider, Config::default());
        let value = serde_json::to_value(&plan).expect("json");
        assert_eq!(value["seq"], json!(1));
        assert_eq!(value["dispatchBelowMs"], json!(15_000));
        assert_eq!(value["sampleRate"], json!(1000));
        assert_eq!(value["voice"], json!("low"));
        assert_eq!(value["segments"][0]["start"], json!(0));
    }

    #[test]
    fn maps_availability_phases_and_unselected_snapshots() {
        let provider = |phase: &str| SynthesisProviderView {
            id: "tone".to_owned(),
            voices: vec!["solo".to_owned()],
            voice: "solo".to_owned(),
            sample_rate: 1000,
            max_characters: 10,
            availability: Availability {
                phase: phase.to_owned(),
            },
        };
        let status = |phase| {
            status_of(&SynthesisSnapshot {
                providers: vec![provider(phase)],
                selected: Some("tone".to_owned()),
            })
        };
        assert_eq!(status("ready").state, ReadAloudState::Ready);
        assert_eq!(status("unavailable").state, ReadAloudState::SignInRequired);
        assert_eq!(status("failed").state, ReadAloudState::Unavailable);
        assert_eq!(
            status_of(&SynthesisSnapshot::default()),
            ReadAloudStatus {
                state: ReadAloudState::Unavailable,
                synthesis: None,
            }
        );
    }

    #[test]
    fn samples_languages_and_frame_sizes() {
        assert_eq!(sample_text("zh"), "你好，这是语音朗读的试听。");
        assert_eq!(sample_text("ja"), "こんにちは、読み上げの試聴です。");
        assert_eq!(sample_text("de"), FALLBACK_SAMPLE);
        assert_eq!(sample_text("constructor"), FALLBACK_SAMPLE);
        assert_eq!(frame_bytes(1000), 400);
        assert_eq!(frame_bytes(44_100), 17_640);
    }

    #[test]
    fn plans_the_markdown_and_refuses_stale_ranges_and_voices() {
        let provider = SynthesisProviderView {
            id: "tone".to_owned(),
            voices: vec!["low".to_owned(), "high".to_owned()],
            voice: "low".to_owned(),
            sample_rate: 1000,
            max_characters: 1000,
            availability: Availability {
                phase: "ready".to_owned(),
            },
        };
        let config = Config {
            segment_seconds: 3.0,
            dispatch_below_seconds: 2.0,
        };
        let markdown = "**第一句**话在这里说完整了十五个字。\n\n```sh\nskip me\n```\n\n第二句话也在这里说完整了十五个字。";
        let plan = plan(markdown, 1, &provider, config);
        assert_eq!(
            plan.segments,
            vec![
                TextRange { start: 0, end: 16 },
                TextRange { start: 17, end: 34 }
            ]
        );
        assert_eq!(plan.dispatch_below_ms, 2000);
        let request = SegmentRequest {
            session_id: "stored".to_owned(),
            message_id: "m-first".to_owned(),
            seq: 1,
            voice: "low".to_owned(),
            start: 17,
            end: 34,
        };
        let reduced = speech_text(markdown);
        assert!(validate_segment(&reduced, &request, &provider, config).is_ok());
        let mut bad_range = request.clone();
        bad_range.start = 0;
        bad_range.end = 5;
        let error = validate_segment(&reduced, &bad_range, &provider, config).expect_err("range");
        assert_eq!(error.code, "readAloud/stale-plan");
        assert_eq!(error.details["reason"], json!("range-mismatch"));
        let mut bad_voice = request.clone();
        bad_voice.voice = "nasal".to_owned();
        let error = validate_segment(&reduced, &bad_voice, &provider, config).expect_err("voice");
        assert_eq!(error.details["reason"], json!("voice-not-offered"));
    }

    #[test]
    fn shapes_remote_errors() {
        assert_eq!(
            serde_json::to_value(message_not_found()).expect("json"),
            json!({
                "code": "readAloud/message-not-found",
                "message": "The Session holds no such assistant message",
                "details": {"reason": "message-not-found"},
            })
        );
        let unavailable = provider_unavailable(Some("tone"));
        assert_eq!(unavailable.code, "readAloud/synthesis-failed");
        assert_eq!(unavailable.details["code"], json!("service-unavailable"));
        assert_eq!(
            unavailable.details["reason"],
            json!("Speech synthesis provider is unavailable: tone")
        );
        let classified = synthesis_failure("HTTP 429: busy", Some("rate-limited"));
        assert_eq!(classified.details["code"], json!("rate-limited"));
        assert_eq!(classified.details["reason"], json!("HTTP 429: busy"));
        let plain = synthesis_failure("socket closed", None);
        assert!(plain.details.get("code").is_none());
        assert_eq!(
            refused_voice("tone", "nasal").details["reason"],
            json!("Speech synthesis provider tone offers no voice nasal")
        );
    }
}

/// A synthesis failure, with the provider's code when it classified one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisError {
    /// Provider failure code, such as `rate-limited`.
    pub code: Option<String>,
    /// Diagnostic reason.
    pub reason: String,
}

/// Re-cut provider PCM chunks into base64 audio frames of whole samples.
#[must_use]
pub fn frames_from_chunks(
    sample_rate: u32,
    chunks: impl IntoIterator<Item = Vec<u8>>,
) -> Vec<AudioFrame> {
    use base64::Engine as _;
    let mut framer = crate::frames::PcmFramer::new(frame_bytes(sample_rate));
    let mut frames = Vec::new();
    for chunk in chunks {
        for frame in framer.push(&chunk) {
            frames.push(AudioFrame {
                pcm: base64::engine::general_purpose::STANDARD.encode(frame),
            });
        }
    }
    if let Some(frame) = framer.finish() {
        frames.push(AudioFrame {
            pcm: base64::engine::general_purpose::STANDARD.encode(frame),
        });
    }
    frames
}

/// Map a provider failure to the Remote error; the caller separately
/// propagates its own cancellation.
#[must_use]
pub fn synthesis_failure_from(error: &SynthesisError) -> RemoteError {
    synthesis_failure(&error.reason, error.code.as_deref())
}

#[cfg(test)]
mod audio_tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn frames_uneven_chunks_into_whole_samples_and_round_trips() {
        let audio: Vec<u8> = (0..1000).map(|index| (index % 251) as u8).collect();
        let frames = frames_from_chunks(1000, vec![audio[..333].to_vec(), audio[333..].to_vec()]);
        assert_eq!(
            frames
                .iter()
                .map(|frame| base64::engine::general_purpose::STANDARD
                    .decode(&frame.pcm)
                    .expect("decode")
                    .len())
                .collect::<Vec<_>>(),
            vec![400, 400, 200]
        );
        let decoded: Vec<u8> = frames
            .iter()
            .flat_map(|frame| {
                base64::engine::general_purpose::STANDARD
                    .decode(&frame.pcm)
                    .expect("decode")
            })
            .collect();
        assert_eq!(decoded, audio);
    }

    #[test]
    fn maps_provider_failures_with_and_without_a_code() {
        let classified = synthesis_failure_from(&SynthesisError {
            code: Some("rate-limited".to_owned()),
            reason: "HTTP 429: busy".to_owned(),
        });
        assert_eq!(classified.code, "readAloud/synthesis-failed");
        assert_eq!(classified.details["code"], json!("rate-limited"));
        assert_eq!(classified.details["reason"], json!("HTTP 429: busy"));
        let plain = synthesis_failure_from(&SynthesisError {
            code: None,
            reason: "socket closed".to_owned(),
        });
        assert!(plain.details.get("code").is_none());
        assert_eq!(plain.details["reason"], json!("socket closed"));
    }
}
