//! The authenticated read-aloud controller over the speech-synthesis registry
//! and a stored reply source.
//!
//! Ports the Remote half of `packages/experimental/read-aloud/src/index.ts`.
//! The host registers the returned streams as Remote methods; this module owns
//! the orchestration, segment validation, PCM framing, and error mapping.

use crate::controller::{
    AudioFrame, Config, ReadingPlan, ReadingTarget, RemoteError, SampleRequest, SegmentRequest,
    SynthesisProviderView, SynthesisSnapshot, VoiceSelection, frame_bytes, message_not_found,
    plan as make_plan, provider_unavailable, refused_voice, sample_text, status_of,
    synthesis_failure, validate_segment,
};
use crate::frames::PcmFramer;
use crate::message::{ReplyError, StoredReply};
use crate::speech_text::speech_text;
use async_trait::async_trait;
use base64::Engine as _;
use dsh_text_to_speech::{
    SpeechSynthesisError, SynthesisAvailability, SynthesisRequest, SynthesisStream, TextToSpeech,
};
use futures::{Stream, StreamExt, stream};
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// A source of finalized assistant messages.
#[async_trait]
pub trait ReplyProvider: Send + Sync {
    /// Find an assistant message by identity.
    async fn find(
        &self,
        target: &ReadingTarget,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<StoredReply>, ReplyError>;
    /// Read the assistant message at one sequence number.
    async fn at(
        &self,
        target: &ReadingTarget,
        seq: u64,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<StoredReply>, ReplyError>;
}

/// A controller refusal: a coded Remote error or a storage failure the host
/// reports as an internal error.
#[derive(Debug, thiserror::Error)]
pub enum ReadAloudError {
    /// A coded Remote refusal.
    #[error("{0}")]
    Remote(RemoteError),
    /// The reply source cannot be read.
    #[error("{0}")]
    Reply(ReplyError),
}

impl From<RemoteError> for ReadAloudError {
    fn from(error: RemoteError) -> Self {
        Self::Remote(error)
    }
}

impl From<ReplyError> for ReadAloudError {
    fn from(error: ReplyError) -> Self {
        Self::Reply(error)
    }
}

impl ReadAloudError {
    /// The Remote refusal, when this is one.
    #[must_use]
    pub fn remote(&self) -> Option<&RemoteError> {
        match self {
            Self::Remote(error) => Some(error),
            Self::Reply(_) => None,
        }
    }
}

/// One synthesis stream of base64 audio frames.
pub type FrameStream = Pin<Box<dyn Stream<Item = Result<AudioFrame, RemoteError>> + Send>>;

/// The read-aloud controller.
pub struct ReadAloudService {
    speech: Arc<TextToSpeech>,
    replies: Arc<dyn ReplyProvider>,
    config: Config,
}

impl std::fmt::Debug for ReadAloudService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReadAloudService")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl ReadAloudService {
    /// Build the controller.
    ///
    /// # Errors
    ///
    /// The pacing configuration is out of range.
    pub fn new(
        speech: Arc<TextToSpeech>,
        replies: Arc<dyn ReplyProvider>,
        config: Config,
    ) -> Result<Self, RemoteError> {
        config.validate()?;
        Ok(Self {
            speech,
            replies,
            config,
        })
    }

    /// The current status.
    #[must_use]
    pub fn status(&self) -> crate::controller::ReadAloudStatus {
        status_of(&self.snapshot())
    }

    /// Follow status changes.
    pub fn follow(
        &self,
        caller: CancellationToken,
    ) -> Pin<Box<dyn Stream<Item = crate::controller::ReadAloudStatus> + Send + 'static>> {
        let speech = Arc::clone(&self.speech);
        let stream = speech.follow(caller);
        Box::pin(stream::unfold(
            (stream, None),
            |(mut stream, last)| async move {
                loop {
                    let snapshot = stream.next().await?;
                    let status = status_of(&to_controller_snapshot(&snapshot));
                    if last.as_ref() == Some(&status) {
                        continue;
                    }
                    return Some((status.clone(), (stream, Some(status))));
                }
            },
        ))
    }

    /// Save the voice that readings started afterwards use.
    ///
    /// # Errors
    ///
    /// The selected provider is absent or does not offer the voice.
    pub fn configure(&self, selection: &VoiceSelection) -> Result<(), RemoteError> {
        let provider = self.selected_view()?;
        if !provider.voices.contains(&selection.voice) {
            return Err(refused_voice(&provider.id, &selection.voice));
        }
        self.speech
            .configure(&dsh_text_to_speech::SynthesisSelectionPatch {
                voice: selection.voice.clone(),
            })
            .map_err(|message| synthesis_failure(&message, None))
    }

    /// Locate one finalized assistant message and cut its readable text into
    /// segments.
    ///
    /// # Errors
    ///
    /// No provider is ready, the message is absent, or the reply source cannot
    /// be read.
    pub async fn plan(
        &self,
        target: &ReadingTarget,
        cancellation: Option<&CancellationToken>,
    ) -> Result<ReadingPlan, ReadAloudError> {
        let provider = self.selected_view()?;
        let reply = self.reply(target, None, cancellation).await?;
        Ok(make_plan(
            &reply.markdown,
            reply.seq,
            &provider,
            self.config,
        ))
    }

    /// Synthesize one planned segment in the plan's voice.
    ///
    /// # Errors
    ///
    /// No provider is ready, the message is absent, the range or voice is
    /// stale, or the provider refuses the text.
    pub async fn synthesize(
        &self,
        request: &SegmentRequest,
        caller: CancellationToken,
        cancellation: Option<&CancellationToken>,
    ) -> Result<FrameStream, ReadAloudError> {
        let provider = self.selected_view()?;
        let reply = self
            .reply(
                &ReadingTarget {
                    session_id: request.session_id.clone(),
                    message_id: request.message_id.clone(),
                },
                Some(request.seq),
                cancellation,
            )
            .await?;
        let reduced = speech_text(&reply.markdown);
        validate_segment(&reduced, request, &provider, self.config)?;
        let Some(text) = utf16_slice(&reduced, request.start, request.end) else {
            return Err(crate::controller::stale_plan(
                "range-mismatch",
                "The range is not a segment of this message",
            )
            .into());
        };
        let spec = self
            .speech
            .resolve(SynthesisRequest {
                text,
                voice: Some(request.voice.clone()),
            })
            .map_err(synthesis_error)?;
        let stream = self
            .speech
            .synthesize(&spec, caller)
            .map_err(synthesis_error)?;
        Ok(frame_stream(stream, provider.sample_rate))
    }

    /// Speak the Host's sample sentence in one voice.
    ///
    /// # Errors
    ///
    /// No provider is ready, the voice is not offered, or the provider refuses
    /// the text.
    pub fn sample(
        &self,
        request: &SampleRequest,
        caller: CancellationToken,
    ) -> Result<FrameStream, RemoteError> {
        let provider = self.selected_view()?;
        if !provider.voices.contains(&request.voice) {
            return Err(refused_voice(&provider.id, &request.voice));
        }
        let spec = self
            .speech
            .resolve(SynthesisRequest {
                text: sample_text(&request.language).to_owned(),
                voice: Some(request.voice.clone()),
            })
            .map_err(synthesis_error)?;
        let stream = self
            .speech
            .synthesize(&spec, caller)
            .map_err(synthesis_error)?;
        Ok(frame_stream(stream, provider.sample_rate))
    }

    async fn reply(
        &self,
        target: &ReadingTarget,
        seq: Option<u64>,
        cancellation: Option<&CancellationToken>,
    ) -> Result<StoredReply, ReadAloudError> {
        let found = match seq {
            None => self.replies.find(target, cancellation).await?,
            Some(seq) => self.replies.at(target, seq, cancellation).await?,
        };
        found.ok_or_else(|| message_not_found().into())
    }

    fn snapshot(&self) -> SynthesisSnapshot {
        to_controller_snapshot(&self.speech.snapshot())
    }

    fn selected_view(&self) -> Result<SynthesisProviderView, RemoteError> {
        let snapshot = self.snapshot();
        snapshot
            .selected_provider()
            .cloned()
            .ok_or_else(|| provider_unavailable(snapshot.selected.as_deref()))
    }
}

fn to_controller_snapshot(snapshot: &dsh_text_to_speech::SynthesisSnapshot) -> SynthesisSnapshot {
    SynthesisSnapshot {
        providers: snapshot
            .providers
            .iter()
            .map(|provider| SynthesisProviderView {
                id: provider.info.id.clone(),
                voices: provider.info.voices.clone(),
                voice: provider.voice.clone(),
                sample_rate: provider.info.audio.sample_rate,
                max_characters: provider.info.max_characters,
                availability: crate::controller::Availability {
                    phase: match provider.availability {
                        SynthesisAvailability::Ready => "ready",
                        SynthesisAvailability::Unavailable { .. } => "unavailable",
                        SynthesisAvailability::Failed { .. } => "failed",
                    }
                    .to_owned(),
                },
            })
            .collect(),
        selected: Some(snapshot.selected.clone()),
    }
}

fn synthesis_error(error: dsh_text_to_speech::SynthesisError) -> RemoteError {
    match error {
        dsh_text_to_speech::SynthesisError::Synthesis(error) => {
            synthesis_failure(&error.message, Some(error.code.as_str()))
        }
        dsh_text_to_speech::SynthesisError::Message(message) => synthesis_failure(&message, None),
    }
}

fn synthesis_stream_error(error: &SpeechSynthesisError) -> RemoteError {
    synthesis_failure(&error.message, Some(error.code.as_str()))
}

fn frame_stream(inner: SynthesisStream, sample_rate: u32) -> FrameStream {
    let state = FrameState {
        inner,
        framer: Some(PcmFramer::new(frame_bytes(sample_rate))),
        pending: VecDeque::new(),
        done: false,
    };
    Box::pin(stream::unfold(state, |mut state| async move {
        loop {
            if let Some(frame) = state.pending.pop_front() {
                return Some((Ok(frame), state));
            }
            if state.done {
                return None;
            }
            match state.inner.next().await {
                Some(Ok(chunk)) => {
                    let Some(framer) = state.framer.as_mut() else {
                        continue;
                    };
                    for frame in framer.push(&chunk) {
                        state.pending.push_back(encoded(frame));
                    }
                }
                Some(Err(error)) => {
                    state.done = true;
                    return Some((Err(synthesis_stream_error(&error)), state));
                }
                None => {
                    state.done = true;
                    if let Some(framer) = state.framer.take()
                        && let Some(frame) = framer.finish()
                    {
                        return Some((Ok(encoded(frame)), state));
                    }
                }
            }
        }
    }))
}

struct FrameState {
    inner: SynthesisStream,
    framer: Option<PcmFramer>,
    pending: VecDeque<AudioFrame>,
    done: bool,
}

fn encoded(bytes: Vec<u8>) -> AudioFrame {
    AudioFrame {
        pcm: base64::engine::general_purpose::STANDARD.encode(bytes),
    }
}

/// Cut a string by half-open UTF-16 offsets, refusing a boundary inside a
/// surrogate pair.
#[must_use]
pub fn utf16_slice(text: &str, start: usize, end: usize) -> Option<String> {
    let total: usize = text.chars().map(char::len_utf16).sum();
    if start > end || end > total {
        return None;
    }
    let boundary = |target: usize| {
        let mut position = 0;
        if target == 0 {
            return true;
        }
        for character in text.chars() {
            position += character.len_utf16();
            if position == target {
                return true;
            }
            if position > target {
                return false;
            }
        }
        false
    };
    if !boundary(start) || !boundary(end) {
        return None;
    }
    let mut position = 0;
    let mut output = String::new();
    for character in text.chars() {
        let next = position + character.len_utf16();
        if position >= start && next <= end {
            output.push(character);
        }
        position = next;
        if position >= end {
            break;
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::Config;
    use dsh_text_to_speech::{
        ProviderLocation, SynthesisAudioFormat, SynthesisInput, SynthesisProvider,
        SynthesisProviderInfo, SynthesisSink, TextToSpeechConfig,
    };
    use std::sync::Mutex;

    struct Tone {
        info: SynthesisProviderInfo,
        chunks: Vec<Vec<u8>>,
        spoken: Mutex<Vec<SynthesisInput>>,
    }

    impl Tone {
        fn new(sample_rate: u32, chunks: &[&[u8]]) -> Arc<Self> {
            Arc::new(Self {
                info: SynthesisProviderInfo {
                    id: "tone".to_owned(),
                    name: "Tone".to_owned(),
                    location: ProviderLocation::HostLocal,
                    audio: SynthesisAudioFormat { sample_rate },
                    max_characters: 1000,
                    voices: vec!["low".to_owned(), "high".to_owned()],
                },
                chunks: chunks.iter().map(|chunk| chunk.to_vec()).collect(),
                spoken: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl SynthesisProvider for Tone {
        fn info(&self) -> &SynthesisProviderInfo {
            &self.info
        }

        async fn synthesize(
            &self,
            input: SynthesisInput,
            _cancellation: CancellationToken,
            sink: SynthesisSink,
        ) -> Result<(), SpeechSynthesisError> {
            self.spoken.lock().expect("spoken").push(input);
            for chunk in &self.chunks {
                let _ = sink.send(Ok(chunk.clone())).await;
            }
            Ok(())
        }
    }

    struct Replies {
        markdown: &'static str,
        seq: u64,
    }

    #[async_trait]
    impl ReplyProvider for Replies {
        async fn find(
            &self,
            _target: &ReadingTarget,
            _cancellation: Option<&CancellationToken>,
        ) -> Result<Option<StoredReply>, ReplyError> {
            Ok(Some(StoredReply {
                seq: self.seq,
                markdown: self.markdown.to_owned(),
            }))
        }

        async fn at(
            &self,
            _target: &ReadingTarget,
            seq: u64,
            _cancellation: Option<&CancellationToken>,
        ) -> Result<Option<StoredReply>, ReplyError> {
            Ok((seq == self.seq).then(|| StoredReply {
                seq,
                markdown: self.markdown.to_owned(),
            }))
        }
    }

    fn service(
        chunks: &[&[u8]],
    ) -> (
        Arc<TextToSpeech>,
        Arc<Tone>,
        ReadAloudService,
        dsh_text_to_speech::RegistrationHandle,
    ) {
        let speech = TextToSpeech::new(TextToSpeechConfig {
            default_provider: "tone".to_owned(),
            voice: None,
        });
        let tone = Tone::new(1000, chunks);
        let handle = speech
            .register(Arc::clone(&tone) as Arc<dyn SynthesisProvider>)
            .expect("register");
        let service = ReadAloudService::new(
            Arc::clone(&speech),
            Arc::new(Replies {
                markdown: "第一句话。",
                seq: 3,
            }),
            Config {
                segment_seconds: 30.0,
                dispatch_below_seconds: 15.0,
            },
        )
        .expect("service");
        (speech, tone, service, handle)
    }

    fn target() -> ReadingTarget {
        ReadingTarget {
            session_id: "s".to_owned(),
            message_id: "m".to_owned(),
        }
    }

    #[tokio::test]
    async fn plans_a_stored_reply() {
        let (_speech, _tone, service, _handle) = service(&[]);
        let plan = service.plan(&target(), None).await.expect("plan");
        assert_eq!(plan.seq, 3);
        assert_eq!(plan.voice, "low");
        assert_eq!(plan.sample_rate, 1000);
        assert!(!plan.segments.is_empty());
        assert_eq!(plan.dispatch_below_ms, 15_000);
    }

    #[tokio::test]
    async fn synthesizes_a_segment_into_whole_pcm_frames() {
        let (_speech, tone, service, _handle) = service(&[b"a", b"b", b"c", b"d"]);
        let plan = service.plan(&target(), None).await.expect("plan");
        let segment = plan.segments[0];
        let request = SegmentRequest {
            session_id: "s".to_owned(),
            message_id: "m".to_owned(),
            seq: plan.seq,
            voice: plan.voice.clone(),
            start: segment.start,
            end: segment.end,
        };
        let mut frames = service
            .synthesize(&request, CancellationToken::new(), None)
            .await
            .expect("synthesize");
        let mut decoded = Vec::new();
        while let Some(frame) = frames.next().await {
            decoded.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(frame.expect("frame").pcm)
                    .expect("base64"),
            );
        }
        assert_eq!(decoded, b"abcd");
        let spoken = tone.spoken.lock().expect("spoken");
        assert_eq!(spoken[0].voice, "low");
        assert_eq!(spoken[0].text, "第一句话。");
    }

    #[tokio::test]
    async fn refuses_stale_ranges_and_unknown_voices() {
        let (_speech, _tone, service, _handle) = service(&[]);
        let plan = service.plan(&target(), None).await.expect("plan");
        let mut request = SegmentRequest {
            session_id: "s".to_owned(),
            message_id: "m".to_owned(),
            seq: plan.seq,
            voice: plan.voice.clone(),
            start: 0,
            end: 0,
        };
        let error = service
            .synthesize(&request, CancellationToken::new(), None)
            .await
            .err()
            .expect("stale range");
        assert_eq!(
            error.remote().expect("remote").details["reason"],
            "range-mismatch"
        );
        request.start = plan.segments[0].start;
        request.end = plan.segments[0].end;
        request.voice = "missing".to_owned();
        let error = service
            .synthesize(&request, CancellationToken::new(), None)
            .await
            .err()
            .expect("stale voice");
        assert_eq!(
            error.remote().expect("remote").details["reason"],
            "voice-not-offered"
        );
    }

    #[tokio::test]
    async fn samples_the_host_sentence() {
        let (_speech, tone, service, _handle) = service(&[b"x", b"y"]);
        let mut frames = service
            .sample(
                &SampleRequest {
                    voice: "high".to_owned(),
                    language: "en".to_owned(),
                },
                CancellationToken::new(),
            )
            .expect("sample");
        assert!(frames.next().await.is_some());
        let spoken = tone.spoken.lock().expect("spoken");
        assert_eq!(spoken[0].text, "Hello, this is how read aloud sounds.");
        assert_eq!(spoken[0].voice, "high");
    }

    #[test]
    fn slices_utf16_ranges_without_splitting_surrogates() {
        assert_eq!(utf16_slice("a😀b", 0, 1).as_deref(), Some("a"));
        assert_eq!(utf16_slice("a😀b", 1, 3).as_deref(), Some("😀"));
        assert_eq!(utf16_slice("a😀b", 3, 4).as_deref(), Some("b"));
        assert_eq!(utf16_slice("a😀b", 1, 2), None);
        assert_eq!(utf16_slice("😀", 0, 3), None);
    }
}
