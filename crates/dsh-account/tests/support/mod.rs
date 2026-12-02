//! Shared fixtures: a scripted HTTP transport, a credential store that can fail
//! on demand, and the deployment every test runs against.
#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_account::{
    AccountClientMetadata, AccountConfig, AuthTransport, DeepSeekAccount, GrantStore,
    PlatformRequest, PlatformResponse, TransportError,
};
use dsh_credentials::{
    CredentialKey, CredentialProviderConfig, CredentialRecord, CredentialRecordInfo,
    CredentialsError, LocalCredentialProvider, ResolvedCredential,
};
use serde_json::{Value, json};

/// The Platform origin every test signs in against.
pub const ORIGIN: &str = "http://127.0.0.1:4711";
/// The browser-visible loopback origin the callback arrives on.
pub const CALLBACK_ORIGIN: &str = "http://127.0.0.1:4712";
/// A private inference origin the account grant may authenticate.
pub const INFERENCE_ORIGIN: &str = "https://inference.example.test";

/// One scripted response.
#[derive(Clone, Debug)]
pub struct Reply {
    /// HTTP status.
    pub status: u16,
    /// Response body.
    pub body: String,
    /// Whether the transport itself fails (no response at all).
    pub fails: bool,
    /// Delay before the response arrives.
    pub delay_ms: u64,
}

impl Reply {
    /// A `200` answer carrying one JSON body.
    #[must_use]
    pub fn body(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            fails: false,
            delay_ms: 0,
        }
    }

    /// A `200` answer carrying one successful envelope.
    #[must_use]
    pub fn data(payload: Value) -> Self {
        Self::body(envelope(payload))
    }

    /// One raw status with no body.
    #[must_use]
    pub fn status(status: u16) -> Self {
        Self {
            status,
            body: String::new(),
            fails: false,
            delay_ms: 0,
        }
    }

    /// A transport failure.
    #[must_use]
    pub fn fails() -> Self {
        Self {
            status: 0,
            body: String::new(),
            fails: true,
            delay_ms: 0,
        }
    }

    /// Arrive after `milliseconds`.
    #[must_use]
    pub fn delayed(mut self, milliseconds: u64) -> Self {
        self.delay_ms = milliseconds;
        self
    }
}

/// The `{code: 0, data: {biz_code: 0, biz_data}}` envelope.
#[must_use]
pub fn envelope(payload: Value) -> String {
    json!({"code": 0, "data": {"biz_code": 0, "biz_data": payload}}).to_string()
}

/// The envelope with a non-zero business code.
#[must_use]
pub fn business_failure(code: i64) -> String {
    json!({"code": 0, "data": {"biz_code": code, "biz_data": null}}).to_string()
}

/// One successful initialization answer.
#[must_use]
pub fn initialization(authorize_id: &str, expires_in: f64) -> Reply {
    Reply::data(json!({
        "authorize_url": format!("{ORIGIN}/dsh/authorize?authorize_id={authorize_id}"),
        "authorize_id": authorize_id,
        "expires_in": expires_in,
    }))
}

/// One successful exchange answer.
#[must_use]
pub fn exchange(token: &str) -> Reply {
    Reply::data(json!({
        "token": token,
        "authorized_url": format!("{ORIGIN}/dsh/authorized?result=a%2Fb&locale=zh_CN"),
        "user": null,
    }))
}

/// A scripted transport: every request is recorded, every answer comes from the
/// queue, and an exhausted queue keeps answering with the fallback.
#[derive(Debug, Default)]
pub struct MockTransport {
    replies: Mutex<VecDeque<Reply>>,
    fallback: Mutex<Option<Reply>>,
    requests: Mutex<Vec<PlatformRequest>>,
}

impl MockTransport {
    /// A transport with `replies`, then a failing fallback.
    #[must_use]
    pub fn new(replies: Vec<Reply>) -> Arc<Self> {
        let transport = Self::default();
        for reply in replies {
            transport.push(reply);
        }
        Arc::new(transport)
    }

    /// A transport that answers every request with `reply`.
    #[must_use]
    pub fn always(reply: Reply) -> Arc<Self> {
        let transport = Self::default();
        *transport
            .fallback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reply);
        Arc::new(transport)
    }

    /// Queue one more answer.
    pub fn push(&self, reply: Reply) {
        self.replies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(reply);
    }

    /// Every request this transport answered, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<PlatformRequest> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Every request whose URL ends with `suffix`.
    #[must_use]
    pub fn requests_to(&self, suffix: &str) -> Vec<PlatformRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.url.ends_with(suffix))
            .collect()
    }

    /// The request bodies of every request whose URL ends with `suffix`.
    #[must_use]
    pub fn bodies_to(&self, suffix: &str) -> Vec<Value> {
        self.requests_to(suffix)
            .iter()
            .filter_map(PlatformRequest::json_body)
            .collect()
    }
}

#[async_trait]
impl AuthTransport for MockTransport {
    async fn execute(&self, request: PlatformRequest) -> Result<PlatformResponse, TransportError> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request);
        let reply = self
            .replies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .or_else(|| {
                self.fallback
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            });
        let Some(reply) = reply else {
            panic!("the mock transport has no scripted reply left");
        };
        if reply.delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(reply.delay_ms)).await;
        }
        if reply.fails {
            return Err(TransportError::new("scripted transport failure"));
        }
        Ok(PlatformResponse::new(reply.status, reply.body))
    }
}

/// A file-backed credential store with switches for the failures a host meets.
#[derive(Debug)]
pub struct TestStore {
    provider: Mutex<LocalCredentialProvider>,
    reads_fail: AtomicBool,
    writes_fail: AtomicBool,
    deletes_fail: AtomicBool,
    writes: AtomicUsize,
    path: std::path::PathBuf,
}

impl TestStore {
    /// Open a store in `dir`.
    #[must_use]
    pub fn open(dir: &std::path::Path) -> Arc<Self> {
        let path = dir.join("credentials.yaml");
        let provider = LocalCredentialProvider::open(
            CredentialProviderConfig::for_path(&path).without_watch(),
        )
        .expect("the store opens");
        Arc::new(Self {
            provider: Mutex::new(provider),
            reads_fail: AtomicBool::new(false),
            writes_fail: AtomicBool::new(false),
            deletes_fail: AtomicBool::new(false),
            writes: AtomicUsize::new(0),
            path,
        })
    }

    /// Fail every read from now on.
    pub fn fail_reads(&self, fail: bool) {
        self.reads_fail.store(fail, Ordering::Release);
    }

    /// Fail every record write from now on.
    pub fn fail_writes(&self, fail: bool) {
        self.writes_fail.store(fail, Ordering::Release);
    }

    /// Fail every record deletion from now on.
    pub fn fail_deletes(&self, fail: bool) {
        self.deletes_fail.store(fail, Ordering::Release);
    }

    /// How many record writes were admitted.
    #[must_use]
    pub fn writes(&self) -> usize {
        self.writes.load(Ordering::Acquire)
    }

    /// Seed one record directly, as an earlier host run would have left it.
    pub fn seed(&self, key: &CredentialKey, record: CredentialRecord) {
        self.provider
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .modify_record(key, |_current| Ok(Some(record)))
            .expect("the seeded record is written");
    }

    /// Read one record back.
    #[must_use]
    pub fn read(&self, key: &CredentialKey) -> Option<CredentialRecord> {
        self.provider
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read_record(key)
    }

    /// Remove one record directly, as another process sharing the store would.
    pub fn remove(&self, key: &CredentialKey) {
        self.provider
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .delete_record(key)
            .expect("the record is removed");
    }

    /// The persisted document text.
    #[must_use]
    pub fn document(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap_or_default()
    }
}

fn failed() -> CredentialsError {
    CredentialsError::new(
        "CREDENTIALS_IO",
        "credentials-local: scripted store failure",
    )
}

impl GrantStore for TestStore {
    fn read_record(
        &self,
        key: &CredentialKey,
    ) -> Result<Option<CredentialRecord>, CredentialsError> {
        if self.reads_fail.load(Ordering::Acquire) {
            return Err(failed());
        }
        Ok(self
            .provider
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read_record(key))
    }

    fn describe_record(
        &self,
        key: &CredentialKey,
    ) -> Result<CredentialRecordInfo, CredentialsError> {
        if self.reads_fail.load(Ordering::Acquire) {
            return Err(failed());
        }
        Ok(self
            .provider
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .describe_record(key))
    }

    fn modify_record(
        &self,
        key: &CredentialKey,
        mutate: &mut dyn FnMut(Option<&CredentialRecord>) -> Option<CredentialRecord>,
    ) -> Result<Option<CredentialRecord>, CredentialsError> {
        if self.writes_fail.load(Ordering::Acquire) {
            return Err(failed());
        }
        let mut provider = self
            .provider
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = provider.modify_record(key, |current| Ok(mutate(current)));
        if result.is_ok() {
            self.writes.fetch_add(1, Ordering::AcqRel);
        }
        result
    }

    fn delete_record(&self, key: &CredentialKey) -> Result<(), CredentialsError> {
        if self.deletes_fail.load(Ordering::Acquire) {
            return Err(failed());
        }
        self.provider
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .delete_record(key)
    }
}

/// An in-memory API-key source.
#[derive(Debug, Default)]
pub struct TestKeys {
    values: Mutex<BTreeMap<String, String>>,
    reads_fail: AtomicBool,
}

impl TestKeys {
    /// A source over these reference/value pairs.
    #[must_use]
    pub fn new(values: &[(&str, &str)]) -> Arc<Self> {
        let keys = Self::default();
        for (name, value) in values {
            keys.values
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert((*name).to_owned(), (*value).to_owned());
        }
        Arc::new(keys)
    }

    /// Fail every read from now on.
    pub fn fail_reads(&self, fail: bool) {
        self.reads_fail.store(fail, Ordering::Release);
    }
}

impl dsh_account::CredentialSource for TestKeys {
    fn resolve(
        &self,
        reference: &dsh_credentials::CredentialRef,
    ) -> Result<Option<ResolvedCredential>, CredentialsError> {
        if self.reads_fail.load(Ordering::Acquire) {
            return Err(failed());
        }
        Ok(self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(reference.as_str())
            .map(|value| ResolvedCredential {
                value: value.clone(),
                source: "file".to_owned(),
            }))
    }

    fn configured(
        &self,
        reference: &dsh_credentials::CredentialRef,
    ) -> Result<bool, CredentialsError> {
        if self.reads_fail.load(Ordering::Acquire) {
            return Err(failed());
        }
        Ok(self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(reference.as_str()))
    }
}

/// The deployment every test mounts with: loopback Platform HTTP, a private
/// inference origin, a one-millisecond logout retry, and a fixed device.
#[must_use]
pub fn config() -> AccountConfig {
    AccountConfig::for_platform_origin(ORIGIN)
        .with_inference_origin(INFERENCE_ORIGIN)
        .with_logout_retries(5, 1)
        .with_request_timeout_ms(5_000)
        .with_device(fixed_device())
}

/// A host-independent device identity.
#[must_use]
pub fn fixed_device() -> dsh_account::DeviceIdentity {
    dsh_account::DeviceIdentity::detect().with_os_version("test 1.0")
}

/// The caller identity every test sends.
#[must_use]
pub fn client(locale: &str) -> AccountClientMetadata {
    AccountClientMetadata::new("1.2.3", locale, 28_800)
}

/// Mount one account service.
#[must_use]
pub fn mount(
    config: AccountConfig,
    transport: Arc<MockTransport>,
    store: Arc<TestStore>,
) -> DeepSeekAccount {
    DeepSeekAccount::mount(config, transport, store).expect("the service mounts")
}

/// The grant record a successful sign-in writes.
#[must_use]
pub fn seeded_grant(token: &str, issuer: &str) -> CredentialRecord {
    dsh_account::StoredGrant::new(token, issuer).record()
}

/// Run `until` returns true, yielding so background tasks progress.
pub async fn until(mut check: impl FnMut() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    assert!(check(), "the condition never became true");
}
