//! DeepSeek account device/OAuth/PKCE login, logout, and expiry.
//!
//! Port of the pinned oracle's `packages/account` group — `deepseek-account`
//! (browser sign-in, the stored grant, request credentials) and `deepseek-auth`
//! (the two credential kinds behind one request authorization) — together with
//! the flow and record operations of `packages/credentials/authorization` and
//! `credentials` that the account record path uses:
//!
//! - [`account::DeepSeekAccount`] is the login state machine, the stored grant,
//!   sign-out, and the Host-only request credentials;
//! - [`auth::DeepSeekAuth`] is `ctx.deepseekAuth`: it orders the API key and the
//!   account sign-in by billing, binds each to its deployment, and releases the
//!   first credential that exists;
//! - [`protocol`] is the `auth-api` wire: `auth_init`, `auth_exchange`,
//!   `auth_cancel`, `logout`, and the response envelope;
//! - [`pkce`] is the S256 PKCE pair and the base64url encoding it needs;
//! - [`store::GrantStore`] is the credential-record seam over
//!   [`dsh_credentials::LocalCredentialProvider`];
//! - [`transport::AuthTransport`] is the pluggable HTTP transport, with
//!   [`reqwest_transport::ReqwestTransport`] as the only real implementation.
//!
//! ## Contract highlights
//!
//! - **The sign-in is a browser round trip.** A random 32-byte verifier, its S256
//!   challenge, and a random `state` go to `auth_init`; the loopback callback is
//!   validated against `state` before the code is exchanged exactly once, and the
//!   grant is committed before the browser is redirected.
//! - **Two credential records, both in the credential store.** The grant lives at
//!   `deepseek-account-platform/default` as `{version:1, token, issuer}`, and the
//!   shared device identity at `deepseek-account-platform/device` as `{id}`.
//!   Nothing else is persisted, and no secret is ever logged.
//! - **The grant is issuer-bound.** A grant from another Platform origin is
//!   deleted at mount, refused by sign-out, and never forwarded to inference.
//! - **Sign-out removes locally first**, then revokes the captured token within a
//!   bounded retry policy; a remote failure never restores local login.
//! - **Failure codes are the oracle's five**: `no-response`, `network`,
//!   `protocol`, `expired`, `storage`, each worded `account: <code>`.
//!
//! ## Account tokens have no expiry or refresh flow
//!
//! The oracle stores `{version, token, issuer}` and nothing else: Platform issues
//! no refresh token, the service never re-exchanges one, and the only "expiry" is
//! the *authorization attempt* deadline (`attemptTimeoutMs`, shortened by the
//! server's `expires_in`). A rejected token is removed on the destination's HTTP
//! 401 through [`crate::types::AccountRequestCredential::reject`]. This port
//! implements exactly that and adds no refresh path.
//!
//! ## Port-only decisions
//!
//! 1. **Callback delivery.** The port has no Host web server (W6.2 owns it), so
//!    [`account::DeepSeekAccount::handle_callback`] answers the statuses and
//!    headers the oracle's listener writes, and the caller routes the request.
//! 2. **Attempt drive.** `start_sign_in` runs the initialization inline and
//!    returns the post-initialization state instead of returning an
//!    `initializing` snapshot from a background task; phases, codes, cancel
//!    requests, and stored records are unchanged. See [`account`].
//! 3. **Expiry settlement.** No wall-clock timer is installed; an overdue attempt
//!    settles on the next service entry, issuing the same one `auth_cancel`.
//! 4. **Streams become subscriptions.** `watch`/`watchExpiry` are
//!    [`account::DeepSeekAccount::on_update`]/`on_session_expired` registrations
//!    the host bridges to its Remote stream.
//! 5. **Error codes.** The oracle words plain `Error`s for deployment
//!    configuration and lets store errors propagate. The port keeps every oracle
//!    message verbatim and adds a [`error::AccountErrorCode::Config`] class plus a
//!    `CREDENTIAL_STORE` code for those two cases.
//! 6. **Device identity.** `device_model` maps Rust's OS/arch constants to Node's
//!    spelling; `os_version` comes from `/proc/sys/kernel/osrelease` where the
//!    platform publishes it and is otherwise the platform name alone, because
//!    this crate forbids `unsafe` and cannot call `uname`. A native composition
//!    supplies the version through [`device::DeviceIdentity::with_os_version`].
//! 7. **Platform reads not in this unit.** `getProfile`, `getBalance`,
//!    `getNotifications`, `getNotificationContent`, `reportNotificationEvent`,
//!    `getPlatformSession`, and `getDeviceIdentity` belong to the account
//!    Platform-reads unit and are not implemented here; the grant, its
//!    invalidation, and the identity cache they would read are in place.

#![forbid(unsafe_code)]

pub mod account;
pub mod auth;
pub mod callback;
pub mod config;
pub mod details;
pub mod device;
pub mod error;
pub mod logout;
pub mod pkce;
pub mod protocol;
pub mod reqwest_transport;
pub mod signal;
pub mod store;
pub mod transport;
pub mod types;
pub mod urls;

pub use account::{
    AccountSubscription, DeepSeekAccount, MODEL_SIGN_IN_REQUIRED_EVENT, RunningTaskReport,
    SESSION_EXPIRED_EVENT, SIGNED_OUT_EVENT, SessionExpiredListener, SignedOutListener,
    UpdateListener,
};
pub use auth::{
    ACCOUNT_ROUTE, API_KEY_ROUTE, AuthConnection, CredentialSource, DEEPSEEK_API_KEY_REF,
    DEEPSEEK_BASE_URL_ENV, DeepSeekApiKeyHeader, DeepSeekAuth, DeepSeekAuthBilling,
    DeepSeekAuthCandidate, DeepSeekAuthConfig, DeepSeekAuthConnection, DeepSeekAuthDestination,
    DeepSeekAuthEntry, DeepSeekAuthError, DeepSeekAuthErrorCode, DeepSeekAuthKind,
    DeepSeekAuthRequest, DeepSeekAuthUnresolved, DeepSeekAuthUnresolvedKind, DeepSeekAuthorization,
    OFFICIAL_BASE_URL,
};
pub use callback::{CallbackReply, NOT_HANDLED};
pub use config::{
    AccountConfig, DEFAULT_ATTEMPT_TIMEOUT_MS, DEFAULT_BALANCE_TIMEOUT_MS, DEFAULT_HARNESS_ORIGIN,
    DEFAULT_INFERENCE_ORIGIN, DEFAULT_LOGOUT_MAX_RETRIES, DEFAULT_LOGOUT_RETRY_DELAY_MS,
    DEFAULT_PLATFORM_ORIGIN, DEFAULT_REQUEST_TIMEOUT_MS, ResolvedAccountConfig,
};
pub use device::DeviceIdentity;
pub use error::{AccountError, AccountErrorCode};
pub use logout::{LogoutRetryPolicy, revoke_account};
pub use pkce::{Pkce, base64url_encode, code_challenge, constant_time_eq};
pub use protocol::{
    ACCOUNT_TOKEN_HEADER, AUTHORIZE_PATH, AUTHORIZED_PATH, CALLBACK_PATH, Exchange, Initialization,
    MAX_RESPONSE_BYTES, PlatformCaller,
};
pub use reqwest_transport::ReqwestTransport;
pub use signal::RevocationSignal;
pub use store::GrantStore;
pub use transport::{AuthTransport, HttpMethod, PlatformRequest, PlatformResponse, TransportError};
pub use types::{
    ACCOUNT_SCOPE, AccountClientMetadata, AccountLinks, AccountRequestCredential, AccountStatus,
    AccountUpdate, AccountUpdateType, AccountView, DEVICE_ID, DeviceRecord, GRANT_ID, LoginSource,
    SignInAttemptView, SignInPhase, StoredGrant, WireLocale, device_key, grant_key, read_grant,
};
pub use urls::{
    DesktopPlatform, browser_url, inference_origin, login_origin, merge_cookies, platform_headers,
    platform_origin,
};
