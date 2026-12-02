//! Client-safe account state, the stored-grant records, and the request-credential
//! contract.
//!
//! Port of `packages/account/deepseek-account/src/types.ts` plus the two
//! credential records `src/index.ts` owns: the `deepseek-account-platform/default`
//! grant (`{version:1, token, issuer}`) and the `deepseek-account-platform/device`
//! identity (`{id}`).

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use dsh_credentials::{CredentialKey, CredentialRecord};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AccountError, AccountErrorCode};
use crate::signal::RevocationSignal;

/// Scope of both account records; the provider's own plugin name.
pub const ACCOUNT_SCOPE: &str = "deepseek-account-platform";
/// Id of the stored account grant.
pub const GRANT_ID: &str = "default";
/// Id of the shared login device identity.
pub const DEVICE_ID: &str = "device";

/// The record the account grant lives in.
///
/// # Panics
///
/// Never: both segments are compile-time constants that satisfy
/// `<scope>/<id>`'s grammar.
#[must_use]
pub fn grant_key() -> CredentialKey {
    CredentialKey::new(ACCOUNT_SCOPE, GRANT_ID).expect("the grant key is well formed")
}

/// The record the shared login device identity lives in.
///
/// # Panics
///
/// Never: both segments are compile-time constants that satisfy
/// `<scope>/<id>`'s grammar.
#[must_use]
pub fn device_key() -> CredentialKey {
    CredentialKey::new(ACCOUNT_SCOPE, DEVICE_ID).expect("the device key is well formed")
}

/// The stored account grant, version 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredGrant {
    /// Format version; only 1 is accepted.
    pub version: u8,
    /// The Platform account token.
    pub token: String,
    /// Origin that issued the token.
    pub issuer: String,
}

impl StoredGrant {
    /// The one version this build reads.
    pub const VERSION: u8 = 1;

    /// Build a version-1 grant for `issuer`.
    #[must_use]
    pub fn new(token: &str, issuer: &str) -> Self {
        Self {
            version: Self::VERSION,
            token: token.to_owned(),
            issuer: issuer.to_owned(),
        }
    }

    /// Parse a stored grant payload.
    ///
    /// # Errors
    ///
    /// Fails with the oracle's storage failure when the payload is not a
    /// version-1 grant with a non-empty token and a URL issuer.
    pub fn parse(payload: &Value) -> Result<Self, AccountError> {
        let object = payload.as_object().ok_or_else(AccountError::storage)?;
        let version = object
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(AccountError::storage)?;
        if version != u64::from(Self::VERSION) {
            return Err(AccountError::storage());
        }
        let token = object
            .get("token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or_else(AccountError::storage)?;
        let issuer = object
            .get("issuer")
            .and_then(Value::as_str)
            .filter(|issuer| reqwest::Url::parse(issuer).is_ok())
            .ok_or_else(AccountError::storage)?;
        Ok(Self {
            version: Self::VERSION,
            token: token.to_owned(),
            issuer: issuer.to_owned(),
        })
    }

    /// The JSON payload to commit.
    #[must_use]
    pub fn payload(&self) -> Value {
        let mut object = Map::new();
        object.insert("version".to_owned(), Value::from(self.version));
        object.insert("token".to_owned(), Value::from(self.token.clone()));
        object.insert("issuer".to_owned(), Value::from(self.issuer.clone()));
        Value::Object(object)
    }

    /// The record to commit for this grant.
    #[must_use]
    pub fn record(&self) -> CredentialRecord {
        CredentialRecord::grant(self.payload())
    }
}

/// The shared login device identity, version 0 (an unversioned `{id}` object).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRecord {
    /// A random UUID shared by every process using the same credential store.
    pub id: String,
}

impl DeviceRecord {
    /// Mint a new identity.
    #[must_use]
    pub fn generate() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
        }
    }

    /// The JSON payload to commit.
    #[must_use]
    pub fn payload(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::from(self.id.clone()));
        Value::Object(object)
    }

    /// The record to commit for this identity.
    #[must_use]
    pub fn record(&self) -> CredentialRecord {
        CredentialRecord::grant(self.payload())
    }

    /// Parse an existing identity payload.
    ///
    /// # Errors
    ///
    /// Fails with the oracle's `protocol` failure: a malformed device record is
    /// rejected by its validator, not by the credential seam.
    pub fn parse(payload: &Value) -> Result<Self, AccountError> {
        let id = payload
            .as_object()
            .and_then(|object| object.get("id"))
            .and_then(Value::as_str)
            .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            .ok_or_else(AccountError::protocol)?;
        Ok(Self { id: id.to_owned() })
    }
}

/// Which UI started an attempt, echoed to Platform and back through the
/// completion URL as `login_source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginSource {
    /// The browser client.
    Web,
    /// The native desktop client.
    Desktop,
}

impl LoginSource {
    /// The wire tag.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Desktop => "desktop",
        }
    }

    /// Parse the wire tag.
    ///
    /// # Errors
    ///
    /// Fails for any other value.
    pub fn parse(value: &str) -> Result<Self, AccountError> {
        match value {
            "web" => Ok(Self::Web),
            "desktop" => Ok(Self::Desktop),
            _ => Err(AccountError::protocol()),
        }
    }
}

impl fmt::Display for LoginSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The region-tagged Platform wire locale, reduced from the caller's UI language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireLocale {
    /// `zh_CN`.
    ZhCn,
    /// `en_US`.
    EnUs,
}

impl WireLocale {
    /// Reduce a UI language such as `zh-CN`, `zh_TW`, or `en-US`.
    #[must_use]
    pub fn of(locale: &str) -> Self {
        let primary = locale
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if primary == "zh" {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }

    /// The Platform wire tag.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ZhCn => "zh_CN",
            Self::EnUs => "en_US",
        }
    }

    /// The HTML `lang` attribute the failed browser page carries.
    #[must_use]
    pub fn html_lang(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en",
        }
    }
}

/// Identity of the requesting UI for one account operation; the host derives
/// Platform request headers from it and it never contains a credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountClientMetadata {
    /// Client version reported to Platform.
    pub version: String,
    /// Active UI language; only its primary subtag selects the wire locale.
    pub locale: String,
    /// Offset from UTC in seconds, positive east of Greenwich.
    pub timezone_offset_seconds: i64,
}

impl AccountClientMetadata {
    /// Build one caller identity.
    #[must_use]
    pub fn new(version: &str, locale: &str, timezone_offset_seconds: i64) -> Self {
        Self {
            version: version.to_owned(),
            locale: locale.to_owned(),
            timezone_offset_seconds,
        }
    }

    /// This caller's wire locale.
    #[must_use]
    pub fn wire_locale(&self) -> WireLocale {
        WireLocale::of(&self.locale)
    }
}

/// Phase of the latest login attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignInPhase {
    /// The attempt exists and its initialization has not settled.
    Initializing,
    /// The browser page is open and the callback has not arrived.
    WaitingBrowser,
    /// The authorization code is being exchanged.
    Exchanging,
    /// The grant is being written.
    Committing,
    /// The grant is committed.
    Succeeded,
    /// The user or the service withdrew the attempt.
    Cancelled,
    /// The attempt's deadline passed before a grant was committed.
    Expired,
    /// The attempt failed.
    Failed,
}

impl SignInPhase {
    /// Whether the attempt is still running.
    #[must_use]
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Initializing | Self::WaitingBrowser | Self::Exchanging | Self::Committing
        )
    }
}

/// The latest login attempt, including terminal outcomes until the next attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInAttemptView {
    /// Attempt identity from this host, unrelated to the Platform request id.
    pub id: String,
    /// Where the attempt stands.
    pub phase: SignInPhase,
    /// The platform-owned authorization page, once initialization settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorize_url: Option<String>,
    /// Absolute deadline of the whole attempt, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// Why the attempt failed or expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<AccountErrorCode>,
}

impl SignInAttemptView {
    /// A fresh attempt in its `initializing` phase.
    #[must_use]
    pub fn initializing() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            phase: SignInPhase::Initializing,
            authorize_url: None,
            expires_at: None,
            error_code: None,
        }
    }
}

/// Browser destinations derived from the host's platform configuration; they
/// never carry tokens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountLinks {
    /// Platform usage page.
    pub usage_url: String,
    /// Platform top-up page.
    pub top_up_url: String,
}

/// Stored-account presence is not a claim that the server validated its token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    /// Whether a grant is stored.
    pub status: AccountStatus,
    /// Browser destinations derived from the platform origin.
    pub links: AccountLinks,
    /// The latest login attempt, or `None` while none ran.
    pub attempt: Option<SignInAttemptView>,
}

/// Presence of the stored account credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccountStatus {
    /// No grant is stored.
    SignedOut,
    /// A grant is stored; the server has not necessarily validated it.
    CredentialStored,
}

/// Ordered account stream item; every item carries the complete safe state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUpdate {
    /// Initial state and progress use `snapshot`; credential writes and removal
    /// use `credentials-changed`.
    pub r#type: AccountUpdateType,
    /// The complete safe state after the change.
    pub state: AccountView,
}

/// Why one account update was published.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccountUpdateType {
    /// Initial state, login progress, or a settled attempt.
    Snapshot,
    /// A credential write or removal.
    CredentialsChanged,
}

impl AccountUpdateType {
    /// Whether a pending update of `self` outranks `other` when a host coalesces
    /// two of them before publishing: a pending credential change always wins.
    #[must_use]
    pub fn outranks(self, other: Self) -> bool {
        matches!(self, Self::CredentialsChanged) || matches!(other, Self::Snapshot)
    }
}

/// The future one rejected request credential settles on.
pub type RejectFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The account credential released for one request destination, as the request
/// carries it. Host-only: it holds the token and never crosses a Remote.
#[derive(Clone)]
pub struct AccountRequestCredential {
    /// Request headers carrying the account token.
    pub headers: BTreeMap<String, String>,
    /// Aborts when the account signs out of the sign-in this token belongs to.
    pub revoked: RevocationSignal,
    reject: Arc<dyn Fn() -> RejectFuture + Send + Sync>,
}

impl fmt::Debug for AccountRequestCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The token is a secret: report the header names, never their values.
        formatter
            .debug_struct("AccountRequestCredential")
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("revoked", &self.revoked.is_revoked())
            .finish()
    }
}

impl AccountRequestCredential {
    /// Build one released credential.
    #[must_use]
    pub fn new(
        headers: BTreeMap<String, String>,
        revoked: RevocationSignal,
        reject: Arc<dyn Fn() -> RejectFuture + Send + Sync>,
    ) -> Self {
        Self {
            headers,
            revoked,
            reject,
        }
    }

    /// Remove the stored token after the destination rejected it, unless a newer
    /// sign-in replaced it. Storage failures are contained: the caller reports
    /// the destination's rejection, and the next rejection retries the removal.
    pub async fn reject(&self) {
        (self.reject)().await;
    }
}

/// Whether a stored account record is a grant this build can read.
///
/// # Errors
///
/// Fails with the oracle's storage failure for a record of the wrong kind or a
/// payload that is not a version-1 grant.
pub fn read_grant(record: Option<&CredentialRecord>) -> Result<Option<StoredGrant>, AccountError> {
    match record {
        None => Ok(None),
        Some(CredentialRecord::Grant { payload }) => StoredGrant::parse(payload).map(Some),
        Some(CredentialRecord::ApiKey { .. }) => Err(AccountError::storage()),
    }
}
