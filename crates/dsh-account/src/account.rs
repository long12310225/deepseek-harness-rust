//! The DeepSeek account service: the login attempt, the stored grant, sign-out,
//! and the credentials Host consumers authenticate DeepSeek requests with.
//!
//! Port of `packages/account/deepseek-account/src/index.ts` (`DeepSeekAccount`).
//! The oracle registers an `AuthorizationFlow` with the authorization seam, opens
//! `/oauth/callback` on the Host web server, exchanges the S256 PKCE code once,
//! commits the grant, and redirects to the Platform completion page; sign-out
//! removes the local grant first and revokes the captured token in the
//! background.
//!
//! ## Contract highlights
//!
//! - **A grant is bound to its issuer.** A stored grant whose `issuer` is not the
//!   configured `platformOrigin` is deleted at mount; a sign-out or a token
//!   resolution refuses it rather than forwarding it to another environment.
//! - **Local cancellation wins.** A callback whose `state` does not match, a
//!   second callback, a callback arriving while the code is exchanged, and a
//!   callback whose deadline passed never commit; `400` and `410` are the replies.
//! - **The attempt keeps an absolute deadline.** Initialization never extends it;
//!   the server TTL may only shorten the remaining time, and a grant whose
//!   exchange settles after the deadline is never stored.
//! - **Sign-out removes first, revokes second.** Remote revocation uses only the
//!   captured token, is retried within the configured bound, and never restores
//!   local login.
//! - **A credential release is generation-scoped.** Every request credential
//!   carries the `revoked` signal of the sign-in it was released for; a sign-out
//!   revokes that signal after `deepseek-account/signed-out` listeners ran, and
//!   the next sign-in issues a fresh one.
//!
//! ## Port-only decisions
//!
//! 1. **The callback is delivered, not served.** The port has no Host web server
//!    yet (W6.2 owns it), so the service exposes
//!    [`DeepSeekAccount::handle_callback`], which answers the exact statuses and
//!    headers the oracle's listener writes, and the caller routes the request.
//! 2. **The attempt is driven by its caller.** `start_sign_in` performs the
//!    initialization and returns the post-initialization state instead of
//!    returning an `initializing` snapshot from under a background task; every
//!    phase, error code, cancel request, and stored record is unchanged.
//! 3. **Expiry is settled on read.** The port installs no wall-clock timer, so an
//!    attempt whose deadline passed is settled the next time the service is
//!    entered, which issues the same one background `auth_cancel`.
//! 4. **`watch` is a subscription.** The oracle streams `AccountUpdate` values;
//!    the port hands each one to a callback the host registers, reading the state
//!    at emission time so a pending credential change is never lost.
//! 5. **`reject()` targets the service that released it.** The oracle re-resolves
//!    the mounted account service; the port's credential holds an `Arc` to the
//!    service that issued it, because the port has no global service registry.
//! 6. **Authorization seam.** The oracle registers a flow with `ctx.authorization`
//!    and the seam performs the single-attempt-per-key bookkeeping. The port owns
//!    that bookkeeping here because the authorization seam is not part of this
//!    unit.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dsh_credentials::{CredentialRecord, CredentialRecordInfo};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::Instant;

use crate::callback::CallbackReply;
use crate::config::{AccountConfig, ResolvedAccountConfig};
use crate::details::{failed, project_balance, project_profile};
use crate::error::{AccountError, AccountErrorCode};
use crate::logout::{LogoutRetryPolicy, revoke_account};
use crate::pkce::{Pkce, constant_time_eq};
use crate::protocol::{
    ACCOUNT_TOKEN_HEADER, AUTHORIZE_PATH, AUTHORIZED_PATH, CALLBACK_PATH, CURRENT_USER_PATH,
    PlatformCaller, USER_SUMMARY_PATH, json_object, parse_exchange, parse_initialization,
};
use crate::signal::RevocationSignal;
use crate::store::GrantStore;
use crate::transport::AuthTransport;
use crate::types::{
    AccountClientMetadata, AccountLinks, AccountRequestCredential, AccountStatus, AccountUpdate,
    AccountUpdateType, AccountView, DeviceRecord, LoginSource, RejectFuture, SignInAttemptView,
    SignInPhase, StoredGrant, device_key, grant_key, read_grant,
};
use crate::urls::{
    browser_url, is_loopback_host, login_origin, origin_of, platform_client_headers,
};

/// The event the oracle emits once a local grant removal completed.
pub const SIGNED_OUT_EVENT: &str = "deepseek-account/signed-out";
/// The event the oracle emits when Platform rejected the stored grant.
pub const SESSION_EXPIRED_EVENT: &str = "deepseek-account/session-expired";
/// The event the oracle emits when an account model request needs a sign-in.
pub const MODEL_SIGN_IN_REQUIRED_EVENT: &str = "deepseek-account/model-sign-in-required";

/// A `deepseek-account/signed-out` listener: `Err(message)` is the error the
/// oracle's `ctx.emit` would propagate to the sign-out caller.
pub type SignedOutListener = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;
/// A `deepseek-account/session-expired` listener.
pub type SessionExpiredListener = Arc<dyn Fn() + Send + Sync>;
/// An account-state subscriber.
pub type UpdateListener = Arc<dyn Fn(AccountUpdate) + Send + Sync>;
/// A running-task report a model route registers.
pub type RunningTaskReport = Arc<dyn Fn() -> bool + Send + Sync>;

/// Removes one registered listener or report when dropped.
#[derive(Debug)]
pub struct AccountSubscription {
    id: u64,
    slot: SubscriptionSlot,
    inner: Weak<AccountInner>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubscriptionSlot {
    SignedOut,
    SessionExpired,
    Update,
    RunningTask,
}

impl Drop for AccountSubscription {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        match self.slot {
            SubscriptionSlot::SignedOut => lock(&inner.signed_out).retain(|(id, _)| *id != self.id),
            SubscriptionSlot::SessionExpired => {
                lock(&inner.session_expired).retain(|(id, _)| *id != self.id);
            }
            SubscriptionSlot::Update => lock(&inner.updates).retain(|(id, _)| *id != self.id),
            SubscriptionSlot::RunningTask => {
                lock(&inner.running_tasks).retain(|(id, _)| *id != self.id);
            }
        }
    }
}

/// One running login attempt, including the secrets it has not spent yet.
#[derive(Debug)]
struct Attempt {
    view: SignInAttemptView,
    callback_origin: String,
    login_source: LoginSource,
    locale: crate::types::WireLocale,
    client_headers: BTreeMap<String, String>,
    pkce: Pkce,
    /// Decoded `authorize_id`, present once initialization settled.
    authorize_id: Option<String>,
    /// Absolute deadline of the whole attempt.
    deadline: Instant,
    /// Whether the browser callback already delivered this attempt's code.
    consumed: bool,
}

impl Attempt {
    /// The absolute remaining time before this attempt expires.
    fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    fn expired(&self) -> bool {
        self.remaining().is_zero()
    }
}

struct AccountInner {
    config: Option<ResolvedAccountConfig>,
    transport: Option<Arc<dyn AuthTransport>>,
    store: Option<Arc<dyn GrantStore>>,
    attempt: Mutex<Option<Attempt>>,
    /// Withdrawal signal of the current sign-in generation.
    revoked: Mutex<RevocationSignal>,
    /// The lifetime of background requests; revoked at service shutdown.
    logout_lifetime: Mutex<RevocationSignal>,
    signed_out: Mutex<Vec<(u64, SignedOutListener)>>,
    session_expired: Mutex<Vec<(u64, SessionExpiredListener)>>,
    updates: Mutex<Vec<(u64, UpdateListener)>>,
    running_tasks: Mutex<Vec<(u64, RunningTaskReport)>>,
    background: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    removing: AtomicBool,
}

impl Default for AccountInner {
    fn default() -> Self {
        Self {
            config: None,
            transport: None,
            store: None,
            attempt: Mutex::new(None),
            revoked: Mutex::new(RevocationSignal::new()),
            logout_lifetime: Mutex::new(RevocationSignal::new()),
            signed_out: Mutex::new(Vec::new()),
            session_expired: Mutex::new(Vec::new()),
            updates: Mutex::new(Vec::new()),
            running_tasks: Mutex::new(Vec::new()),
            background: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            removing: AtomicBool::new(false),
        }
    }
}

impl fmt::Debug for AccountInner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AccountInner")
            .field("mounted", &self.config.is_some())
            .field("closed", &self.closed.load(Ordering::Acquire))
            .field("attempt", &lock(&self.attempt).is_some())
            .finish()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Milliseconds since the Unix epoch.
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// The DeepSeek account service.
#[derive(Clone, Debug)]
pub struct DeepSeekAccount {
    inner: Arc<AccountInner>,
    /// Serializes removals and any attempt that must wait for one.
    removal: Arc<AsyncMutex<()>>,
}

impl DeepSeekAccount {
    /// Mount the service over a transport and a credential store.
    ///
    /// A stored grant issued by another Platform origin is deleted here, before
    /// any consumer reads account state; a stored record this build cannot read
    /// fails the mount.
    ///
    /// # Errors
    ///
    /// Fails with a configuration failure for an unusable deployment, or with
    /// the oracle's `storage` failure for an unreadable stored record or a
    /// failed deletion of a foreign grant.
    pub fn mount(
        config: AccountConfig,
        transport: Arc<dyn AuthTransport>,
        store: Arc<dyn GrantStore>,
    ) -> Result<Self, AccountError> {
        let resolved = config.resolve()?;
        let inner = Arc::new(AccountInner {
            config: Some(resolved),
            transport: Some(transport),
            store: Some(store),
            ..AccountInner::default()
        });
        let account = Self {
            inner,
            removal: Arc::new(AsyncMutex::new(())),
        };
        account.initialize()?;
        Ok(account)
    }

    /// The validated deployment configuration.
    ///
    /// # Panics
    ///
    /// Never: only [`DeepSeekAccount::mount`] builds an instance, and it stores
    /// the resolved configuration first.
    #[must_use]
    pub fn config(&self) -> &ResolvedAccountConfig {
        self.inner
            .config
            .as_ref()
            .expect("a mounted service carries its configuration")
    }

    fn store(&self) -> &Arc<dyn GrantStore> {
        self.inner
            .store
            .as_ref()
            .expect("a mounted service carries its store")
    }

    fn caller(&self) -> PlatformCaller {
        PlatformCaller::new(
            self.inner
                .transport
                .clone()
                .expect("a mounted service carries its transport"),
            &self.config().platform_origin,
            self.config().request_timeout,
        )
    }

    fn initialize(&self) -> Result<(), AccountError> {
        let record = self.store().read_record(&grant_key())?;
        let Some(grant) = read_grant(record.as_ref())? else {
            return Ok(());
        };
        if grant.issuer == self.config().platform_origin {
            return Ok(());
        }
        // A private origin override must never forward a grant issued by another
        // environment; startup continues signed out without a remote logout.
        self.store().delete_record(&grant_key())?;
        Ok(())
    }

    /// Whether the service has been closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Close the service: end any attempt, stop background requests, and refuse
    /// every further operation.
    pub async fn close(&self) {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        lock(&self.inner.logout_lifetime).revoke();
        let active = lock(&self.inner.attempt)
            .as_ref()
            .map(|attempt| attempt.view.id.clone());
        if let Some(id) = active {
            let _ = self.cancel_sign_in(&id).await;
        }
        let handles = std::mem::take(&mut *lock(&self.inner.background));
        for handle in handles {
            handle.abort();
        }
        self.changed(AccountUpdateType::Snapshot);
    }

    /// Read stored-account presence and the latest login attempt.
    ///
    /// # Errors
    ///
    /// Fails with the oracle's `storage` failure for a stored record this build
    /// cannot read.
    pub async fn state(&self) -> Result<AccountView, AccountError> {
        self.settle_expired().await;
        self.view()
    }

    /// The stored grant, if any, without exposing it outside this Host.
    ///
    /// # Errors
    ///
    /// Fails with the oracle's `storage` failure for an unreadable record.
    pub fn describe_grant(&self) -> Result<Option<StoredGrant>, AccountError> {
        let record = self.store().read_record(&grant_key())?;
        read_grant(record.as_ref())
    }

    /// The credential record's presence and kind, without its value.
    ///
    /// # Errors
    ///
    /// Propagates a store read failure.
    pub fn describe_record(&self) -> Result<CredentialRecordInfo, AccountError> {
        self.store()
            .describe_record(&grant_key())
            .map_err(AccountError::from)
    }

    /// Read the Platform profile for the signed-in account, or `None` while
    /// signed out. An unauthorized token expires the stored grant first.
    ///
    /// # Errors
    ///
    /// Fails with `storage` for an unreadable record and `protocol` for a grant
    /// issued by another origin; a malformed Platform payload is `failed`.
    pub async fn get_profile(
        &self,
        client: &AccountClientMetadata,
    ) -> Result<Option<Value>, AccountError> {
        Ok(match self.read_detail(CURRENT_USER_PATH, client).await? {
            Some(value) if !value.is_null() => Some(project_profile(&value)),
            Some(_) => Some(failed()),
            None => None,
        })
    }

    /// Read recharge and bonus wallets for the signed-in account, or `None`.
    ///
    /// # Errors
    ///
    /// See [`Self::get_profile`].
    pub async fn get_balance(
        &self,
        client: &AccountClientMetadata,
    ) -> Result<Option<Value>, AccountError> {
        Ok(match self.read_detail(USER_SUMMARY_PATH, client).await? {
            Some(value) if !value.is_null() => Some(project_balance(&value)),
            Some(_) => Some(failed()),
            None => None,
        })
    }

    fn read_current_grant(&self) -> Result<Option<StoredGrant>, AccountError> {
        let Some(grant) = self.describe_grant()? else {
            return Ok(None);
        };
        if grant.issuer != self.config().platform_origin {
            return Err(AccountError::protocol());
        }
        Ok(Some(grant))
    }

    fn detail_headers(&self, client: &AccountClientMetadata) -> BTreeMap<String, String> {
        let mut headers = self.config().account_request_headers.clone();
        headers.extend(platform_client_headers(
            self.config().desktop_platform,
            client,
        ));
        headers
    }

    async fn read_detail(
        &self,
        path: &str,
        client: &AccountClientMetadata,
    ) -> Result<Option<Value>, AccountError> {
        let Some(grant) = self.read_current_grant()? else {
            return Ok(None);
        };
        match self
            .caller()
            .get_account(path, &grant.token, &self.detail_headers(client))
            .await
        {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.code == AccountErrorCode::Expired => {
                self.reject_token(&grant.token).await?;
                Ok(None)
            }
            Err(error) if error.code == AccountErrorCode::Storage => Err(error),
            Err(_) => Ok(Some(Value::Null)),
        }
    }

    fn view(&self) -> Result<AccountView, AccountError> {
        let record = self.store().read_record(&grant_key())?;
        let stored = read_grant(record.as_ref())?;
        let mut attempt = lock(&self.inner.attempt)
            .as_ref()
            .map(|attempt| attempt.view.clone());
        // Credential removal can publish before sign-out clears the attempt.
        if stored.is_none()
            && attempt.as_ref().map(|view| view.phase) == Some(SignInPhase::Succeeded)
        {
            attempt = None;
        }
        let origin = &self.config().platform_origin;
        Ok(AccountView {
            status: if record.is_some() {
                AccountStatus::CredentialStored
            } else {
                AccountStatus::SignedOut
            },
            links: AccountLinks {
                usage_url: format!("{origin}/usage"),
                top_up_url: format!("{origin}/top_up"),
            },
            attempt,
        })
    }

    /// Sign in through the system browser, or join the attempt already running.
    ///
    /// # Errors
    ///
    /// Fails with `protocol` for a closed service or a callback origin that is
    /// not an explicit-port loopback HTTP origin. A failure of the protocol
    /// exchange itself is reported on the returned attempt's view.
    pub async fn start_sign_in(
        &self,
        client: &AccountClientMetadata,
        callback_origin: &str,
        login_source: LoginSource,
    ) -> Result<AccountView, AccountError> {
        {
            let _waited = self.removal.lock().await;
        }
        let origin = login_origin(callback_origin)?;
        if self.is_closed() {
            return Err(AccountError::protocol());
        }
        if lock(&self.inner.attempt)
            .as_ref()
            .is_some_and(|attempt| attempt.view.phase.is_active())
        {
            return self.state().await;
        }
        self.settle_expired().await;
        let attempt = Attempt {
            view: SignInAttemptView::initializing(),
            callback_origin: origin,
            login_source,
            locale: client.wire_locale(),
            client_headers: platform_client_headers(self.config().desktop_platform, client),
            pkce: Pkce::generate(),
            authorize_id: None,
            deadline: Instant::now() + self.config().attempt_timeout,
            consumed: false,
        };
        let attempt_id = attempt.view.id.clone();
        *lock(&self.inner.attempt) = Some(attempt);
        self.changed(AccountUpdateType::Snapshot);
        self.authorize(&attempt_id).await
    }

    /// Run one attempt's initialization and stop at the browser wait.
    async fn authorize(&self, attempt_id: &str) -> Result<AccountView, AccountError> {
        let Some(plan) = self.plan_initialization(attempt_id) else {
            return Err(AccountError::protocol());
        };
        let body = json_object([
            ("code_challenge", Value::from(plan.challenge)),
            ("code_challenge_method", Value::from("S256")),
            ("state", Value::from(plan.state)),
            ("redirect_uri", Value::from(plan.redirect_uri)),
            ("locale", Value::from(plan.locale.as_str())),
            ("login_source", Value::from(plan.login_source.as_str())),
        ]);
        let initialized = self
            .call_until(
                plan.deadline,
                self.caller().auth_method("auth_init", &body, &plan.headers),
            )
            .await;
        let initialization = match initialized.and_then(|payload| parse_initialization(&payload)) {
            Ok(initialization) => initialization,
            Err(error) => return self.fail_attempt(attempt_id, error).await,
        };
        let authorize_url = match browser_url(
            &initialization.authorize_url,
            &self.config().platform_origin,
            AUTHORIZE_PATH,
            self.config().rewrite_browser_origin,
        ) {
            Ok(url) => url,
            Err(error) => return self.fail_attempt(attempt_id, error).await,
        };
        let expired = {
            let mut attempt_guard = lock(&self.inner.attempt);
            let Some(attempt) = attempt_guard
                .as_mut()
                .filter(|attempt| attempt.view.id == attempt_id)
            else {
                return Err(AccountError::protocol());
            };
            attempt.authorize_id = Some(initialization.authorize_id);
            let now = Instant::now();
            let absolute_remaining = attempt.deadline.saturating_duration_since(now);
            let ttl = Duration::from_millis(ttl_millis(initialization.expires_in_seconds));
            let effective = absolute_remaining.min(ttl);
            attempt.deadline = now + effective;
            attempt.view.expires_at =
                Some(now_ms() + i64::try_from(effective.as_millis()).unwrap_or(i64::MAX));
            // Initialization never extends the absolute deadline; the server TTL
            // may only shorten what is left.
            if absolute_remaining.is_zero() || effective.is_zero() {
                true
            } else {
                attempt.view.phase = SignInPhase::WaitingBrowser;
                attempt.view.authorize_url = Some(authorize_url);
                false
            }
        };
        if expired {
            return self
                .fail_attempt(attempt_id, AccountError::new(AccountErrorCode::Expired))
                .await;
        }
        self.changed(AccountUpdateType::Snapshot);
        self.state().await
    }

    fn plan_initialization(&self, attempt_id: &str) -> Option<InitializationPlan> {
        let attempt_guard = lock(&self.inner.attempt);
        let attempt = attempt_guard
            .as_ref()
            .filter(|attempt| attempt.view.id == attempt_id)?;
        Some(InitializationPlan {
            challenge: attempt.pkce.challenge.clone(),
            state: attempt.pkce.state.clone(),
            redirect_uri: format!("{}{CALLBACK_PATH}", attempt.callback_origin),
            locale: attempt.locale,
            login_source: attempt.login_source,
            deadline: attempt.deadline,
            headers: self.browser_headers(attempt),
        })
    }

    /// The deployment headers plus one attempt's captured client identity.
    fn browser_headers(&self, attempt: &Attempt) -> BTreeMap<String, String> {
        let mut headers = self.config().request_headers.clone();
        headers.extend(attempt.client_headers.clone());
        headers
    }

    /// Cancel only the named attempt.
    ///
    /// # Errors
    ///
    /// Propagates a store read failure from the returned state.
    pub async fn cancel_sign_in(&self, attempt_id: &str) -> Result<AccountView, AccountError> {
        let cancellation = {
            let mut attempt_guard = lock(&self.inner.attempt);
            match attempt_guard
                .as_mut()
                .filter(|attempt| attempt.view.id == attempt_id)
            {
                None => None,
                Some(attempt) if attempt.view.phase == SignInPhase::Committing => None,
                Some(attempt) => {
                    attempt.view.phase = SignInPhase::Cancelled;
                    attempt.view.error_code = None;
                    let plan = (
                        attempt.authorize_id.clone(),
                        attempt.pkce.verifier.clone(),
                        self.browser_headers(attempt),
                    );
                    Some(plan)
                }
            }
        };
        if let Some((authorize_id, verifier, headers)) = cancellation {
            self.spawn_cancel(authorize_id, verifier, headers);
            self.changed(AccountUpdateType::Snapshot);
        }
        self.state().await
    }

    /// Answer one browser return on this service's `/oauth/callback` route.
    ///
    /// The caller routes a request whose authority matches the attempt's
    /// callback origin; [`CallbackReply::not_handled`] means the request belongs
    /// to another route.
    pub async fn handle_callback(&self, method: &str, url: &str) -> CallbackReply {
        let Some(snapshot) = lock(&self.inner.attempt).as_ref().map(|attempt| {
            (
                attempt.view.id.clone(),
                attempt.callback_origin.clone(),
                attempt.login_source,
                attempt.locale,
                attempt.pkce.state.clone(),
                attempt.view.phase,
                attempt.consumed,
            )
        }) else {
            return CallbackReply::not_handled();
        };
        let (attempt_id, callback_origin, login_source, locale, expected_state, phase, consumed) =
            snapshot;
        let Ok(base) = reqwest::Url::parse(&callback_origin) else {
            return CallbackReply::not_handled();
        };
        let Ok(parsed) = base.join(url) else {
            return CallbackReply::bad_request();
        };
        if parsed.scheme() != base.scheme()
            || parsed.host_str() != base.host_str()
            || parsed.port() != base.port()
            || parsed.path() != CALLBACK_PATH
        {
            return CallbackReply::not_handled();
        }
        let states: Vec<String> = parsed
            .query_pairs()
            .filter(|(name, _)| name == "state")
            .map(|(_, value)| value.into_owned())
            .collect();
        let codes: Vec<String> = parsed
            .query_pairs()
            .filter(|(name, _)| name == "code")
            .map(|(_, value)| value.into_owned())
            .collect();
        let state_matches = states.len() == 1 && constant_time_eq(&states[0], &expected_state);
        if method != "GET" || !state_matches || codes.len() != 1 || codes[0].is_empty() {
            return CallbackReply::bad_request();
        }
        if consumed || phase != SignInPhase::WaitingBrowser || self.settle_expired().await {
            return CallbackReply::gone();
        }
        let code = codes[0].clone();
        match self.exchange(&attempt_id, &code).await {
            Ok(reply) => reply,
            Err(error) => {
                let _ = self.fail_attempt(&attempt_id, error).await;
                match login_source {
                    LoginSource::Web => CallbackReply::failed_page(locale),
                    // A native account subscriber focuses its own login window.
                    LoginSource::Desktop => CallbackReply::no_content(),
                }
            }
        }
    }

    /// Exchange one authorization code, commit the grant, and answer the browser.
    async fn exchange(&self, attempt_id: &str, code: &str) -> Result<CallbackReply, AccountError> {
        let Some(claim) = self.claim_code(attempt_id) else {
            return Ok(CallbackReply::gone());
        };
        let device = self.ensure_device()?;
        let body = json_object([
            ("code", Value::from(code)),
            ("code_verifier", Value::from(claim.verifier)),
            ("redirect_uri", Value::from(claim.redirect_uri)),
            ("device_id", Value::from(device.id.clone())),
            (
                "device_model",
                Value::from(self.config().device.model.clone()),
            ),
            (
                "os_version",
                Value::from(self.config().device.os_version.clone()),
            ),
        ]);
        let exchanged = self
            .call_until(
                claim.deadline,
                self.caller()
                    .auth_method("auth_exchange", &body, &claim.headers),
            )
            .await?;
        let exchange = parse_exchange(&exchanged)?;
        let completion = browser_url(
            &exchange.authorized_url,
            &self.config().platform_origin,
            AUTHORIZED_PATH,
            self.config().rewrite_browser_origin,
        )?;
        let completion = set_login_source(&completion, claim.login_source);
        if Instant::now() >= claim.deadline {
            self.mark_phase(
                attempt_id,
                SignInPhase::Expired,
                Some(AccountErrorCode::Expired),
            );
            self.changed(AccountUpdateType::Snapshot);
            return Err(AccountError::new(AccountErrorCode::Expired));
        }
        self.mark_phase(attempt_id, SignInPhase::Committing, None);
        self.changed(AccountUpdateType::Snapshot);
        let grant = StoredGrant::new(&exchange.token, &self.config().platform_origin);
        self.commit(&grant)?;
        self.mark_phase(attempt_id, SignInPhase::Succeeded, None);
        self.changed(AccountUpdateType::CredentialsChanged);
        Ok(CallbackReply::redirect(&completion))
    }

    /// Take the code this attempt accepted; a second callback never reaches here.
    fn claim_code(&self, attempt_id: &str) -> Option<CodeClaim> {
        let mut attempt_guard = lock(&self.inner.attempt);
        let attempt = attempt_guard
            .as_mut()
            .filter(|attempt| attempt.view.id == attempt_id)?;
        if attempt.consumed {
            return None;
        }
        attempt.consumed = true;
        attempt.view.phase = SignInPhase::Exchanging;
        Some(CodeClaim {
            verifier: attempt.pkce.verifier.clone(),
            redirect_uri: format!("{}{CALLBACK_PATH}", attempt.callback_origin),
            deadline: attempt.deadline,
            login_source: attempt.login_source,
            headers: self.browser_headers(attempt),
        })
    }

    /// Read the shared device identity, minting one on first use.
    ///
    /// # Errors
    ///
    /// Fails with `storage` for a failed write or a record of the wrong kind, and
    /// with `protocol` for a malformed identity payload.
    fn ensure_device(&self) -> Result<DeviceRecord, AccountError> {
        let record = self.store().modify_record(&device_key(), &mut |current| {
            if current.is_none() {
                Some(DeviceRecord::generate().record())
            } else {
                None
            }
        })?;
        let record = record.ok_or_else(AccountError::storage)?;
        match record {
            CredentialRecord::Grant { payload } => DeviceRecord::parse(&payload),
            CredentialRecord::ApiKey { .. } => Err(AccountError::storage()),
        }
    }

    fn commit(&self, grant: &StoredGrant) -> Result<(), AccountError> {
        self.store()
            .modify_record(&grant_key(), &mut |_current| Some(grant.record()))
            .map_err(AccountError::from)?;
        Ok(())
    }

    fn mark_phase(
        &self,
        attempt_id: &str,
        phase: SignInPhase,
        error_code: Option<AccountErrorCode>,
    ) {
        if let Some(attempt) = lock(&self.inner.attempt)
            .as_mut()
            .filter(|attempt| attempt.view.id == attempt_id)
        {
            attempt.view.phase = phase;
            attempt.view.error_code = error_code;
        }
    }

    /// Settle a failed or expired attempt.
    async fn fail_attempt(
        &self,
        attempt_id: &str,
        error: AccountError,
    ) -> Result<AccountView, AccountError> {
        let mut found = false;
        let mut cancellation = None;
        {
            let mut attempt_guard = lock(&self.inner.attempt);
            if let Some(attempt) = attempt_guard
                .as_mut()
                .filter(|attempt| attempt.view.id == attempt_id)
            {
                found = true;
                if attempt.view.phase.is_active() {
                    attempt.view.phase = if error.is(AccountErrorCode::Expired) {
                        SignInPhase::Expired
                    } else {
                        SignInPhase::Failed
                    };
                    attempt.view.error_code = Some(error.code);
                }
                if error.is(AccountErrorCode::Expired) {
                    cancellation = Some((
                        attempt.authorize_id.clone(),
                        attempt.pkce.verifier.clone(),
                        self.browser_headers(attempt),
                    ));
                }
            }
        }
        if !found {
            return self.state().await;
        }
        // A timed-out attempt tells Platform it is done; a failed one never began
        // a browser wait worth cancelling.
        if let Some((authorize_id, verifier, headers)) = cancellation {
            self.spawn_cancel(authorize_id, verifier, headers);
        }
        self.changed(AccountUpdateType::Snapshot);
        self.state().await
    }

    /// Remove the local grant while retaining API keys, then revoke it remotely.
    ///
    /// # Errors
    ///
    /// Fails with `protocol` for a closed service or a foreign issuer, with
    /// `storage` for an unreadable record or a failed removal, and with the
    /// message of a `deepseek-account/signed-out` listener that failed.
    pub async fn sign_out(
        &self,
        client: &AccountClientMetadata,
    ) -> Result<AccountView, AccountError> {
        let _removal = self.removal.lock().await;
        if self.is_closed() {
            return Err(AccountError::protocol());
        }
        self.inner.removing.store(true, Ordering::Release);
        let result = self.sign_out_locked(client).await;
        self.inner.removing.store(false, Ordering::Release);
        result
    }

    async fn sign_out_locked(
        &self,
        client: &AccountClientMetadata,
    ) -> Result<AccountView, AccountError> {
        let active = lock(&self.inner.attempt)
            .as_ref()
            .map(|attempt| attempt.view.id.clone());
        if let Some(id) = active {
            self.cancel_sign_in(&id).await?;
        }
        let mut revoked_token = None;
        if let Some(record) = self.store().read_record(&grant_key())? {
            let grant = read_grant(Some(&record))?.ok_or_else(AccountError::storage)?;
            if grant.issuer != self.config().platform_origin {
                return Err(AccountError::protocol());
            }
            self.store().delete_record(&grant_key())?;
            revoked_token = Some(grant.token);
        }
        lock(&self.inner.attempt).take();
        let published = self.publish_signed_out();
        self.changed(AccountUpdateType::Snapshot);
        if let Some(token) = revoked_token {
            self.revoke(
                token,
                platform_client_headers(self.config().desktop_platform, client),
            );
        }
        published?;
        self.state().await
    }

    /// Remove an inference-rejected token only while it still matches the stored
    /// login, then publish the expiry and the sign-out.
    ///
    /// # Errors
    ///
    /// Fails with the oracle's `storage` failure when the removal cannot run.
    pub async fn reject_token(&self, token: &str) -> Result<(), AccountError> {
        if self.is_closed() {
            return Ok(());
        }
        let _removal = self.removal.lock().await;
        self.inner.removing.store(true, Ordering::Release);
        let result = self.expire_locked(token).await;
        self.inner.removing.store(false, Ordering::Release);
        result
    }

    async fn expire_locked(&self, token: &str) -> Result<(), AccountError> {
        let Some(record) = self.store().read_record(&grant_key())? else {
            return Ok(());
        };
        let Some(grant) = read_grant(Some(&record))? else {
            return Ok(());
        };
        if grant.token != token || grant.issuer != self.config().platform_origin {
            return Ok(());
        }
        self.store().delete_record(&grant_key())?;
        self.emit_session_expired();
        lock(&self.inner.attempt).take();
        let _ = self.publish_signed_out();
        self.changed(AccountUpdateType::Snapshot);
        Ok(())
    }

    /// Release the account credential for one request to `url`, Host-only.
    ///
    /// # Errors
    ///
    /// Fails with the oracle's `storage` failure for an unreadable record and its
    /// `protocol` failure for a destination that is no URL.
    pub async fn resolve_request_credential(
        &self,
        url: &str,
    ) -> Result<Option<AccountRequestCredential>, AccountError> {
        // Captured before the token is read, so a sign-out that completes during
        // the read revokes this credential's signal.
        let revoked = lock(&self.inner.revoked).clone();
        let Some(token) = self.resolve_token(url)? else {
            return Ok(None);
        };
        let mut headers = BTreeMap::new();
        headers.insert(ACCOUNT_TOKEN_HEADER.to_owned(), token.clone());
        let weak: Weak<AccountInner> = Arc::downgrade(&self.inner);
        let removal = Arc::clone(&self.removal);
        let reject = Arc::new(move || -> RejectFuture {
            let weak = weak.clone();
            let removal = Arc::clone(&removal);
            let token = token.clone();
            Box::pin(async move {
                if let Some(inner) = weak.upgrade() {
                    let account = DeepSeekAccount { inner, removal };
                    // The destination's rejection is the failure to report; the
                    // next rejection retries a failed removal.
                    let _ = account.reject_token(&token).await;
                }
            })
        });
        Ok(Some(AccountRequestCredential::new(
            headers, revoked, reject,
        )))
    }

    fn resolve_token(&self, url: &str) -> Result<Option<String>, AccountError> {
        if self.is_closed() || self.inner.removing.load(Ordering::Acquire) {
            return Ok(None);
        }
        let destination = reqwest::Url::parse(url).map_err(|_error| AccountError::protocol())?;
        if origin_of(&destination) != self.config().inference_origin
            || !destination.username().is_empty()
            || destination.password().is_some()
        {
            return Ok(None);
        }
        let Some(record) = self.store().read_record(&grant_key())? else {
            return Ok(None);
        };
        let Some(grant) = read_grant(Some(&record))? else {
            return Ok(None);
        };
        // A development grant never authenticates production model or file requests.
        if grant.token.starts_with("dsh_mock_") {
            return Ok(None);
        }
        let issuer =
            reqwest::Url::parse(&grant.issuer).map_err(|_error| AccountError::storage())?;
        if self.config().inference_origin == crate::config::DEFAULT_INFERENCE_ORIGIN {
            if is_loopback_host(issuer.host_str().unwrap_or_default()) {
                return Ok(None);
            }
        } else if origin_of(&issuer) != self.config().platform_origin {
            return Ok(None);
        }
        Ok(Some(grant.token))
    }

    /// Register a `deepseek-account/signed-out` listener.
    pub fn on_signed_out(&self, listener: SignedOutListener) -> AccountSubscription {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.inner.signed_out).push((id, listener));
        AccountSubscription {
            id,
            slot: SubscriptionSlot::SignedOut,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Register a `deepseek-account/session-expired` listener.
    pub fn on_session_expired(&self, listener: SessionExpiredListener) -> AccountSubscription {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.inner.session_expired).push((id, listener));
        AccountSubscription {
            id,
            slot: SubscriptionSlot::SessionExpired,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Register the account-state subscriber the host bridges to its stream.
    pub fn on_update(&self, listener: UpdateListener) -> AccountSubscription {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.inner.updates).push((id, listener));
        AccountSubscription {
            id,
            slot: SubscriptionSlot::Update,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Register a report of running work that signing out would interrupt.
    pub fn register_running_task_report(&self, report: RunningTaskReport) -> AccountSubscription {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.inner.running_tasks).push((id, report));
        AccountSubscription {
            id,
            slot: SubscriptionSlot::RunningTask,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Whether a registered report says a running task uses the account.
    #[must_use]
    pub fn has_running_account_tasks(&self) -> bool {
        lock(&self.inner.running_tasks)
            .iter()
            .any(|(_, report)| report())
    }

    /// Announce a credential change this service did not write, as the host's
    /// `credentials/record-updated` event does.
    pub fn notify_credentials_changed(&self) {
        self.changed(AccountUpdateType::CredentialsChanged);
    }

    /// The registered browser callback path.
    #[must_use]
    pub fn callback_path(&self) -> &'static str {
        CALLBACK_PATH
    }

    fn changed(&self, kind: AccountUpdateType) {
        let listeners: Vec<UpdateListener> = lock(&self.inner.updates)
            .iter()
            .map(|(_, listener)| listener.clone())
            .collect();
        if listeners.is_empty() {
            return;
        }
        let Ok(state) = self.view() else {
            return;
        };
        let update = AccountUpdate {
            r#type: kind,
            state,
        };
        for listener in listeners {
            listener(update.clone());
        }
    }

    fn emit_session_expired(&self) {
        let listeners: Vec<SessionExpiredListener> = lock(&self.inner.session_expired)
            .iter()
            .map(|(_, listener)| listener.clone())
            .collect();
        for listener in listeners {
            listener();
        }
    }

    /// Announce a completed sign-out: listeners run first, then the withdrawn
    /// signal aborts. A failing listener still ends the requests carrying the
    /// signed-out token.
    fn publish_signed_out(&self) -> Result<(), AccountError> {
        let listeners: Vec<SignedOutListener> = lock(&self.inner.signed_out)
            .iter()
            .map(|(_, listener)| listener.clone())
            .collect();
        let mut failure = None;
        for listener in listeners {
            if let Err(message) = listener() {
                failure.get_or_insert(message);
            }
        }
        let next = RevocationSignal::new();
        let previous = std::mem::replace(&mut *lock(&self.inner.revoked), next);
        previous.revoke();
        match failure {
            Some(message) => Err(AccountError::with_message(
                AccountErrorCode::Protocol,
                message,
            )),
            None => Ok(()),
        }
    }

    /// Settle every attempt whose deadline passed; returns whether one was.
    async fn settle_expired(&self) -> bool {
        let cancellation = {
            let mut attempt_guard = lock(&self.inner.attempt);
            match attempt_guard.as_mut() {
                Some(attempt)
                    if attempt.view.phase.is_active()
                        && attempt.view.phase != SignInPhase::Committing
                        && attempt.expired() =>
                {
                    attempt.view.phase = SignInPhase::Expired;
                    attempt.view.error_code = Some(AccountErrorCode::Expired);
                    Some((
                        attempt.authorize_id.clone(),
                        attempt.pkce.verifier.clone(),
                        self.browser_headers(attempt),
                    ))
                }
                _ => None,
            }
        };
        let Some((authorize_id, verifier, headers)) = cancellation else {
            return false;
        };
        self.spawn_cancel(authorize_id, verifier, headers);
        self.changed(AccountUpdateType::Snapshot);
        true
    }

    /// Tell Platform one attempt is over; the caller never waits on the answer.
    fn spawn_cancel(
        &self,
        authorize_id: Option<String>,
        verifier: String,
        headers: BTreeMap<String, String>,
    ) {
        let Some(authorize_id) = authorize_id else {
            return;
        };
        if self.is_closed() {
            return;
        }
        let caller = self.caller();
        let lifetime = lock(&self.inner.logout_lifetime).clone();
        let handle = tokio::spawn(async move {
            let body = json_object([
                ("authorize_id", Value::from(authorize_id)),
                ("code_verifier", Value::from(verifier)),
            ]);
            let _ = tokio::select! {
                biased;
                () = lifetime.revoked() => return,
                result = tokio::time::timeout(
                    caller.request_timeout,
                    caller.auth_method("auth_cancel", &body, &headers),
                ) => result,
            };
        });
        lock(&self.inner.background).push(handle);
    }

    /// Revoke one captured grant in the background.
    fn revoke(&self, token: String, headers: BTreeMap<String, String>) {
        if self.is_closed() {
            return;
        }
        let caller = self.caller();
        let lifetime = lock(&self.inner.logout_lifetime).clone();
        let policy = LogoutRetryPolicy {
            max_retries: self.config().logout_max_retries,
            delay: self.config().logout_retry_delay,
            request_timeout: self.config().request_timeout,
        };
        let handle = tokio::spawn(async move {
            revoke_account(&caller, &token, policy, &lifetime, &headers).await;
        });
        lock(&self.inner.background).push(handle);
    }

    /// Await one protocol call under both the per-request deadline and the
    /// attempt's absolute deadline.
    async fn call_until<F>(&self, deadline: Instant, call: F) -> Result<Value, AccountError>
    where
        F: std::future::Future<Output = Result<Value, AccountError>>,
    {
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => {
                Err(AccountError::new(AccountErrorCode::Expired))
            }
            () = tokio::time::sleep(self.config().request_timeout) => {
                Err(AccountError::new(AccountErrorCode::NoResponse))
            }
            result = call => result,
        }
    }
}

/// Everything the browser-wait state needs that must come from the attempt.
struct InitializationPlan {
    challenge: String,
    state: String,
    redirect_uri: String,
    locale: crate::types::WireLocale,
    login_source: LoginSource,
    deadline: Instant,
    headers: BTreeMap<String, String>,
}

/// What one attempt hands its exchange.
struct CodeClaim {
    verifier: String,
    redirect_uri: String,
    deadline: Instant,
    login_source: LoginSource,
    headers: BTreeMap<String, String>,
}

/// Milliseconds an `expires_in` value covers, rounded up and bounded.
fn ttl_millis(seconds: f64) -> u64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    let millis = seconds * 1000.0;
    if millis >= u64::MAX as f64 {
        return u64::MAX;
    }
    millis.ceil() as u64
}

/// Replace every `login_source` query parameter with the initiating client's.
fn set_login_source(url: &str, source: LoginSource) -> String {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return url.to_owned();
    };
    let mut pairs: Vec<String> = parsed
        .query_pairs()
        .filter(|(name, _)| name != "login_source")
        .map(|(name, value)| format!("{}={}", form_urlencode(&name), form_urlencode(&value)))
        .collect();
    pairs.push(format!("login_source={}", form_urlencode(source.as_str())));
    format!(
        "{}{}?{}",
        origin_of(&parsed),
        parsed.path(),
        pairs.join("&")
    )
}

/// The `application/x-www-form-urlencoded` serializer `URLSearchParams` uses.
fn form_urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}
