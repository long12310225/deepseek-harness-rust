//! Optional DeepSeek cloud synthesizer.
//!
//! Port of `packages/experimental/text-to-speech-deepseek`: each text goes to
//! `/v1/tools/tts`, authenticated through `DeepSeekAuth` with the account
//! sign-in first and the API key second, and comes back as streamed 24 kHz
//! PCM. Activation sends no text and contacts no service.
//!
//! Port-only decision: the provider reads credentials through the
//! [`SynthesisAuthorizer`] seam, which [`DeepSeekAuth`] implements. This keeps
//! the credential order and diagnostics identical while letting a host or test
//! supply another authorization source without a mounted account service.

#![forbid(unsafe_code)]

mod availability;
mod config;
mod request;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dsh_account::auth::{
    DeepSeekAuth, DeepSeekAuthBilling, DeepSeekAuthCandidate, DeepSeekAuthEntry, DeepSeekAuthError,
    DeepSeekAuthErrorCode, DeepSeekAuthKind, DeepSeekAuthRequest, DeepSeekAuthUnresolved,
    DeepSeekAuthorization,
};
use dsh_account::signal::RevocationSignal;
use dsh_text_to_speech::{
    RegistrationHandle, SpeechSynthesisError, SynthesisAudioFormat, SynthesisAvailability,
    SynthesisAvailabilitySource, SynthesisFailureCode, SynthesisInput, SynthesisProvider,
    SynthesisProviderInfo, SynthesisSink, SynthesisUnavailableReason, TextToSpeech,
};
use futures::StreamExt;
use tokio_util::sync::CancellationToken;

pub use availability::{CredentialAvailability, Inspect};
pub use config::{DeepSeekTtsConfig, DeepSeekTtsConfigError, MAX_TIMER_DELAY_MS, ResolvedOptions};
pub use request::{Opened, SynthesisCall, TransportError, describe_transport, open_synthesis};

/// Path of the speech synthesis API under the origin of the chosen
/// credential's deployment.
pub const TTS_PATH: &str = "/v1/tools/tts";
/// Name this plugin uses in authentication diagnostics.
pub const CONSUMER: &str = "text-to-speech-deepseek";
/// Credential kinds the speech synthesis API accepts.
pub const ACCEPTS: [DeepSeekAuthKind; 2] = [DeepSeekAuthKind::Account, DeepSeekAuthKind::ApiKey];
/// Order in which the kinds are tried: the account sign-in first, because its
/// deployment is the official one unless a deployment overrides it, while an
/// API key often belongs to a custom endpoint.
pub const ORDER: [DeepSeekAuthKind; 2] = [DeepSeekAuthKind::Account, DeepSeekAuthKind::ApiKey];
/// The API bills and limits a request by 10,000 units where a Chinese character
/// counts two, so 5,000 code units always fit.
pub const MAX_CHARACTERS: usize = 5_000;
/// Sample rate of the API's `pcm` format.
pub const SAMPLE_RATE: u32 = 24_000;
/// `voice_id` values of the API: `stella` is its female default, `tide` its male
/// voice.
pub const VOICES: [&str; 2] = ["stella", "tide"];

const LOG_TAG: &str = "[text-to-speech-deepseek]";

/// A pending rejection of one released credential.
pub type RejectFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
/// A change of the credential that invalidates a released request.
pub type Reject = Arc<dyn Fn() -> RejectFuture + Send + Sync>;

/// The credential of one kind released for one request, ready to send.
#[derive(Clone)]
pub struct AuthorizedCall {
    /// Kind of the credential.
    pub kind: DeepSeekAuthKind,
    /// Absolute URL the request is sent to.
    pub endpoint: String,
    /// Request headers carrying the credential.
    pub headers: BTreeMap<String, String>,
    /// Aborts when the owner withdraws the credential while requests may carry
    /// it.
    pub revoked: Option<RevocationSignal>,
    reject: Option<Reject>,
}

impl std::fmt::Debug for AuthorizedCall {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The headers carry a secret: report their names, never their values.
        formatter
            .debug_struct("AuthorizedCall")
            .field("kind", &self.kind)
            .field("endpoint", &self.endpoint)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl AuthorizedCall {
    /// A release carrying no rejection hook.
    #[must_use]
    pub fn new(
        kind: DeepSeekAuthKind,
        endpoint: impl Into<String>,
        headers: BTreeMap<String, String>,
    ) -> Self {
        Self {
            kind,
            endpoint: endpoint.into(),
            headers,
            revoked: None,
            reject: None,
        }
    }

    /// Attach the credential generation whose withdrawal ends the request.
    #[must_use]
    pub fn with_revoked(mut self, revoked: RevocationSignal) -> Self {
        self.revoked = Some(revoked);
        self
    }

    /// Attach the invalidation run after the destination rejects the credential.
    #[must_use]
    pub fn with_reject(mut self, reject: Reject) -> Self {
        self.reject = Some(reject);
        self
    }

    /// Invalidate this exact credential after the destination rejected it.
    pub async fn reject(&self) {
        if let Some(reject) = &self.reject {
            reject().await;
        }
    }
}

impl From<DeepSeekAuthorization> for AuthorizedCall {
    fn from(authorization: DeepSeekAuthorization) -> Self {
        let reject = Some(Arc::new({
            let authorization = authorization.clone();
            move || -> RejectFuture {
                let authorization = authorization.clone();
                Box::pin(async move { authorization.reject().await })
            }
        }) as Reject);
        Self {
            kind: authorization.kind,
            endpoint: authorization.endpoint,
            headers: authorization.headers,
            revoked: authorization.revoked,
            reject,
        }
    }
}

/// The credential operations the synthesizer needs.
#[async_trait]
pub trait SynthesisAuthorizer: Send + Sync {
    /// The kinds one request can authenticate with, in the order its billing
    /// tries them. Reads no credential store.
    fn candidates(&self, request: &DeepSeekAuthRequest) -> Vec<DeepSeekAuthEntry>;
    /// Whether `candidate` would release a credential, without validating it.
    ///
    /// # Errors
    ///
    /// Propagates a credential-store failure.
    async fn configured(
        &self,
        candidate: &DeepSeekAuthCandidate,
    ) -> Result<bool, DeepSeekAuthError>;
    /// Release the credential of the first candidate that has one.
    ///
    /// # Errors
    ///
    /// Propagates the authorization refusal.
    async fn authorize(
        &self,
        request: &DeepSeekAuthRequest,
    ) -> Result<Option<AuthorizedCall>, DeepSeekAuthError>;
}

#[async_trait]
impl SynthesisAuthorizer for DeepSeekAuth {
    fn candidates(&self, request: &DeepSeekAuthRequest) -> Vec<DeepSeekAuthEntry> {
        DeepSeekAuth::candidates(self, request)
    }

    async fn configured(
        &self,
        candidate: &DeepSeekAuthCandidate,
    ) -> Result<bool, DeepSeekAuthError> {
        DeepSeekAuth::configured(self, candidate).await
    }

    async fn authorize(
        &self,
        request: &DeepSeekAuthRequest,
    ) -> Result<Option<AuthorizedCall>, DeepSeekAuthError> {
        Ok(DeepSeekAuth::authorize(self, request)
            .await?
            .map(AuthorizedCall::from))
    }
}

/// A registered provider. Disposing it also stops its availability source.
pub struct DeepSeekRegistration {
    handle: RegistrationHandle,
    availability: Arc<CredentialAvailability>,
}

impl DeepSeekRegistration {
    /// Withdraw the provider, stop publishing availability, and join its calls.
    pub async fn dispose(self) {
        self.availability.stop();
        self.handle.dispose().await;
    }
}

/// The DeepSeek cloud synthesizer registration.
pub struct DeepSeekSynthesis {
    auth: Arc<dyn SynthesisAuthorizer>,
    options: ResolvedOptions,
    info: SynthesisProviderInfo,
    availability: Arc<CredentialAvailability>,
    client: reqwest::Client,
}

impl std::fmt::Debug for DeepSeekSynthesis {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DeepSeekSynthesis")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

impl DeepSeekSynthesis {
    /// Build the synthesizer over the DeepSeek authorization service.
    ///
    /// # Errors
    ///
    /// A configuration outside the allowed ranges or an HTTP client that cannot
    /// be built.
    pub fn new(
        auth: Arc<DeepSeekAuth>,
        config: DeepSeekTtsConfig,
    ) -> Result<Arc<Self>, DeepSeekTtsConfigError> {
        Self::with_authorizer(auth, config)
    }

    /// Build the synthesizer over another credential source.
    ///
    /// # Errors
    ///
    /// A configuration outside the allowed ranges or an HTTP client that cannot
    /// be built.
    pub fn with_authorizer(
        auth: Arc<dyn SynthesisAuthorizer>,
        config: DeepSeekTtsConfig,
    ) -> Result<Arc<Self>, DeepSeekTtsConfigError> {
        let options = config.resolve()?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| DeepSeekTtsConfigError::HttpClient {
                message: error.to_string(),
            })?;
        let info = SynthesisProviderInfo {
            id: options.provider_id.clone(),
            name: "DeepSeek".to_owned(),
            location: dsh_text_to_speech::ProviderLocation::Cloud,
            audio: SynthesisAudioFormat {
                sample_rate: SAMPLE_RATE,
            },
            max_characters: MAX_CHARACTERS,
            voices: VOICES.iter().map(|voice| (*voice).to_owned()).collect(),
        };
        let inspect_auth = Arc::clone(&auth);
        let inspect: Inspect = Arc::new(move || {
            let auth = Arc::clone(&inspect_auth);
            Box::pin(async move { inspect(auth.as_ref()).await })
        });
        let availability = CredentialAvailability::new(inspect);
        Ok(Arc::new(Self {
            auth,
            options,
            info,
            availability,
            client,
        }))
    }

    /// The provider-owned availability source.
    #[must_use]
    pub fn availability(&self) -> Arc<CredentialAvailability> {
        Arc::clone(&self.availability)
    }

    /// Inspect the credentials and publish the result.
    pub async fn refresh(&self) {
        self.availability.refresh().await;
    }

    /// Register the provider; disposing the handle withdraws it.
    ///
    /// # Errors
    ///
    /// A duplicate provider id or a disposed registry.
    pub fn register(
        self: &Arc<Self>,
        registry: &Arc<TextToSpeech>,
    ) -> Result<DeepSeekRegistration, String> {
        let provider: Arc<dyn SynthesisProvider> = self.clone();
        let handle = registry.register(provider)?;
        Ok(DeepSeekRegistration {
            handle,
            availability: Arc::clone(&self.availability),
        })
    }

    fn request_for(kind: DeepSeekAuthKind) -> DeepSeekAuthRequest {
        DeepSeekAuthRequest::new(CONSUMER, ACCEPTS.to_vec(), TTS_PATH)
            .with_billing(DeepSeekAuthBilling::Kind(kind))
    }

    /// Release the first credential in [`ORDER`]; stops at a kind whose settings
    /// do not resolve.
    async fn authorize(&self) -> Result<AuthorizedCall, SpeechSynthesisError> {
        for kind in ORDER {
            let request = Self::request_for(kind);
            for entry in self.auth.candidates(&request) {
                if let DeepSeekAuthEntry::Unresolved(unresolved) = entry {
                    return Err(SpeechSynthesisError::new(
                        SynthesisFailureCode::ServiceError,
                        unresolved_message(&unresolved),
                    ));
                }
            }
            match self.auth.authorize(&request).await {
                Ok(Some(authorization)) => return Ok(authorization),
                Ok(None) => {}
                Err(error) => return Err(authorization_failure(error)),
            }
        }
        Err(SpeechSynthesisError::new(
            SynthesisFailureCode::SignInRequired,
            "Cloud synthesis requires a DeepSeek account sign-in or a DeepSeek API key",
        ))
    }

    async fn open(
        &self,
        text: String,
        voice: String,
        cancellation: &CancellationToken,
    ) -> Requested {
        let authorization = match self.authorize().await {
            Ok(authorization) => authorization,
            Err(error) => return Requested::Failed(error),
        };
        let path = reqwest::Url::parse(&authorization.endpoint)
            .map(|url| url.path().to_owned())
            .unwrap_or_default();
        let call = SynthesisCall {
            endpoint: authorization.endpoint.clone(),
            headers: authorization.headers.clone(),
            text,
            voice,
        };
        match request::open_synthesis(
            &self.client,
            &call,
            cancellation,
            authorization.revoked.as_ref(),
        )
        .await
        {
            Ok(Opened::Audio { body }) => Requested::Audio {
                path,
                body,
                revoked: authorization.revoked.clone(),
            },
            Ok(Opened::CredentialsRejected { diagnostic }) => {
                eprintln!(
                    "{LOG_TAG} {path} rejected the {} credential: {diagnostic}",
                    authorization.kind
                );
                if authorization.kind == DeepSeekAuthKind::ApiKey {
                    Requested::Failed(SpeechSynthesisError::new(
                        SynthesisFailureCode::ApiKeyInvalid,
                        format!("The DeepSeek API key was rejected ({diagnostic})"),
                    ))
                } else {
                    authorization.reject().await;
                    Requested::Failed(SpeechSynthesisError::new(
                        SynthesisFailureCode::SignInRequired,
                        format!("The DeepSeek account sign-in was rejected ({diagnostic})"),
                    ))
                }
            }
            Ok(Opened::Failed { code, diagnostic }) => {
                eprintln!("{LOG_TAG} {path} failed ({}): {diagnostic}", code.as_str());
                Requested::Failed(SpeechSynthesisError::new(
                    code,
                    format!("Cloud synthesis failed: {diagnostic}"),
                ))
            }
            Err(error) => {
                if cancellation.is_cancelled() {
                    return Requested::Cancelled;
                }
                if authorization
                    .revoked
                    .as_ref()
                    .is_some_and(RevocationSignal::is_revoked)
                {
                    return Requested::Failed(SpeechSynthesisError::new(
                        SynthesisFailureCode::SignInRequired,
                        "The DeepSeek account signed out during synthesis",
                    ));
                }
                Requested::Failed(SpeechSynthesisError::new(
                    SynthesisFailureCode::ServiceUnavailable,
                    format!("Cloud synthesis request failed: {}", error.message),
                ))
            }
        }
    }

    async fn stream(
        &self,
        path: String,
        mut body: request::AudioBody,
        revoked: Option<RevocationSignal>,
        caller: &CancellationToken,
        sink: SynthesisSink,
    ) -> Result<(), SpeechSynthesisError> {
        let idle = Duration::from_millis(self.options.idle_timeout_ms);
        let mut received = 0usize;
        loop {
            let next = tokio::select! {
                biased;
                () = request::stopped(caller, revoked.as_ref()) => {
                    return self.stopped(caller, revoked.as_ref());
                }
                outcome = tokio::time::timeout(idle, body.next()) => outcome,
            };
            match next {
                Err(_elapsed) => return Err(self.timeout()),
                Ok(None) => {
                    if received == 0 {
                        return Err(SpeechSynthesisError::new(
                            SynthesisFailureCode::ServiceError,
                            "Cloud synthesis returned no audio",
                        ));
                    }
                    return Ok(());
                }
                Ok(Some(Ok(chunk))) => {
                    received += chunk.len();
                    if sink.send(Ok(chunk)).await.is_err() {
                        return Ok(());
                    }
                }
                Ok(Some(Err(error))) => {
                    if caller.is_cancelled() {
                        return Ok(());
                    }
                    if revoked.as_ref().is_some_and(RevocationSignal::is_revoked) {
                        return Err(SpeechSynthesisError::new(
                            SynthesisFailureCode::SignInRequired,
                            "The DeepSeek account signed out during synthesis",
                        ));
                    }
                    eprintln!(
                        "{LOG_TAG} {path} audio ended early after {received} bytes: {}",
                        error.message
                    );
                    return Err(SpeechSynthesisError::new(
                        SynthesisFailureCode::ServiceError,
                        format!("Cloud synthesis audio ended early after {received} bytes"),
                    ));
                }
            }
        }
    }

    fn stopped(
        &self,
        caller: &CancellationToken,
        revoked: Option<&RevocationSignal>,
    ) -> Result<(), SpeechSynthesisError> {
        if caller.is_cancelled() {
            return Ok(());
        }
        let signed_out = revoked.is_some_and(RevocationSignal::is_revoked);
        if signed_out {
            return Err(SpeechSynthesisError::new(
                SynthesisFailureCode::SignInRequired,
                "The DeepSeek account signed out during synthesis",
            ));
        }
        Ok(())
    }

    fn timeout(&self) -> SpeechSynthesisError {
        SpeechSynthesisError::new(
            SynthesisFailureCode::Timeout,
            format!(
                "No audio arrived within {} ms",
                self.options.idle_timeout_ms
            ),
        )
    }
}

#[async_trait]
impl SynthesisProvider for DeepSeekSynthesis {
    fn info(&self) -> &SynthesisProviderInfo {
        &self.info
    }

    fn availability(&self) -> Option<&dyn SynthesisAvailabilitySource> {
        Some(self.availability.as_ref())
    }

    async fn synthesize(
        &self,
        input: SynthesisInput,
        cancellation: CancellationToken,
        sink: SynthesisSink,
    ) -> Result<(), SpeechSynthesisError> {
        let idle = Duration::from_millis(self.options.idle_timeout_ms);
        let opened = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Ok(()),
            outcome = tokio::time::timeout(idle, self.open(input.text, input.voice, &cancellation)) => outcome,
        };
        match opened {
            Err(_elapsed) => Err(self.timeout()),
            Ok(Requested::Cancelled) => Ok(()),
            Ok(Requested::Failed(error)) => Err(error),
            Ok(Requested::Audio {
                path,
                body,
                revoked,
            }) => self.stream(path, body, revoked, &cancellation, sink).await,
        }
    }
}

enum Requested {
    Cancelled,
    Failed(SpeechSynthesisError),
    Audio {
        path: String,
        body: request::AudioBody,
        revoked: Option<RevocationSignal>,
    },
}

/// The candidates of every kind in [`ORDER`] are inspected in turn; the first
/// kind with a credential is ready, an unresolved kind is failed, and none is
/// waiting for a credential.
async fn inspect(auth: &dyn SynthesisAuthorizer) -> Result<SynthesisAvailability, String> {
    for kind in ORDER {
        let request = DeepSeekSynthesis::request_for(kind);
        for entry in auth.candidates(&request) {
            match entry {
                DeepSeekAuthEntry::Unresolved(unresolved) => {
                    return Ok(SynthesisAvailability::Failed {
                        message: unresolved_message(&unresolved),
                    });
                }
                DeepSeekAuthEntry::Candidate(candidate) => {
                    if auth
                        .configured(&candidate)
                        .await
                        .map_err(|error| error.message)?
                    {
                        return Ok(SynthesisAvailability::Ready);
                    }
                }
            }
        }
    }
    Ok(SynthesisAvailability::Unavailable {
        reason: SynthesisUnavailableReason::SignInRequired,
    })
}

fn unresolved_message(unresolved: &DeepSeekAuthUnresolved) -> String {
    format!(
        "The DeepSeek {} {} does not resolve: {}",
        unresolved.kind,
        unresolved.unresolved.as_str(),
        unresolved.error
    )
}

fn authorization_failure(error: DeepSeekAuthError) -> SpeechSynthesisError {
    if error.code == DeepSeekAuthErrorCode::InvalidCredential {
        return SpeechSynthesisError::new(SynthesisFailureCode::ApiKeyInvalid, error.message);
    }
    SpeechSynthesisError::new(
        SynthesisFailureCode::ServiceUnavailable,
        format!("Cloud synthesis request failed: {}", error.message),
    )
}
