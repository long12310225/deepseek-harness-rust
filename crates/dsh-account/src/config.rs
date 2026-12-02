//! The account service's deployment configuration and its defaults.
//!
//! Port of the `Config` schema of `packages/account/deepseek-account/src/index.ts`.
//! Every field keeps the oracle's default and its validated range; the origin
//! fields are validated into the [`ResolvedAccountConfig`] a service runs with,
//! so defaulting happens here and never inline.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::device::DeviceIdentity;
use crate::error::AccountError;
use crate::urls::{
    DesktopPlatform, inference_origin, merge_cookies, platform_headers, platform_origin,
};

/// Default Platform origin.
pub const DEFAULT_PLATFORM_ORIGIN: &str = "https://platform.deepseek.com";
/// Default harness origin serving account notifications.
pub const DEFAULT_HARNESS_ORIGIN: &str = "https://harness.deepseek.com";
/// Default inference origin.
pub const DEFAULT_INFERENCE_ORIGIN: &str = "https://api.deepseek.com";
/// Default per-request deadline.
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
/// Default wallet-query deadline.
pub const DEFAULT_BALANCE_TIMEOUT_MS: u64 = 30_000;
/// Default number of additional logout attempts.
pub const DEFAULT_LOGOUT_MAX_RETRIES: usize = 5;
/// Highest number of additional logout attempts a deployment may configure.
pub const MAX_LOGOUT_MAX_RETRIES: usize = 5;
/// Default delay before the first logout retry.
pub const DEFAULT_LOGOUT_RETRY_DELAY_MS: u64 = 1_000;
/// Default deadline for the whole local attempt.
pub const DEFAULT_ATTEMPT_TIMEOUT_MS: u64 = 600_000;

/// Raw deployment configuration, defaulted field by field.
#[derive(Clone, Debug)]
pub struct AccountConfig {
    /// Platform origin serving `auth-api` and the browser pages.
    pub platform_origin: String,
    /// Harness API origin for account notifications.
    pub harness_origin: String,
    /// Native desktop identity; `None` identifies the client as web.
    pub desktop_platform: Option<DesktopPlatform>,
    /// Optional frontend deployment selector for embedded Platform pages.
    pub embedded_page_dist: String,
    /// Exact origin allowed to receive account tokens for inference and files.
    pub inference_origin: String,
    /// Allow HTTP only on loopback for the development mock.
    pub allow_loopback_http: bool,
    /// Map authorization and completion pages to `platform_origin`.
    pub rewrite_browser_origin: bool,
    /// Host-only headers for the Platform and notification APIs.
    pub request_headers: BTreeMap<String, String>,
    /// Overrides of `request_headers` for profile, balance, and notification reads.
    pub account_request_headers: BTreeMap<String, String>,
    /// Deadline for each Platform HTTP request.
    pub request_timeout_ms: u64,
    /// Deadline for recharge-wallet queries.
    pub balance_timeout_ms: u64,
    /// Additional logout attempts after the first request fails.
    pub logout_max_retries: usize,
    /// Delay before the first logout retry; each later delay doubles.
    pub logout_retry_delay_ms: u64,
    /// Upper bound for the entire local attempt.
    pub attempt_timeout_ms: u64,
    /// Identity the exchange registers with Platform.
    pub device: DeviceIdentity,
}

impl Default for AccountConfig {
    fn default() -> Self {
        Self {
            platform_origin: DEFAULT_PLATFORM_ORIGIN.to_owned(),
            harness_origin: DEFAULT_HARNESS_ORIGIN.to_owned(),
            desktop_platform: None,
            embedded_page_dist: String::new(),
            inference_origin: DEFAULT_INFERENCE_ORIGIN.to_owned(),
            allow_loopback_http: false,
            rewrite_browser_origin: false,
            request_headers: BTreeMap::new(),
            account_request_headers: BTreeMap::new(),
            request_timeout_ms: DEFAULT_REQUEST_TIMEOUT_MS,
            balance_timeout_ms: DEFAULT_BALANCE_TIMEOUT_MS,
            logout_max_retries: DEFAULT_LOGOUT_MAX_RETRIES,
            logout_retry_delay_ms: DEFAULT_LOGOUT_RETRY_DELAY_MS,
            attempt_timeout_ms: DEFAULT_ATTEMPT_TIMEOUT_MS,
            device: DeviceIdentity::detect(),
        }
    }
}

impl AccountConfig {
    /// A configuration for one explicit Platform origin with loopback HTTP enabled.
    #[must_use]
    pub fn for_platform_origin(origin: &str) -> Self {
        Self {
            platform_origin: origin.to_owned(),
            allow_loopback_http: true,
            ..Self::default()
        }
    }

    /// Replace the Platform origin.
    #[must_use]
    pub fn with_platform_origin(mut self, origin: &str) -> Self {
        self.platform_origin = origin.to_owned();
        self
    }

    /// Replace the inference origin.
    #[must_use]
    pub fn with_inference_origin(mut self, origin: &str) -> Self {
        self.inference_origin = origin.to_owned();
        self
    }

    /// Report this client as a native desktop application.
    #[must_use]
    pub fn with_desktop_platform(mut self, platform: DesktopPlatform) -> Self {
        self.desktop_platform = Some(platform);
        self
    }

    /// Enable HTTP on loopback for the development mock.
    #[must_use]
    pub fn with_loopback_http(mut self, allow: bool) -> Self {
        self.allow_loopback_http = allow;
        self
    }

    /// Map authorization and completion pages to the configured origin.
    #[must_use]
    pub fn with_rewrite_browser_origin(mut self, rewrite: bool) -> Self {
        self.rewrite_browser_origin = rewrite;
        self
    }

    /// Set the deployment request headers.
    #[must_use]
    pub fn with_request_headers(mut self, headers: BTreeMap<String, String>) -> Self {
        self.request_headers = headers;
        self
    }

    /// Set the account-read header overrides.
    #[must_use]
    pub fn with_account_request_headers(mut self, headers: BTreeMap<String, String>) -> Self {
        self.account_request_headers = headers;
        self
    }

    /// Set the per-request deadline.
    #[must_use]
    pub fn with_request_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.request_timeout_ms = milliseconds;
        self
    }

    /// Set the whole-attempt deadline.
    #[must_use]
    pub fn with_attempt_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.attempt_timeout_ms = milliseconds;
        self
    }

    /// Set the logout retry policy.
    #[must_use]
    pub fn with_logout_retries(mut self, max_retries: usize, delay_ms: u64) -> Self {
        self.logout_max_retries = max_retries;
        self.logout_retry_delay_ms = delay_ms;
        self
    }

    /// Set the reported device identity.
    #[must_use]
    pub fn with_device(mut self, device: DeviceIdentity) -> Self {
        self.device = device;
        self
    }

    /// Validate this configuration into the parameters the service runs with.
    ///
    /// # Errors
    ///
    /// Fails with a configuration failure for an unparseable or disallowed
    /// origin, a reserved or malformed deployment header, or a value outside its
    /// documented range.
    pub fn resolve(&self) -> Result<ResolvedAccountConfig, AccountError> {
        let resolved_platform = platform_origin(
            &self.platform_origin,
            self.allow_loopback_http,
            "platformOrigin",
        )?;
        let harness_origin = platform_origin(
            &self.harness_origin,
            self.allow_loopback_http,
            "harnessOrigin",
        )?;
        let inference_origin = inference_origin(&self.inference_origin)?;
        let request_headers = platform_headers(&self.request_headers)?;
        let account_overlay = platform_headers(&self.account_request_headers)?;
        let mut account_request_headers = request_headers.clone();
        account_request_headers.extend(account_overlay.iter().map(|(k, v)| (k.clone(), v.clone())));
        if let Some(cookie) = account_overlay.get("cookie") {
            let merged = merge_cookies(
                request_headers.get("cookie").map_or("", String::as_str),
                cookie,
            );
            account_request_headers.insert("cookie".to_owned(), merged);
        }
        Ok(ResolvedAccountConfig {
            platform_origin: resolved_platform,
            harness_origin,
            desktop_platform: self.desktop_platform,
            embedded_page_dist: self.embedded_page_dist.clone(),
            inference_origin,
            rewrite_browser_origin: self.rewrite_browser_origin,
            request_headers,
            account_request_headers,
            request_timeout: duration_within(
                "requestTimeoutMs",
                self.request_timeout_ms,
                1,
                120_000,
            )?,
            balance_timeout: duration_within(
                "balanceTimeoutMs",
                self.balance_timeout_ms,
                1,
                120_000,
            )?,
            logout_max_retries: usize_within(
                "logoutMaxRetries",
                self.logout_max_retries,
                0,
                MAX_LOGOUT_MAX_RETRIES,
            )?,
            logout_retry_delay: duration_within(
                "logoutRetryDelayMs",
                self.logout_retry_delay_ms,
                1,
                60_000,
            )?,
            attempt_timeout: duration_within(
                "attemptTimeoutMs",
                self.attempt_timeout_ms,
                1,
                3_600_000,
            )?,
            device: self.device.clone(),
        })
    }
}

/// Validated deployment configuration.
#[derive(Clone, Debug)]
pub struct ResolvedAccountConfig {
    /// Validated Platform origin.
    pub platform_origin: String,
    /// Validated harness origin.
    pub harness_origin: String,
    /// Desktop identity, when the composition reports one.
    pub desktop_platform: Option<DesktopPlatform>,
    /// Embedded frontend selector.
    pub embedded_page_dist: String,
    /// Validated inference origin.
    pub inference_origin: String,
    /// Whether returned browser pages map to the Platform origin.
    pub rewrite_browser_origin: bool,
    /// Validated deployment headers.
    pub request_headers: BTreeMap<String, String>,
    /// Validated account-read headers, with `request_headers` as their base.
    pub account_request_headers: BTreeMap<String, String>,
    /// Per-request deadline.
    pub request_timeout: Duration,
    /// Wallet-query deadline.
    pub balance_timeout: Duration,
    /// Additional logout attempts.
    pub logout_max_retries: usize,
    /// Delay before the first logout retry.
    pub logout_retry_delay: Duration,
    /// Whole-attempt deadline.
    pub attempt_timeout: Duration,
    /// Identity the exchange registers.
    pub device: DeviceIdentity,
}

fn duration_within(
    field: &str,
    value: u64,
    minimum: u64,
    maximum: u64,
) -> Result<Duration, AccountError> {
    if value < minimum || value > maximum {
        return Err(AccountError::config(format!(
            "account: {field} must be between {minimum} and {maximum}"
        )));
    }
    Ok(Duration::from_millis(value))
}

fn usize_within(
    field: &str,
    value: usize,
    minimum: usize,
    maximum: usize,
) -> Result<usize, AccountError> {
    if value < minimum || value > maximum {
        return Err(AccountError::config(format!(
            "account: {field} must be between {minimum} and {maximum}"
        )));
    }
    Ok(value)
}
