//! Named speech synthesis providers with disposable registration and
//! explicit routing.
//!
//! Ports `packages/experimental/text-to-speech/src/{types,failure,index}.ts`.
//! The registry owns the provider roster, the configured default, and the
//! saved voice. A provider streams headerless signed 16-bit little-endian PCM
//! through a channel; the registry pins the exact registration a synthesis was
//! resolved against, so a withdrawn provider never receives another pull.
//!
//! Deviation: `configure` validates and applies the voice in memory because the
//! profile settings entry belongs to the host composition.

#![forbid(unsafe_code)]

use async_trait::async_trait;
use futures::{Stream, stream};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::{Context, Poll};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// The one audio encoding every provider streams.
pub const PCM_S16LE: &str = "pcm-s16le";

/// Headerless signed 16-bit little-endian PCM, one channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SynthesisAudioFormat {
    /// Samples per second.
    pub sample_rate: u32,
}

impl SynthesisAudioFormat {
    /// The encoding name every format carries.
    #[must_use]
    pub fn encoding(self) -> &'static str {
        PCM_S16LE
    }
}

/// Where a provider runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderLocation {
    /// A host-local engine.
    HostLocal,
    /// A cloud service.
    Cloud,
}

/// Public provider facts; credentials and endpoints are excluded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisProviderInfo {
    /// Configured identity.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Host-local or cloud.
    pub location: ProviderLocation,
    /// Streamed audio facts.
    pub audio: SynthesisAudioFormat,
    /// Longest accepted text in UTF-16 code units.
    pub max_characters: usize,
    /// Voices in menu order; never empty, and the first is the default.
    pub voices: Vec<String>,
}

/// Why a provider refuses text until the user acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SynthesisUnavailableReason {
    /// Neither a DeepSeek account sign-in nor an API key is available.
    SignInRequired,
}

/// Whether a provider synthesizes now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SynthesisAvailability {
    /// Ready.
    Ready,
    /// Needs user action.
    Unavailable {
        /// Why.
        reason: SynthesisUnavailableReason,
    },
    /// A configuration that does not resolve.
    Failed {
        /// Host diagnostic.
        message: String,
    },
}

/// A disposer for one availability subscription.
pub type Unsubscribe = Box<dyn FnOnce() + Send>;

/// Provider-owned availability.
pub trait SynthesisAvailabilitySource: Send + Sync {
    /// The latest state.
    fn snapshot(&self) -> SynthesisAvailability;
    /// Subscribe to invalidation; the returned disposer releases the listener.
    fn subscribe(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe;
}

/// Provider facts, its current availability, and the voice preference applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisProviderView {
    /// Provider facts.
    pub info: SynthesisProviderInfo,
    /// Current availability.
    pub availability: SynthesisAvailability,
    /// Voice a synthesis through this provider uses when it names none.
    pub voice: String,
}

/// One consistent observation of the roster and the configured selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisSnapshot {
    /// Providers in registration order.
    pub providers: Vec<SynthesisProviderView>,
    /// Configured provider id; it may name no registered provider.
    pub selected: String,
}

/// A saved preference change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisSelectionPatch {
    /// A voice the selected provider offers.
    pub voice: String,
}

/// Stable synthesis failure classes that consumers localize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SynthesisFailureCode {
    /// A new sign-in is required.
    SignInRequired,
    /// Another API key is required.
    ApiKeyInvalid,
    /// Temporary rate limit.
    RateLimited,
    /// Exhausted balance or allowance.
    QuotaExceeded,
    /// The service is unavailable.
    ServiceUnavailable,
    /// The text was rejected.
    TextRejected,
    /// The request timed out.
    Timeout,
    /// Another service error.
    ServiceError,
}

impl SynthesisFailureCode {
    /// The oracle's wire token.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignInRequired => "sign-in-required",
            Self::ApiKeyInvalid => "api-key-invalid",
            Self::RateLimited => "rate-limited",
            Self::QuotaExceeded => "quota-exceeded",
            Self::ServiceUnavailable => "service-unavailable",
            Self::TextRejected => "text-rejected",
            Self::Timeout => "timeout",
            Self::ServiceError => "service-error",
        }
    }
}

/// An expected synthesis failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SpeechSynthesisError {
    /// Failure class the consumers localize.
    pub code: SynthesisFailureCode,
    /// Host diagnostic without credentials or spoken text.
    pub message: String,
}

impl SpeechSynthesisError {
    /// Build one classified failure.
    #[must_use]
    pub fn new(code: SynthesisFailureCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Plain text to speak and the voice that speaks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisInput {
    /// Text; markup is spoken as written.
    pub text: String,
    /// One of the provider's voices.
    pub voice: String,
}

/// Caller input before the configured provider and saved voice are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynthesisRequest {
    /// Complete text to speak.
    pub text: String,
    /// Voice of the configured provider; absent selects the saved voice.
    pub voice: Option<String>,
}

/// Resolved input pinned to the exact registered provider.
#[derive(Clone)]
pub struct SynthesisSpec {
    /// The registered provider.
    pub provider: Arc<dyn SynthesisProvider>,
    /// Complete text.
    pub text: String,
    /// Exact voice.
    pub voice: String,
}

impl std::fmt::Debug for SynthesisSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SynthesisSpec")
            .field("provider", &self.provider.info().id)
            .field("text", &self.text)
            .field("voice", &self.voice)
            .finish()
    }
}

/// Audio bytes in playback order; a provider sends `Ok` chunks and reports a
/// terminal failure by returning an error from [`SynthesisProvider::synthesize`].
pub type SynthesisSink = mpsc::Sender<Result<Vec<u8>, SpeechSynthesisError>>;

/// One replaceable synthesizer.
#[async_trait]
pub trait SynthesisProvider: Send + Sync {
    /// Provider facts.
    fn info(&self) -> &SynthesisProviderInfo;
    /// Provider-owned availability; a provider without one is always ready.
    fn availability(&self) -> Option<&dyn SynthesisAvailabilitySource> {
        None
    }
    /// Speak one text into `sink`. The provider stops when the sink closes.
    async fn synthesize(
        &self,
        input: SynthesisInput,
        cancellation: CancellationToken,
        sink: SynthesisSink,
    ) -> Result<(), SpeechSynthesisError>;
}

/// Composition choice and the live voice preference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextToSpeechConfig {
    /// Id of the registered provider that speaks every request.
    pub default_provider: String,
    /// Saved voice; absent, or a voice the provider does not offer, selects
    /// the provider's default.
    pub voice: Option<String>,
}

struct Selection {
    config: TextToSpeechConfig,
}

struct Registration {
    provider: Arc<dyn SynthesisProvider>,
    lifetime: CancellationToken,
    unsubscribe: Mutex<Option<Unsubscribe>>,
    calls: Mutex<Vec<JoinHandle<()>>>,
}

impl Registration {
    fn joined_calls(&self) -> Vec<JoinHandle<()>> {
        let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *calls)
    }
}

/// Registry shared by every synthesis consumer in one host composition.
pub struct TextToSpeech {
    selection: Mutex<Selection>,
    providers: Mutex<HashMap<String, Arc<Registration>>>,
    generation: watch::Sender<u64>,
    lifetime: CancellationToken,
}

impl std::fmt::Debug for TextToSpeech {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TextToSpeech")
            .field(
                "providers",
                &self.providers.lock().map(|p| p.len()).unwrap_or(0),
            )
            .finish_non_exhaustive()
    }
}

/// A registered provider. Call [`RegistrationHandle::dispose`] to withdraw it;
/// dropping the handle leaves it registered until the registry is disposed,
/// matching the oracle's disposer function.
pub struct RegistrationHandle {
    registry: Arc<TextToSpeech>,
    registration: Arc<Registration>,
}

impl RegistrationHandle {
    /// Withdraw the provider, cancel its calls, and join them.
    pub async fn dispose(self) {
        self.registry.remove(&self.registration);
        for call in self.registration.joined_calls() {
            let _ = call.await;
        }
    }
}

impl TextToSpeech {
    /// Build the registry.
    #[must_use]
    pub fn new(config: TextToSpeechConfig) -> Arc<Self> {
        let (generation, _) = watch::channel(0);
        Arc::new(Self {
            selection: Mutex::new(Selection { config }),
            providers: Mutex::new(HashMap::new()),
            generation,
            lifetime: CancellationToken::new(),
        })
    }

    /// Register one synthesizer; a duplicate id fails without replacing the
    /// original.
    ///
    /// # Errors
    ///
    /// A duplicate id, an empty voice list, or a disposed registry.
    pub fn register(
        self: &Arc<Self>,
        provider: Arc<dyn SynthesisProvider>,
    ) -> Result<RegistrationHandle, String> {
        if self.lifetime.is_cancelled() {
            return Err("Speech synthesis service disposed".to_owned());
        }
        let info = provider.info();
        if info.voices.is_empty() {
            return Err(format!(
                "Speech synthesis provider lists no voice: {}",
                info.id
            ));
        }
        let mut providers = self
            .providers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if providers.contains_key(&info.id) {
            return Err(format!(
                "Speech synthesis provider already registered: {}",
                info.id
            ));
        }
        let weak = Arc::downgrade(self);
        let unsubscribe = provider.availability().map(|source| {
            source.subscribe(Arc::new(move || {
                if let Some(registry) = Weak::upgrade(&weak) {
                    registry.notify();
                }
            }))
        });
        let registration = Arc::new(Registration {
            provider: Arc::clone(&provider),
            lifetime: CancellationToken::new(),
            unsubscribe: Mutex::new(unsubscribe),
            calls: Mutex::new(Vec::new()),
        });
        providers.insert(info.id.clone(), Arc::clone(&registration));
        drop(providers);
        self.notify();
        Ok(RegistrationHandle {
            registry: Arc::clone(self),
            registration,
        })
    }

    fn remove(&self, registration: &Arc<Registration>) {
        let removed = {
            let mut providers = self
                .providers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if providers
                .get(&registration.provider.info().id)
                .is_some_and(|current| Arc::ptr_eq(current, registration))
            {
                providers.remove(&registration.provider.info().id);
                true
            } else {
                false
            }
        };
        if !removed {
            return;
        }
        registration.lifetime.cancel();
        if let Some(unsubscribe) = registration
            .unsubscribe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            unsubscribe();
        }
        self.notify();
    }

    fn notify(&self) {
        let next = *self.generation.borrow() + 1;
        let _ = self.generation.send(next);
    }

    /// Read provider availability, the configured selection, and the voice
    /// preference together.
    #[must_use]
    pub fn snapshot(&self) -> SynthesisSnapshot {
        let selection = self
            .selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let providers = self
            .providers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        SynthesisSnapshot {
            providers: providers
                .values()
                .map(|registration| SynthesisProviderView {
                    info: registration.provider.info().clone(),
                    availability: registration
                        .provider
                        .availability()
                        .map_or(SynthesisAvailability::Ready, |source| source.snapshot()),
                    voice: voice_of(registration.provider.as_ref(), &selection.config.voice),
                })
                .collect(),
            selected: selection.config.default_provider.clone(),
        }
    }

    /// The configured provider, or a classified failure while none is
    /// registered under that id.
    fn selected_provider(&self) -> Result<Arc<dyn SynthesisProvider>, SpeechSynthesisError> {
        let selected = self
            .selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .config
            .default_provider
            .clone();
        self.providers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&selected)
            .map(|registration| Arc::clone(&registration.provider))
            .ok_or_else(|| {
                SpeechSynthesisError::new(
                    SynthesisFailureCode::ServiceUnavailable,
                    format!("Speech synthesis provider is unavailable: {selected}"),
                )
            })
    }

    /// Persist the voice preference in memory. The configured provider must
    /// offer the voice.
    ///
    /// # Errors
    ///
    /// The configured provider is absent or does not offer the voice.
    pub fn configure(&self, patch: &SynthesisSelectionPatch) -> Result<(), String> {
        let provider = self.selected_provider().map_err(|error| error.message)?;
        offered(provider.as_ref(), &patch.voice)?;
        self.selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .config
            .voice = Some(patch.voice.clone());
        self.notify();
        Ok(())
    }

    /// Observe complete snapshots; an observer that falls behind receives only
    /// the latest one.
    pub fn follow(
        self: &Arc<Self>,
        caller: CancellationToken,
    ) -> impl Stream<Item = SynthesisSnapshot> + Send + 'static {
        let token = merge_tokens(&caller, &self.lifetime);
        let receiver = self.generation.subscribe();
        let registry = Arc::clone(self);
        let state = FollowState {
            registry,
            receiver,
            token,
            last: None,
        };
        Box::pin(stream::unfold(state, |mut state| async move {
            if state.token.is_cancelled() {
                return None;
            }
            if state.last.is_none() {
                let snapshot = state.registry.snapshot();
                state.last = Some(snapshot.clone());
                return Some((snapshot, state));
            }
            loop {
                tokio::select! {
                    biased;
                    () = state.token.cancelled() => return None,
                    changed = state.receiver.changed() => {
                        if changed.is_err() {
                            return None;
                        }
                    }
                }
                let snapshot = state.registry.snapshot();
                if state.last.as_ref() != Some(&snapshot) {
                    state.last = Some(snapshot.clone());
                    return Some((snapshot, state));
                }
            }
        }))
    }

    /// Apply the configured provider and the voice preference, and capture
    /// both.
    ///
    /// # Errors
    ///
    /// A missing provider, text over the provider's UTF-16 limit, or a voice
    /// the provider does not offer.
    pub fn resolve(&self, request: SynthesisRequest) -> Result<SynthesisSpec, SynthesisError> {
        let provider = self
            .selected_provider()
            .map_err(SynthesisError::Synthesis)?;
        let info = provider.info();
        let length = request.text.encode_utf16().count();
        if length > info.max_characters {
            return Err(SynthesisError::Message(format!(
                "Speech synthesis provider {} accepts at most {} characters, got {length}",
                info.id, info.max_characters
            )));
        }
        let saved = self
            .selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .config
            .voice
            .clone();
        let voice = match request.voice {
            None => voice_of(provider.as_ref(), &saved),
            Some(voice) => {
                offered(provider.as_ref(), &voice).map_err(SynthesisError::Message)?;
                voice
            }
        };
        Ok(SynthesisSpec {
            provider,
            text: request.text,
            voice,
        })
    }

    /// Speak through exactly the resolved provider; no fallback sends text
    /// elsewhere.
    ///
    /// # Errors
    ///
    /// The resolved provider is no longer registered.
    pub fn synthesize(
        &self,
        spec: &SynthesisSpec,
        caller: CancellationToken,
    ) -> Result<SynthesisStream, SynthesisError> {
        let registration = self
            .providers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&spec.provider.info().id)
            .cloned();
        let Some(registration) = registration else {
            return Err(SynthesisError::Message(
                "Resolved speech synthesis provider is no longer registered".to_owned(),
            ));
        };
        if !Arc::ptr_eq(&registration.provider, &spec.provider) {
            return Err(SynthesisError::Message(
                "Resolved speech synthesis provider is no longer registered".to_owned(),
            ));
        }
        let combined = merge_tokens(&caller, &registration.lifetime);
        let (sink, receiver) = mpsc::channel(8);
        let provider = Arc::clone(&registration.provider);
        let input = SynthesisInput {
            text: spec.text.clone(),
            voice: spec.voice.clone(),
        };
        let cancellation = combined.clone();
        let call = tokio::spawn(async move {
            if let Err(error) = provider.synthesize(input, cancellation, sink.clone()).await {
                let _ = sink.send(Err(error)).await;
            }
        });
        {
            let mut calls = registration
                .calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            calls.retain(|handle| !handle.is_finished());
            calls.push(call);
        }
        Ok(Box::pin(stream::unfold(
            receiver,
            |mut receiver| async move { receiver.recv().await.map(|item| (item, receiver)) },
        )))
    }

    /// Stop the registry: cancel every provider call, withdraw every
    /// registration, and join active calls.
    pub async fn dispose(&self) {
        self.lifetime.cancel();
        let registrations: Vec<Arc<Registration>> = {
            let mut providers = self
                .providers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            providers
                .drain()
                .map(|(_, registration)| registration)
                .collect()
        };
        for registration in registrations {
            registration.lifetime.cancel();
            if let Some(unsubscribe) = registration
                .unsubscribe
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                unsubscribe();
            }
            for call in registration.joined_calls() {
                let _ = call.await;
            }
        }
        self.notify();
    }

    /// Whether the registry was disposed.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.lifetime.is_cancelled()
    }
}

/// One synthesis stream: audio chunks and a terminal error.
pub type SynthesisStream =
    Pin<Box<dyn Stream<Item = Result<Vec<u8>, SpeechSynthesisError>> + Send>>;

/// A resolution or synthesis refusal.
#[derive(Debug, thiserror::Error)]
pub enum SynthesisError {
    /// A classified provider failure.
    #[error("{0}")]
    Synthesis(#[from] SpeechSynthesisError),
    /// A malformed request or a withdrawn registration.
    #[error("{0}")]
    Message(String),
}

struct FollowState {
    registry: Arc<TextToSpeech>,
    receiver: watch::Receiver<u64>,
    token: CancellationToken,
    last: Option<SynthesisSnapshot>,
}

fn voice_of(provider: &dyn SynthesisProvider, saved: &Option<String>) -> String {
    let info = provider.info();
    match saved {
        Some(voice) if info.voices.contains(voice) => voice.clone(),
        _ => info.voices.first().cloned().unwrap_or_default(),
    }
}

fn offered(provider: &dyn SynthesisProvider, voice: &str) -> Result<(), String> {
    if provider
        .info()
        .voices
        .iter()
        .any(|candidate| candidate == voice)
    {
        Ok(())
    } else {
        Err(format!(
            "Speech synthesis provider {} offers no voice {voice}",
            provider.info().id
        ))
    }
}

fn merge_tokens(first: &CancellationToken, second: &CancellationToken) -> CancellationToken {
    let merged = CancellationToken::new();
    for token in [first, second] {
        if token.is_cancelled() {
            merged.cancel();
            continue;
        }
        let merged = merged.clone();
        let token = token.clone();
        tokio::spawn(async move {
            token.cancelled().await;
            merged.cancel();
        });
    }
    merged
}

/// Poll a stream while watching a cancellation token.
pub struct CancellableStream<S> {
    inner: S,
    token: CancellationToken,
}

impl<S> CancellableStream<S> {
    /// Wrap one stream.
    pub fn new(inner: S, token: CancellationToken) -> Self {
        Self { inner, token }
    }
}

impl<S: Stream + Unpin> Stream for CancellableStream<S> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.token.is_cancelled() {
            return Poll::Ready(None);
        }
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

#[cfg(test)]
mod tests;
