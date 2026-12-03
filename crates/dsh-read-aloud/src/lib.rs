//! Read-aloud pacing: spoken-length estimation, sentence/clause segmentation, and
//! fixed-size PCM frames.
//!
//! Ports `packages/experimental/read-aloud/src/{segments,frames}.ts`. Text ranges
//! are half-open UTF-16 code-unit offsets, matching the oracle and the Web audio
//! clients. Markdown reduction (`speech-text.ts`) and the playback controller are
//! later units.

#![forbid(unsafe_code)]

mod controller;
mod frames;
mod message;
mod segments;
mod service;
mod speech_text;

pub use controller::{
    AudioFrame, Availability, Config, ReadAloudState, ReadAloudStatus, ReadingPlan, ReadingTarget,
    RemoteError, SampleRequest, SegmentRequest, SynthesisError, SynthesisFacts,
    SynthesisProviderView, SynthesisSnapshot, VoiceSelection, frame_bytes, frames_from_chunks,
    message_not_found, plan, provider_unavailable, refused_voice, rule, sample_text, stale_plan,
    status_of, synthesis_failure, synthesis_failure_from, validate_segment,
};
pub use frames::PcmFramer;
pub use message::{ReplyError, ReplyLog, StoredEvent, StoredReply, find_reply, reply_at};
pub use segments::{SegmentRule, TextRange, segment_speech, speech_estimate_ms};
pub use service::{FrameStream, ReadAloudError, ReadAloudService, ReplyProvider};
pub use speech_text::{INLINE_MATH_LIMIT, speech_text};

#[cfg(test)]
mod tests;
