//! DeepSeek request authentication: the two credential kinds behind one
//! request-authorization operation.
//!
//! Port of `packages/account/deepseek-auth/src/index.ts` (`DeepSeekAuth`,
//! `ctx.deepseekAuth`). A consumer names the kinds its API accepts and the
//! billing its settings choose; the service orders the kinds, binds each to the
//! deployment its credential belongs to, and releases the request headers of the
//! first kind that has a credential.
//!
//! ## Contract highlights
//!
//! - **Consumers declare what their API accepts.** A kind outside `accepts` is
//!   never a candidate, so widening an API's support is one list edit.
//! - **A credential is bound to its deployment.** A kind serves an absolute URL
//!   only when the URL is under the origin of that kind's deployment and embeds
//!   no credentials; a key is never sent to another origin.
//! - **Nothing is read until a credential is needed.** `candidates()` reads no
//!   store; `configured()` checks presence only; `resolve()` reads the value.
//! - **A broken deployment stops the operation.** An unresolved kind raises
//!   `UNRESOLVED_CONNECTION` instead of silently trying a later kind.
//!
//! ## Port-only decisions
//!
//! 1. **Billing order** reproduces the oracle's `auto` rows exactly, including
//!    the fallback from the account route to the API key.
//! 2. **Candidate handlessness.** The oracle returns candidate objects with
//!    `configured()`/`resolve()` methods. The port returns inspectable entries
//!    and puts the two reads on the service, so a test can assert the full
//!    candidate list without resolving anything.
//! 3. **The launch environment** is passed in ([`DeepSeekAuth::with_base_url`])
//!    instead of being read from a Cordis launch-environment service.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use dsh_credentials::{
    ApiKeyCheck, CredentialRef, CredentialsError, LocalCredentialProvider, ResolvedCredential,
    normalize_api_key,
};

use crate::account::DeepSeekAccount;
use crate::error::AccountError;
use crate::types::RejectFuture;

/// Base URL of the official DeepSeek API.
pub const OFFICIAL_BASE_URL: &str = "https://api.deepseek.com";
/// Credential reference the official API key is read under.
pub const DEEPSEEK_API_KEY_REF: &str = "DEEPSEEK_API_KEY";
/// Launch-environment variable naming the DeepSeek deployment the model routes default to.
pub const DEEPSEEK_BASE_URL_ENV: &str = "DEEPSEEK_BASE_URL";
/// Provider route the API-key model plugin connects.
pub const API_KEY_ROUTE: &str = "deepseek-official";
/// Provider route the account model plugin connects.
pub const ACCOUNT_ROUTE: &str = "deepseek-account";

/// A way to authenticate a DeepSeek API request: the API key, or the account sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeepSeekAuthKind {
    /// A stored API key.
    ApiKey,
    /// The account sign-in.
    Account,
}

impl DeepSeekAuthKind {
    /// The wire tag.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api-key",
            Self::Account => "account",
        }
    }
}

impl fmt::Display for DeepSeekAuthKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Which credential pays for an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepSeekAuthBilling {
    /// Follow the conversation's model route.
    Auto,
    /// One kind only.
    Kind(DeepSeekAuthKind),
}

/// Request header an API key is sent in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepSeekApiKeyHeader {
    /// `Authorization: Bearer <key>`.
    Authorization,
    /// `x-api-key: <key>`.
    XApiKey,
}

impl DeepSeekApiKeyHeader {
    /// The header name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authorization => "authorization",
            Self::XApiKey => "x-api-key",
        }
    }
}

/// The deployment the credential of one kind belongs to and, for the API key,
/// where the key is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepSeekAuthConnection {
    /// Base URL of the deployment; the credential is sent only under its origin.
    pub base_url: String,
    /// API key only: the credential reference the key is read under.
    pub reference: Option<CredentialRef>,
    /// API key only: the owner prefixed to the diagnostic of an unusable key.
    pub owner: Option<String>,
}

impl DeepSeekAuthConnection {
    /// A connection to `base_url` reading `DEEPSEEK_API_KEY` unless another
    /// reference is named later.
    #[must_use]
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.to_owned(),
            reference: None,
            owner: None,
        }
    }

    /// Read the API key under `reference`.
    #[must_use]
    pub fn with_reference(mut self, reference: CredentialRef) -> Self {
        self.reference = Some(reference);
        self
    }

    /// Prefix this owner to the diagnostic of an unusable key.
    #[must_use]
    pub fn with_owner(mut self, owner: &str) -> Self {
        self.owner = Some(owner.to_owned());
        self
    }
}

/// Where one request goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepSeekAuthDestination {
    /// A path appended to the origin of the chosen kind's deployment.
    Path(String),
    /// One absolute URL the kind serves only under its own deployment origin.
    Url(String),
}

/// One DeepSeek API request that needs authentication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepSeekAuthRequest {
    /// Name of the requesting plugin, used in an unusable-key diagnostic.
    pub consumer: String,
    /// Kinds the destination API accepts.
    pub accepts: Vec<DeepSeekAuthKind>,
    /// Which credential pays; `Auto` when unset.
    pub billing: DeepSeekAuthBilling,
    /// Provider route of the model request this operation serves.
    pub route: Option<String>,
    /// Where the request goes.
    pub destination: DeepSeekAuthDestination,
    /// The caller's own connection of a kind, used in place of the connected one.
    pub connections: BTreeMap<DeepSeekAuthKind, DeepSeekAuthConnection>,
    /// Headers an API key is sent in; `authorization` when unset.
    pub api_key_headers: Vec<DeepSeekApiKeyHeader>,
}

impl DeepSeekAuthRequest {
    /// A request for one path with `auto` billing.
    #[must_use]
    pub fn new(consumer: &str, accepts: Vec<DeepSeekAuthKind>, path: &str) -> Self {
        Self {
            consumer: consumer.to_owned(),
            accepts,
            billing: DeepSeekAuthBilling::Auto,
            route: None,
            destination: DeepSeekAuthDestination::Path(path.to_owned()),
            connections: BTreeMap::new(),
            api_key_headers: Vec::new(),
        }
    }

    /// Bill one kind only.
    #[must_use]
    pub fn with_billing(mut self, billing: DeepSeekAuthBilling) -> Self {
        self.billing = billing;
        self
    }

    /// Serve a conversation on one model route.
    #[must_use]
    pub fn with_route(mut self, route: &str) -> Self {
        self.route = Some(route.to_owned());
        self
    }

    /// Send the API key in these headers.
    #[must_use]
    pub fn with_api_key_headers(mut self, headers: Vec<DeepSeekApiKeyHeader>) -> Self {
        self.api_key_headers = headers;
        self
    }
}

/// A kind the billing chose whose connection does not resolve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepSeekAuthUnresolvedKind {
    /// The connection a model route plugin registered, or the caller supplied.
    Connection,
    /// The launch-environment deployment of the account sign-in.
    Deployment,
}

impl DeepSeekAuthUnresolvedKind {
    /// The wire tag.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Deployment => "deployment",
        }
    }
}

/// One kind the billing chose whose connection does not resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepSeekAuthUnresolved {
    /// The kind that did not resolve.
    pub kind: DeepSeekAuthKind,
    /// What did not resolve.
    pub unresolved: DeepSeekAuthUnresolvedKind,
    /// The failure text.
    pub error: String,
}

impl DeepSeekAuthUnresolved {
    /// The `UNRESOLVED_CONNECTION` message the oracle words.
    #[must_use]
    pub fn message(&self) -> String {
        format!(
            "deepseek-auth: the {} {} does not resolve: {}",
            self.kind,
            self.unresolved.as_str(),
            self.error
        )
    }
}

/// One kind a request can authenticate with, in the order the billing chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepSeekAuthCandidate {
    /// The kind of credential.
    pub kind: DeepSeekAuthKind,
    /// Absolute URL a request authenticated with this kind is sent to.
    pub endpoint: String,
    /// API key only: the reference the key is read under.
    pub reference: Option<CredentialRef>,
    /// API key only: the owner prefixed to an unusable-key diagnostic.
    pub owner: Option<String>,
}

/// One entry of [`DeepSeekAuth::candidates`], first preferred.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepSeekAuthEntry {
    /// A kind bound to a destination.
    Candidate(DeepSeekAuthCandidate),
    /// A kind whose connection does not resolve.
    Unresolved(DeepSeekAuthUnresolved),
}

impl DeepSeekAuthEntry {
    /// The kind this entry names.
    #[must_use]
    pub fn kind(&self) -> DeepSeekAuthKind {
        match self {
            Self::Candidate(candidate) => candidate.kind,
            Self::Unresolved(unresolved) => unresolved.kind,
        }
    }

    /// The endpoint this entry is bound to.
    #[must_use]
    pub fn endpoint(&self) -> Option<&str> {
        match self {
            Self::Candidate(candidate) => Some(&candidate.endpoint),
            Self::Unresolved(_) => None,
        }
    }
}

/// The credential of one kind released for one request, ready to send.
#[derive(Clone)]
pub struct DeepSeekAuthorization {
    /// Kind of the credential.
    pub kind: DeepSeekAuthKind,
    /// Absolute URL the request is sent to.
    pub endpoint: String,
    /// Request headers carrying the credential.
    pub headers: BTreeMap<String, String>,
    /// API key only: the reference the key was read under.
    pub reference: Option<CredentialRef>,
    /// Aborts when the owner withdraws the credential while requests may carry it.
    pub revoked: Option<crate::signal::RevocationSignal>,
    reject: Option<Arc<dyn Fn() -> RejectFuture + Send + Sync>>,
}

impl fmt::Debug for DeepSeekAuthorization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The headers carry a secret: report their names, never their values.
        formatter
            .debug_struct("DeepSeekAuthorization")
            .field("kind", &self.kind)
            .field("endpoint", &self.endpoint)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("reference", &self.reference)
            .finish()
    }
}

impl DeepSeekAuthorization {
    /// Invalidate this exact credential after the destination rejected it.
    ///
    /// Storage failures are contained: the caller reports the destination's
    /// rejection, and the next rejection retries the removal.
    pub async fn reject(&self) {
        if let Some(reject) = &self.reject {
            reject().await;
        }
    }
}

/// Failure codes of [`DeepSeekAuthError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepSeekAuthErrorCode {
    /// A second connection of one kind.
    DuplicateConnection,
    /// The configured API key is blank or cannot travel in an HTTP header.
    InvalidCredential,
    /// The connection of the kind an operation reached does not resolve.
    UnresolvedConnection,
    /// The credential store itself failed (port-only: the oracle propagates the
    /// provider's own error, which this port keeps typed).
    CredentialStore,
}

impl DeepSeekAuthErrorCode {
    /// The wire tag.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DuplicateConnection => "DUPLICATE_CONNECTION",
            Self::InvalidCredential => "INVALID_CREDENTIAL",
            Self::UnresolvedConnection => "UNRESOLVED_CONNECTION",
            Self::CredentialStore => "CREDENTIAL_STORE",
        }
    }
}

/// A DeepSeek authentication failure; the message never contains a credential.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DeepSeekAuthError {
    /// The failure class.
    pub code: DeepSeekAuthErrorCode,
    /// What failed and what to change.
    pub message: String,
}

impl DeepSeekAuthError {
    /// Build one failure.
    #[must_use]
    pub fn new(code: DeepSeekAuthErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// The diagnostic for a configured API key that cannot be sent.
fn unusable_key(reason: &ApiKeyCheck, owner: &str, reference: &str) -> String {
    match reason.rejection() {
        Some(dsh_credentials::ApiKeyRejection::Empty) => format!(
            "{owner}: the API key resolved from {reference} is blank; set {reference} to the raw \
             key (the web Models page writes it) or export it in the launching environment"
        ),
        _ => format!(
            "{owner}: the API key resolved from {reference} contains characters no HTTP header \
             can carry; set {reference} to the raw key alone (the web Models page writes it)"
        ),
    }
}

/// Where an API key is read from.
pub trait CredentialSource: Send + Sync {
    /// Resolve one reference to its current value.
    ///
    /// # Errors
    ///
    /// Propagates a store failure.
    fn resolve(
        &self,
        reference: &CredentialRef,
    ) -> Result<Option<ResolvedCredential>, CredentialsError>;

    /// Whether resolving the reference would return a value.
    ///
    /// # Errors
    ///
    /// Propagates a store failure.
    fn configured(&self, reference: &CredentialRef) -> Result<bool, CredentialsError>;
}

impl CredentialSource for Mutex<LocalCredentialProvider> {
    fn resolve(
        &self,
        reference: &CredentialRef,
    ) -> Result<Option<ResolvedCredential>, CredentialsError> {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .resolve(reference)
    }

    fn configured(&self, reference: &CredentialRef) -> Result<bool, CredentialsError> {
        Ok(self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .describe(reference)?
            .configured)
    }
}

type ConnectionReader = Arc<dyn Fn() -> Result<DeepSeekAuthConnection, String> + Send + Sync>;

/// One registered route connection.
#[derive(Clone)]
struct Connection {
    route: String,
    read: ConnectionReader,
}

#[derive(Default)]
struct AuthInner {
    connections: Mutex<BTreeMap<DeepSeekAuthKind, Connection>>,
    api_keys: Option<Arc<dyn CredentialSource>>,
    account: Option<DeepSeekAccount>,
    base_url: Option<String>,
}

impl fmt::Debug for AuthInner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthInner")
            .field(
                "connections",
                &self.connections.lock().map_or(0, |map| map.len()),
            )
            .field("api_keys", &self.api_keys.is_some())
            .field("account", &self.account.is_some())
            .finish()
    }
}

/// `ctx.deepseekAuth`: the two DeepSeek credential kinds behind one authorization.
#[derive(Clone, Debug)]
pub struct DeepSeekAuth {
    inner: Arc<AuthInner>,
}

/// Removes one route connection when dropped.
#[derive(Debug)]
pub struct AuthConnection {
    kind: DeepSeekAuthKind,
    inner: std::sync::Weak<AuthInner>,
}

impl Drop for AuthConnection {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner
                .connections
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.kind);
        }
    }
}

/// Everything one [`DeepSeekAuth`] runs with.
pub struct DeepSeekAuthConfig {
    /// The API-key store; absent in a composition with no credential service.
    pub api_keys: Option<Arc<dyn CredentialSource>>,
    /// The account service; absent in a composition with no sign-in.
    pub account: Option<DeepSeekAccount>,
    /// The account deployment `DEEPSEEK_BASE_URL` names; `None` reads the
    /// process environment, and the official API is the default either way.
    pub base_url: Option<String>,
}

impl Default for DeepSeekAuthConfig {
    fn default() -> Self {
        Self {
            api_keys: None,
            account: None,
            base_url: std::env::var(DEEPSEEK_BASE_URL_ENV).ok(),
        }
    }
}

impl DeepSeekAuth {
    /// Build the service over the credential store and the account service.
    ///
    /// No launch environment is read: the account deployment is the official
    /// API unless [`DeepSeekAuth::with_config`] supplies one. A composition that
    /// honours `DEEPSEEK_BASE_URL` passes
    /// [`DeepSeekAuthConfig::default`]'s `base_url`.
    #[must_use]
    pub fn new(
        api_keys: Option<Arc<dyn CredentialSource>>,
        account: Option<DeepSeekAccount>,
    ) -> Self {
        Self::with_config(DeepSeekAuthConfig {
            api_keys,
            account,
            base_url: None,
        })
    }

    /// Build the service from an explicit deployment.
    #[must_use]
    pub fn with_config(config: DeepSeekAuthConfig) -> Self {
        Self {
            inner: Arc::new(AuthInner {
                connections: Mutex::new(BTreeMap::new()),
                api_keys: config.api_keys,
                account: config.account,
                base_url: config.base_url,
            }),
        }
    }

    /// Connect the deployment a model route plugin's settings name for one kind.
    ///
    /// # Errors
    ///
    /// Fails with `DUPLICATE_CONNECTION` when the kind is already connected.
    pub fn connect(
        &self,
        kind: DeepSeekAuthKind,
        route: &str,
        read: ConnectionReader,
    ) -> Result<AuthConnection, DeepSeekAuthError> {
        let mut connections = self
            .inner
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if connections.contains_key(&kind) {
            return Err(DeepSeekAuthError::new(
                DeepSeekAuthErrorCode::DuplicateConnection,
                format!("deepseek-auth: the {kind} deployment is already connected"),
            ));
        }
        connections.insert(
            kind,
            Connection {
                route: route.to_owned(),
                read,
            },
        );
        Ok(AuthConnection {
            kind,
            inner: Arc::downgrade(&self.inner),
        })
    }

    /// The kind that bills a conversation on one model route.
    #[must_use]
    pub fn route_kind(&self, route: Option<&str>) -> Option<DeepSeekAuthKind> {
        let route = route?;
        self.inner
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(_, connection)| connection.route == route)
            .map(|(kind, _)| *kind)
    }

    /// The kinds one request can authenticate with, in the order its billing
    /// tries them, each bound to its destination. Reads no credential store.
    #[must_use]
    pub fn candidates(&self, request: &DeepSeekAuthRequest) -> Vec<DeepSeekAuthEntry> {
        let mut entries = Vec::new();
        for kind in self.order(request) {
            if !request.accepts.contains(&kind) {
                continue;
            }
            entries.extend(self.candidate(kind, request));
        }
        entries
    }

    /// Whether `candidate` would release a credential, without validating it.
    ///
    /// # Errors
    ///
    /// Propagates a credential-store failure.
    pub async fn configured(
        &self,
        candidate: &DeepSeekAuthCandidate,
    ) -> Result<bool, DeepSeekAuthError> {
        match candidate.kind {
            DeepSeekAuthKind::ApiKey => {
                let reference = self.reference_of(candidate);
                let Some(api_keys) = &self.inner.api_keys else {
                    return Ok(false);
                };
                api_keys
                    .configured(&reference)
                    .map_err(|error| store_failure(&error))
            }
            DeepSeekAuthKind::Account => {
                let Some(account) = &self.inner.account else {
                    return Ok(false);
                };
                Ok(account
                    .resolve_request_credential(&candidate.endpoint)
                    .await
                    .map_err(account_failure)?
                    .is_some())
            }
        }
    }

    /// Release the credential of the first candidate that has one.
    ///
    /// A later candidate is not read once an earlier one has a credential, fails
    /// to read, or does not resolve.
    ///
    /// # Errors
    ///
    /// Fails with `UNRESOLVED_CONNECTION` at an unresolved kind and
    /// `INVALID_CREDENTIAL` for an unusable key; store failures propagate.
    pub async fn authorize(
        &self,
        request: &DeepSeekAuthRequest,
    ) -> Result<Option<DeepSeekAuthorization>, DeepSeekAuthError> {
        for entry in self.candidates(request) {
            match entry {
                DeepSeekAuthEntry::Unresolved(unresolved) => {
                    return Err(DeepSeekAuthError::new(
                        DeepSeekAuthErrorCode::UnresolvedConnection,
                        unresolved.message(),
                    ));
                }
                DeepSeekAuthEntry::Candidate(candidate) => {
                    if let Some(authorization) = self.resolve(&candidate, request).await? {
                        return Ok(Some(authorization));
                    }
                }
            }
        }
        Ok(None)
    }

    async fn resolve(
        &self,
        candidate: &DeepSeekAuthCandidate,
        request: &DeepSeekAuthRequest,
    ) -> Result<Option<DeepSeekAuthorization>, DeepSeekAuthError> {
        match candidate.kind {
            DeepSeekAuthKind::ApiKey => {
                let reference = self.reference_of(candidate);
                let Some(api_keys) = &self.inner.api_keys else {
                    return Ok(None);
                };
                let resolved = api_keys
                    .resolve(&reference)
                    .map_err(|error| store_failure(&error))?;
                let Some(resolved) = resolved else {
                    return Ok(None);
                };
                let checked = normalize_api_key(&resolved.value);
                let Some(key) = checked.value() else {
                    let owner = candidate.owner.as_deref().unwrap_or(&request.consumer);
                    return Err(DeepSeekAuthError::new(
                        DeepSeekAuthErrorCode::InvalidCredential,
                        unusable_key(&checked, owner, reference.as_str()),
                    ));
                };
                let headers = api_key_headers(request, key);
                Ok(Some(DeepSeekAuthorization {
                    kind: candidate.kind,
                    endpoint: candidate.endpoint.clone(),
                    headers,
                    reference: Some(reference),
                    revoked: None,
                    reject: None,
                }))
            }
            DeepSeekAuthKind::Account => {
                let Some(account) = &self.inner.account else {
                    return Ok(None);
                };
                let credential = account
                    .resolve_request_credential(&candidate.endpoint)
                    .await
                    .map_err(account_failure)?;
                let Some(credential) = credential else {
                    return Ok(None);
                };
                let reject: Arc<dyn Fn() -> RejectFuture + Send + Sync> = {
                    let credential = credential.clone();
                    Arc::new(move || {
                        let credential = credential.clone();
                        Box::pin(async move { credential.reject().await })
                    })
                };
                Ok(Some(DeepSeekAuthorization {
                    kind: candidate.kind,
                    endpoint: candidate.endpoint.clone(),
                    headers: credential.headers.clone(),
                    reference: None,
                    revoked: Some(credential.revoked.clone()),
                    reject: Some(reject),
                }))
            }
        }
    }

    /// The kinds the billing tries, in order, before `accepts` narrows them.
    fn order(&self, request: &DeepSeekAuthRequest) -> Vec<DeepSeekAuthKind> {
        match request.billing {
            DeepSeekAuthBilling::Kind(kind) => vec![kind],
            DeepSeekAuthBilling::Auto => match self.route_kind(request.route.as_deref()) {
                // A conversation on the account route falls back to the API key.
                Some(DeepSeekAuthKind::Account) => {
                    vec![DeepSeekAuthKind::Account, DeepSeekAuthKind::ApiKey]
                }
                Some(DeepSeekAuthKind::ApiKey) => vec![DeepSeekAuthKind::ApiKey],
                None => vec![DeepSeekAuthKind::ApiKey, DeepSeekAuthKind::Account],
            },
        }
    }

    /// Bind one kind to the request's destination.
    fn candidate(
        &self,
        kind: DeepSeekAuthKind,
        request: &DeepSeekAuthRequest,
    ) -> Vec<DeepSeekAuthEntry> {
        let connection = match self.connection(kind, request) {
            Ok(connection) => connection,
            Err((unresolved, error)) => {
                return vec![DeepSeekAuthEntry::Unresolved(DeepSeekAuthUnresolved {
                    kind,
                    unresolved,
                    error,
                })];
            }
        };
        let Ok(deployment) = reqwest::Url::parse(&connection.base_url) else {
            return vec![DeepSeekAuthEntry::Unresolved(DeepSeekAuthUnresolved {
                kind,
                unresolved: DeepSeekAuthUnresolvedKind::Connection,
                error: format!("invalid deployment URL \"{}\"", connection.base_url),
            })];
        };
        let endpoint = match &request.destination {
            DeepSeekAuthDestination::Path(path) => {
                format!("{}{path}", crate::urls::origin_of(&deployment))
            }
            DeepSeekAuthDestination::Url(url) => {
                let Ok(destination) = reqwest::Url::parse(url) else {
                    return vec![DeepSeekAuthEntry::Unresolved(DeepSeekAuthUnresolved {
                        kind,
                        unresolved: DeepSeekAuthUnresolvedKind::Connection,
                        error: format!("invalid destination URL \"{url}\""),
                    })];
                };
                if crate::urls::origin_of(&destination) != crate::urls::origin_of(&deployment)
                    || !destination.username().is_empty()
                    || destination.password().is_some()
                {
                    return Vec::new();
                }
                url.clone()
            }
        };
        let (reference, owner) = match kind {
            DeepSeekAuthKind::ApiKey => (
                Some(connection.reference.unwrap_or_else(default_reference)),
                Some(connection.owner.unwrap_or_else(|| request.consumer.clone())),
            ),
            DeepSeekAuthKind::Account => (None, None),
        };
        vec![DeepSeekAuthEntry::Candidate(DeepSeekAuthCandidate {
            kind,
            endpoint,
            reference,
            owner,
        })]
    }

    /// The connection of one kind: the request's own, the connected one, or the default.
    fn connection(
        &self,
        kind: DeepSeekAuthKind,
        request: &DeepSeekAuthRequest,
    ) -> Result<DeepSeekAuthConnection, (DeepSeekAuthUnresolvedKind, String)> {
        if let Some(connection) = request.connections.get(&kind) {
            return Ok(connection.clone());
        }
        let connected = self
            .inner
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&kind)
            .cloned();
        match connected {
            Some(connected) => {
                (connected.read)().map_err(|error| (DeepSeekAuthUnresolvedKind::Connection, error))
            }
            None => self.unconnected(kind),
        }
    }

    /// The connection of a kind no model route plugin connected.
    fn unconnected(
        &self,
        kind: DeepSeekAuthKind,
    ) -> Result<DeepSeekAuthConnection, (DeepSeekAuthUnresolvedKind, String)> {
        if kind == DeepSeekAuthKind::ApiKey {
            return Ok(DeepSeekAuthConnection::new(OFFICIAL_BASE_URL));
        }
        let configured = self.inner.base_url.as_deref().unwrap_or_default();
        if configured.is_empty() {
            return Ok(DeepSeekAuthConnection::new(OFFICIAL_BASE_URL));
        }
        let valid = reqwest::Url::parse(configured).is_ok_and(|url| {
            (url.scheme() == "http" || url.scheme() == "https")
                && url.username().is_empty()
                && url.password().is_none()
        });
        if !valid {
            return Err((
                DeepSeekAuthUnresolvedKind::Deployment,
                format!("{DEEPSEEK_BASE_URL_ENV} must be an HTTP(S) URL without credentials"),
            ));
        }
        Ok(DeepSeekAuthConnection::new(configured))
    }

    fn reference_of(&self, candidate: &DeepSeekAuthCandidate) -> CredentialRef {
        candidate
            .reference
            .clone()
            .unwrap_or_else(default_reference)
    }
}

/// The API key headers one request asks for.
fn api_key_headers(request: &DeepSeekAuthRequest, key: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    let requested = if request.api_key_headers.is_empty() {
        vec![DeepSeekApiKeyHeader::Authorization]
    } else {
        request.api_key_headers.clone()
    };
    for header in requested {
        let value = match header {
            DeepSeekApiKeyHeader::Authorization => format!("Bearer {key}"),
            DeepSeekApiKeyHeader::XApiKey => key.to_owned(),
        };
        headers.insert(header.as_str().to_owned(), value);
    }
    headers
}

fn default_reference() -> CredentialRef {
    CredentialRef::parse(DEEPSEEK_API_KEY_REF).expect("the official reference is well formed")
}

fn store_failure(error: &CredentialsError) -> DeepSeekAuthError {
    DeepSeekAuthError::new(
        DeepSeekAuthErrorCode::CredentialStore,
        error.message.clone(),
    )
}

fn account_failure(error: AccountError) -> DeepSeekAuthError {
    DeepSeekAuthError::new(DeepSeekAuthErrorCode::CredentialStore, error.message)
}
