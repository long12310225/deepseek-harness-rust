//! Registration, credential order, failure classes, streaming, and disposal of
//! the DeepSeek cloud synthesizer against a real loopback HTTP service.

use std::collections::{BTreeMap, VecDeque};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, Request, Response, StatusCode};
use dsh_account::auth::{
    DeepSeekAuthBilling, DeepSeekAuthCandidate, DeepSeekAuthEntry, DeepSeekAuthError,
    DeepSeekAuthErrorCode, DeepSeekAuthKind, DeepSeekAuthRequest, DeepSeekAuthUnresolved,
    DeepSeekAuthUnresolvedKind,
};
use dsh_account::signal::RevocationSignal;
use dsh_text_to_speech::{
    SpeechSynthesisError, SynthesisAvailability, SynthesisAvailabilitySource, SynthesisFailureCode,
    SynthesisRequest, SynthesisStream, SynthesisUnavailableReason, TextToSpeech,
    TextToSpeechConfig,
};
use dsh_text_to_speech_deepseek::{
    AuthorizedCall, DeepSeekRegistration, DeepSeekSynthesis, DeepSeekTtsConfig, Reject,
    SynthesisAuthorizer,
};
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const PATH: &str = "/v1/tools/tts";

// ---------------------------------------------------------------------------
// Loopback service double
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Recorded {
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

#[derive(Clone)]
enum Reply {
    Audio(Vec<Vec<u8>>),
    Json(u16, Value),
    Raw(u16, Option<&'static str>, Vec<u8>),
    Cut(Vec<u8>),
    Stall(Vec<u8>),
}

#[derive(Clone)]
struct Mock {
    requests: Arc<Mutex<Vec<Recorded>>>,
    replies: Arc<Mutex<VecDeque<Reply>>>,
}

struct TestServer {
    addr: std::net::SocketAddr,
    task: JoinHandle<()>,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl TestServer {
    async fn start(replies: Vec<Reply>) -> Self {
        let mock = Mock {
            requests: Arc::new(Mutex::new(Vec::new())),
            replies: Arc::new(Mutex::new(replies.into_iter().collect())),
        };
        let requests = Arc::clone(&mock.requests);
        let app = Router::new().fallback(handle).with_state(mock);
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind fixture listener");
        let addr = listener.local_addr().expect("fixture address");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            addr,
            task,
            requests,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("requests").clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handle(State(mock): State<Mock>, request: Request<Body>) -> Response<Body> {
    let path = request.uri().path().to_owned();
    let headers = request
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    mock.requests.lock().expect("requests").push(Recorded {
        path,
        headers,
        body,
    });
    let reply = {
        let mut replies = mock.replies.lock().expect("replies");
        if replies.len() > 1 {
            replies.pop_front().expect("reply")
        } else {
            replies.front().cloned().expect("reply")
        }
    };
    respond(reply)
}

fn respond(reply: Reply) -> Response<Body> {
    match reply {
        Reply::Audio(chunks) => response(200, Some("audio/pcm"), chunks.concat()),
        Reply::Json(status, body) => response(
            status,
            Some("application/json"),
            body.to_string().into_bytes(),
        ),
        Reply::Raw(status, content_type, body) => response(status, content_type, body),
        Reply::Cut(chunk) => {
            let first =
                stream::once(
                    async move { Ok::<_, std::io::Error>(axum::body::Bytes::from(chunk)) },
                );
            let rest = stream::once(async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Err(std::io::Error::other("service broke the stream"))
            });
            builder(200, Some("audio/pcm"))
                .body(Body::from_stream(first.chain(rest)))
                .expect("cut response")
        }
        Reply::Stall(chunk) => {
            let first =
                stream::once(
                    async move { Ok::<_, std::io::Error>(axum::body::Bytes::from(chunk)) },
                );
            let rest = stream::pending::<Result<axum::body::Bytes, std::io::Error>>();
            builder(200, Some("audio/pcm"))
                .body(Body::from_stream(first.chain(rest)))
                .expect("stall response")
        }
    }
}

fn builder(status: u16, content_type: Option<&str>) -> axum::http::response::Builder {
    let builder = Response::builder().status(StatusCode::from_u16(status).expect("status"));
    match content_type {
        Some(content_type) => builder.header(
            "content-type",
            HeaderValue::from_str(content_type).expect("content type"),
        ),
        None => builder,
    }
}

fn response(status: u16, content_type: Option<&str>, body: Vec<u8>) -> Response<Body> {
    builder(status, content_type)
        .body(Body::from(body))
        .expect("fixture response")
}

async fn silent_server() -> TestServer {
    let app = Router::new().fallback(|| async { std::future::pending::<Response<Body>>().await });
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind silent listener");
    let addr = listener.local_addr().expect("silent address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer {
        addr,
        task,
        requests: Arc::new(Mutex::new(Vec::new())),
    }
}

// ---------------------------------------------------------------------------
// Authorization double
// ---------------------------------------------------------------------------

struct FakeState {
    account: bool,
    key: Option<String>,
    unresolved: Option<String>,
    configured_error: Option<String>,
    revoke: RevocationSignal,
    rejected: Vec<String>,
}

struct FakeAuth {
    base: String,
    inner: Arc<Mutex<FakeState>>,
}

impl FakeAuth {
    fn new(base: String, account: bool, key: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            base,
            inner: Arc::new(Mutex::new(FakeState {
                account,
                key: key.map(str::to_owned),
                unresolved: None,
                configured_error: None,
                revoke: RevocationSignal::new(),
                rejected: Vec::new(),
            })),
        })
    }

    fn set(&self, change: impl FnOnce(&mut FakeState)) {
        change(&mut self.inner.lock().expect("fake state"));
    }

    fn revoke(&self) -> RevocationSignal {
        self.inner.lock().expect("fake state").revoke.clone()
    }

    fn rejected(&self) -> Vec<String> {
        self.inner.lock().expect("fake state").rejected.clone()
    }

    fn endpoint(&self) -> String {
        format!("{}{PATH}", self.base)
    }
}

#[async_trait]
impl SynthesisAuthorizer for FakeAuth {
    fn candidates(&self, request: &DeepSeekAuthRequest) -> Vec<DeepSeekAuthEntry> {
        let DeepSeekAuthBilling::Kind(kind) = request.billing else {
            return Vec::new();
        };
        let state = self.inner.lock().expect("fake state");
        match kind {
            DeepSeekAuthKind::Account => match &state.unresolved {
                Some(error) => vec![DeepSeekAuthEntry::Unresolved(DeepSeekAuthUnresolved {
                    kind,
                    unresolved: DeepSeekAuthUnresolvedKind::Connection,
                    error: error.clone(),
                })],
                None => vec![DeepSeekAuthEntry::Candidate(DeepSeekAuthCandidate {
                    kind,
                    endpoint: self.endpoint(),
                    reference: None,
                    owner: None,
                })],
            },
            DeepSeekAuthKind::ApiKey => vec![DeepSeekAuthEntry::Candidate(DeepSeekAuthCandidate {
                kind,
                endpoint: self.endpoint(),
                reference: None,
                owner: None,
            })],
        }
    }

    async fn configured(
        &self,
        candidate: &DeepSeekAuthCandidate,
    ) -> Result<bool, DeepSeekAuthError> {
        let state = self.inner.lock().expect("fake state");
        if let Some(message) = &state.configured_error {
            return Err(DeepSeekAuthError::new(
                DeepSeekAuthErrorCode::CredentialStore,
                message.clone(),
            ));
        }
        match candidate.kind {
            DeepSeekAuthKind::Account => Ok(state.account),
            DeepSeekAuthKind::ApiKey => Ok(state.key.is_some()),
        }
    }

    async fn authorize(
        &self,
        request: &DeepSeekAuthRequest,
    ) -> Result<Option<AuthorizedCall>, DeepSeekAuthError> {
        let DeepSeekAuthBilling::Kind(kind) = request.billing else {
            return Ok(None);
        };
        let state = self.inner.lock().expect("fake state");
        if let Some(message) = state.configured_error.clone() {
            return Err(DeepSeekAuthError::new(
                DeepSeekAuthErrorCode::CredentialStore,
                message,
            ));
        }
        match kind {
            DeepSeekAuthKind::Account => {
                if !state.account {
                    return Ok(None);
                }
                let mut headers = BTreeMap::new();
                headers.insert("x-dsh-auth-token".to_owned(), "account-token".to_owned());
                let inner = Arc::clone(&self.inner);
                let endpoint = self.endpoint();
                let rejected = endpoint.clone();
                let reject: Reject = Arc::new(move || {
                    let inner = Arc::clone(&inner);
                    let rejected = rejected.clone();
                    Box::pin(async move {
                        inner.lock().expect("fake state").rejected.push(rejected);
                    })
                });
                Ok(Some(
                    AuthorizedCall::new(kind, endpoint, headers)
                        .with_revoked(state.revoke.clone())
                        .with_reject(reject),
                ))
            }
            DeepSeekAuthKind::ApiKey => {
                let Some(key) = state.key.clone() else {
                    return Ok(None);
                };
                if key.trim().is_empty() {
                    return Err(DeepSeekAuthError::new(
                        DeepSeekAuthErrorCode::InvalidCredential,
                        "DEEPSEEK_API_KEY is blank; set DEEPSEEK_API_KEY to the raw key",
                    ));
                }
                let mut headers = BTreeMap::new();
                headers.insert("authorization".to_owned(), format!("Bearer {key}"));
                Ok(Some(AuthorizedCall::new(kind, self.endpoint(), headers)))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Harness {
    provider: Arc<DeepSeekSynthesis>,
    auth: Arc<FakeAuth>,
    registry: Arc<TextToSpeech>,
    _registration: DeepSeekRegistration,
}

async fn mount(server: &TestServer, auth: Arc<FakeAuth>, idle_timeout_ms: u64) -> Harness {
    let config = DeepSeekTtsConfig {
        provider_id: "deepseek-tts".to_owned(),
        idle_timeout_ms,
    };
    let provider = DeepSeekSynthesis::with_authorizer(auth.clone(), config).expect("provider");
    let registry = TextToSpeech::new(TextToSpeechConfig {
        default_provider: "deepseek-tts".to_owned(),
        voice: None,
    });
    let registration = provider.register(&registry).expect("register");
    provider.refresh().await;
    let _ = server;
    Harness {
        provider,
        auth,
        registry,
        _registration: registration,
    }
}

fn stream_of(registry: &Arc<TextToSpeech>, text: &str, voice: Option<&str>) -> SynthesisStream {
    let spec = registry
        .resolve(SynthesisRequest {
            text: text.to_owned(),
            voice: voice.map(str::to_owned),
        })
        .expect("resolve");
    registry
        .synthesize(&spec, CancellationToken::new())
        .expect("synthesize")
}

async fn spoken(
    registry: &Arc<TextToSpeech>,
    text: &str,
    voice: Option<&str>,
) -> Result<Vec<u8>, SpeechSynthesisError> {
    let mut stream = stream_of(registry, text, voice);
    let mut audio = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => audio.extend(chunk),
            Err(error) => return Err(error),
        }
    }
    Ok(audio)
}

fn unavailable() -> SynthesisAvailability {
    SynthesisAvailability::Unavailable {
        reason: SynthesisUnavailableReason::SignInRequired,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sends_text_and_named_voice_with_the_account_first_and_streams_audio() {
    let server = TestServer::start(vec![Reply::Audio(vec![vec![1, 2], vec![3, 4]])]).await;
    let harness = mount(
        &server,
        FakeAuth::new(server.url(), true, Some("sk-key")),
        30_000,
    )
    .await;
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );
    let snapshot = harness.registry.snapshot();
    let view = &snapshot.providers[0];
    assert_eq!(view.info.name, "DeepSeek");
    assert_eq!(
        view.info.location,
        dsh_text_to_speech::ProviderLocation::Cloud
    );
    assert_eq!(view.info.audio.sample_rate, 24_000);
    assert_eq!(view.info.max_characters, 5_000);
    assert_eq!(view.info.voices, vec!["stella", "tide"]);
    assert_eq!(view.voice, "stella");
    assert_eq!(
        spoken(&harness.registry, "朗读这一段", Some("tide"))
            .await
            .expect("audio"),
        vec![1, 2, 3, 4]
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, PATH);
    assert_eq!(requests[0].headers["x-dsh-auth-token"], "account-token");
    assert!(!requests[0].headers.contains_key("authorization"));
    assert_eq!(
        requests[0].body,
        json!({"text": "朗读这一段", "voice_id": "tide", "format": "pcm", "filter_markdown": false})
    );
}

#[tokio::test]
async fn falls_back_to_the_api_key_and_speaks_in_its_first_voice() {
    let server = TestServer::start(vec![Reply::Audio(vec![vec![9, 9]])]).await;
    let harness = mount(
        &server,
        FakeAuth::new(server.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );
    assert_eq!(
        spoken(&harness.registry, "你好", None)
            .await
            .expect("audio"),
        vec![9, 9]
    );
    let requests = server.requests();
    assert_eq!(requests[0].headers["authorization"], "Bearer sk-key");
    assert!(!requests[0].headers.contains_key("x-dsh-auth-token"));
    assert_eq!(requests[0].body["voice_id"], "stella");
}

#[tokio::test]
async fn waits_for_a_credential_without_contacting_the_service() {
    let server = TestServer::start(vec![Reply::Audio(vec![vec![1, 1]])]).await;
    let harness = mount(&server, FakeAuth::new(server.url(), false, None), 30_000).await;
    assert_eq!(harness.provider.availability().snapshot(), unavailable());
    let refused = spoken(&harness.registry, "你好", None)
        .await
        .expect_err("no credential");
    assert_eq!(refused.code, SynthesisFailureCode::SignInRequired);
    assert_eq!(
        refused.message,
        "Cloud synthesis requires a DeepSeek account sign-in or a DeepSeek API key"
    );
    harness
        .auth
        .set(|state| state.key = Some("sk-key".to_owned()));
    harness.provider.refresh().await;
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );
    harness.auth.set(|state| {
        state.key = None;
        state.account = true;
    });
    harness.provider.refresh().await;
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn stops_at_an_account_deployment_whose_settings_do_not_resolve() {
    let server = TestServer::start(vec![Reply::Audio(vec![vec![1, 1]])]).await;
    let harness = mount(
        &server,
        FakeAuth::new(server.url(), true, Some("sk-key")),
        30_000,
    )
    .await;
    harness
        .auth
        .set(|state| state.unresolved = Some("bad account settings".to_owned()));
    harness.provider.refresh().await;
    let expected = "The DeepSeek account connection does not resolve: bad account settings";
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Failed {
            message: expected.to_owned()
        }
    );
    let refused = spoken(&harness.registry, "你好", None)
        .await
        .expect_err("unresolved account");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceError);
    assert_eq!(refused.message, expected);
    harness
        .auth
        .set(|state| state.unresolved = Some("settings offline".to_owned()));
    harness.provider.refresh().await;
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Failed {
            message: "The DeepSeek account connection does not resolve: settings offline"
                .to_owned()
        }
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn reports_an_unusable_api_key_and_a_credential_store_failure() {
    let server = TestServer::start(vec![Reply::Audio(vec![vec![1, 1]])]).await;
    let blank = mount(
        &server,
        FakeAuth::new(server.url(), false, Some("   ")),
        30_000,
    )
    .await;
    assert_eq!(
        blank.provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );
    let refused = spoken(&blank.registry, "你好", None)
        .await
        .expect_err("blank key");
    assert_eq!(refused.code, SynthesisFailureCode::ApiKeyInvalid);
    assert!(refused.message.contains("DEEPSEEK_API_KEY is blank"));

    let locked = mount(&server, FakeAuth::new(server.url(), false, None), 30_000).await;
    locked
        .auth
        .set(|state| state.configured_error = Some("keychain locked".to_owned()));
    locked.provider.refresh().await;
    assert_eq!(
        locked.provider.availability().snapshot(),
        SynthesisAvailability::Failed {
            message: "keychain locked".to_owned()
        }
    );
    let refused = spoken(&locked.registry, "你好", None)
        .await
        .expect_err("store failure");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceUnavailable);
    assert_eq!(
        refused.message,
        "Cloud synthesis request failed: keychain locked"
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn invalidates_a_rejected_account_sign_in_and_reports_a_rejected_api_key() {
    let server = TestServer::start(vec![Reply::Json(
        401,
        json!({"error": {"message": "Authentication Fails (invalid dsh token)"}}),
    )])
    .await;
    let account = mount(&server, FakeAuth::new(server.url(), true, None), 30_000).await;
    let refused = spoken(&account.registry, "你好", None)
        .await
        .expect_err("rejected account");
    assert_eq!(refused.code, SynthesisFailureCode::SignInRequired);
    assert_eq!(
        refused.message,
        "The DeepSeek account sign-in was rejected (HTTP 401)"
    );
    assert_eq!(
        account.auth.rejected(),
        vec![format!("{}{PATH}", server.url())]
    );

    let keyed = mount(
        &server,
        FakeAuth::new(server.url(), false, Some("sk-wrong")),
        30_000,
    )
    .await;
    let refused = spoken(&keyed.registry, "你好", None)
        .await
        .expect_err("rejected key");
    assert_eq!(refused.code, SynthesisFailureCode::ApiKeyInvalid);
    assert_eq!(
        refused.message,
        "The DeepSeek API key was rejected (HTTP 401)"
    );
}

#[tokio::test]
async fn classifies_a_service_failure_an_empty_reply_and_an_unreachable_service() {
    let busy = TestServer::start(vec![Reply::Json(
        503,
        json!({"error": {"message": "busy"}}),
    )])
    .await;
    let keyed = mount(
        &busy,
        FakeAuth::new(busy.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    let refused = spoken(&keyed.registry, "你好", None)
        .await
        .expect_err("busy");
    assert_eq!(refused.code, SynthesisFailureCode::RateLimited);
    assert_eq!(refused.message, "Cloud synthesis failed: HTTP 503: busy");
    assert_eq!(busy.requests().len(), 1);

    let empty = TestServer::start(vec![Reply::Audio(vec![])]).await;
    let mute = mount(
        &empty,
        FakeAuth::new(empty.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    let refused = spoken(&mute.registry, "你好", None)
        .await
        .expect_err("empty");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceError);
    assert_eq!(refused.message, "Cloud synthesis returned no audio");

    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind free port");
    let addr = listener.local_addr().expect("free address");
    drop(listener);
    let offline = mount(
        &empty,
        FakeAuth::new(format!("http://{addr}"), false, Some("sk-key")),
        30_000,
    )
    .await;
    let refused = spoken(&offline.registry, "你好", None)
        .await
        .expect_err("unreachable");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceUnavailable);
    assert!(
        refused
            .message
            .starts_with("Cloud synthesis request failed:")
    );
}

#[tokio::test]
async fn keeps_the_audio_delivered_before_a_midway_break_and_reports_it() {
    let server = TestServer::start(vec![Reply::Cut(vec![5, 6])]).await;
    let harness = mount(
        &server,
        FakeAuth::new(server.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    let mut stream = stream_of(&harness.registry, "你好", None);
    assert_eq!(
        stream.next().await.expect("first").expect("chunk"),
        vec![5, 6]
    );
    let refused = stream.next().await.expect("terminal").expect_err("break");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceError);
    assert_eq!(
        refused.message,
        "Cloud synthesis audio ended early after 2 bytes"
    );
}

#[tokio::test]
async fn gives_up_after_the_idle_interval_before_and_between_chunks() {
    let silent = silent_server().await;
    let waiting = mount(
        &silent,
        FakeAuth::new(silent.url(), false, Some("sk-key")),
        40,
    )
    .await;
    let refused = spoken(&waiting.registry, "你好", None)
        .await
        .expect_err("silent");
    assert_eq!(refused.code, SynthesisFailureCode::Timeout);
    assert_eq!(refused.message, "No audio arrived within 40 ms");

    let slow = TestServer::start(vec![Reply::Stall(vec![7, 8])]).await;
    let stuck = mount(&slow, FakeAuth::new(slow.url(), false, Some("sk-key")), 40).await;
    let mut stream = stream_of(&stuck.registry, "你好", None);
    assert_eq!(
        stream.next().await.expect("first").expect("chunk"),
        vec![7, 8]
    );
    let refused = stream.next().await.expect("terminal").expect_err("stall");
    assert_eq!(refused.code, SynthesisFailureCode::Timeout);
}

#[tokio::test]
async fn ends_the_request_on_caller_cancel_consumer_stop_and_account_sign_out() {
    let hanging = TestServer::start(vec![Reply::Stall(vec![1, 2])]).await;
    let harness = mount(&hanging, FakeAuth::new(hanging.url(), true, None), 30_000).await;
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );

    let caller = CancellationToken::new();
    let spec = harness
        .registry
        .resolve(SynthesisRequest {
            text: "a".to_owned(),
            voice: None,
        })
        .expect("resolve");
    let mut cancelled = harness
        .registry
        .synthesize(&spec, caller.clone())
        .expect("synthesize");
    assert_eq!(
        cancelled.next().await.expect("first").expect("chunk"),
        vec![1, 2]
    );
    caller.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(1), cancelled.next())
            .await
            .expect("cancel settles")
            .is_none()
    );

    let mut stopped = stream_of(&harness.registry, "b", None);
    assert_eq!(
        stopped.next().await.expect("first").expect("chunk"),
        vec![1, 2]
    );
    drop(stopped);

    let mut signed_out = stream_of(&harness.registry, "c", None);
    assert_eq!(
        signed_out.next().await.expect("first").expect("chunk"),
        vec![1, 2]
    );
    harness.auth.revoke().revoke();
    let refused = signed_out
        .next()
        .await
        .expect("terminal")
        .expect_err("sign out");
    assert_eq!(refused.code, SynthesisFailureCode::SignInRequired);
    assert_eq!(
        refused.message,
        "The DeepSeek account signed out during synthesis"
    );
}

#[tokio::test]
async fn reports_json_under_200_and_bounds_error_bodies() {
    let described = TestServer::start(vec![Reply::Json(
        200,
        json!({"error": {"message": "x".repeat(300)}}),
    )])
    .await;
    let described_host = mount(
        &described,
        FakeAuth::new(described.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    let refused = spoken(&described_host.registry, "你好", None)
        .await
        .expect_err("json under 200");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceError);
    assert_eq!(
        refused.message,
        format!("Cloud synthesis failed: HTTP 200: {}", "x".repeat(200))
    );

    let page = TestServer::start(vec![Reply::Raw(
        502,
        None,
        b"<html>bad gateway</html>".to_vec(),
    )])
    .await;
    let page_host = mount(
        &page,
        FakeAuth::new(page.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    let refused = spoken(&page_host.registry, "你好", None)
        .await
        .expect_err("gateway page");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceError);
    assert_eq!(refused.message, "Cloud synthesis failed: HTTP 502");

    let shapeless = TestServer::start(vec![Reply::Json(503, json!({"detail": "busy"}))]).await;
    let shapeless_host = mount(
        &shapeless,
        FakeAuth::new(shapeless.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    let refused = spoken(&shapeless_host.registry, "你好", None)
        .await
        .expect_err("shapeless body");
    assert_eq!(refused.code, SynthesisFailureCode::RateLimited);
    assert_eq!(refused.message, "Cloud synthesis failed: HTTP 503");

    let huge = TestServer::start(vec![Reply::Raw(500, None, vec![b'y'; 17 * 1024])]).await;
    let huge_host = mount(
        &huge,
        FakeAuth::new(huge.url(), false, Some("sk-key")),
        30_000,
    )
    .await;
    let refused = spoken(&huge_host.registry, "你好", None)
        .await
        .expect_err("oversized body");
    assert_eq!(refused.code, SynthesisFailureCode::ServiceError);
    assert_eq!(refused.message, "Cloud synthesis failed: HTTP 500");
}

#[tokio::test]
async fn withdrawing_the_registration_stops_the_provider_and_its_availability() {
    let server = TestServer::start(vec![Reply::Audio(vec![vec![1, 1]])]).await;
    let harness = mount(&server, FakeAuth::new(server.url(), true, None), 30_000).await;
    assert_eq!(
        harness.provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );
    let provider = Arc::clone(&harness.provider);
    let registry = Arc::clone(&harness.registry);
    let Harness { _registration, .. } = harness;
    _registration.dispose().await;
    assert!(registry.snapshot().providers.is_empty());
    provider.refresh().await;
    assert_eq!(
        provider.availability().snapshot(),
        SynthesisAvailability::Ready
    );
    let error = registry
        .resolve(SynthesisRequest {
            text: "x".to_owned(),
            voice: None,
        })
        .expect_err("withdrawn");
    assert!(error.to_string().contains("unavailable"));
}
