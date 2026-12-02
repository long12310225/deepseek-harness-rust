//! Validated platform origins, restricted browser destinations, deployment
//! headers, and the five Platform client identity headers.
//!
//! Port of `packages/account/deepseek-account/src/protocol.ts` (`platformOrigin`,
//! `browserUrl`, `platformHeaders`, `loginOrigin`) and `src/client-metadata.ts`
//! (`platformClientHeaders`, `platformWireLocale`, `mergePlatformCookies`).

use std::collections::BTreeMap;

use reqwest::Url;

use crate::error::{
    AccountError, INFERENCE_ORIGIN_MESSAGE, INVALID_HEADER_MESSAGE, RESERVED_HEADER_MESSAGE,
};
use crate::types::{AccountClientMetadata, WireLocale};

/// Hostnames the oracle treats as loopback.
const LOOPBACK_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

/// Request headers the deployment may not set: they are provider-owned.
const RESERVED_HEADERS: [&str; 7] = [
    "authorization",
    "x-dsh-auth-token",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "content-type",
];

/// Whether `host` names the loopback interface.
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let lowered = host.to_ascii_lowercase();
    LOOPBACK_HOSTS.contains(&lowered.as_str())
}

fn host_of(url: &Url) -> String {
    url.host_str().map(str::to_owned).unwrap_or_default()
}

/// The `scheme://host[:port]` origin of one URL.
#[must_use]
pub fn origin_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// Validate one configured origin: HTTPS, or loopback HTTP when explicitly enabled.
///
/// # Errors
///
/// Fails with the oracle's configuration message for an unparseable value, a
/// value carrying credentials, a path, a query, or a fragment, or plain HTTP
/// outside the enabled loopback case.
pub fn platform_origin(
    value: &str,
    allow_loopback_http: bool,
    field: &str,
) -> Result<String, AccountError> {
    let rejected = || {
        AccountError::config(format!(
            "account: {field} must be an HTTPS origin or explicitly enabled loopback HTTP origin"
        ))
    };
    let url = Url::parse(value).map_err(|_error| rejected())?;
    let loopback = is_loopback_host(&host_of(&url));
    let https = url.scheme() == "https";
    let loopback_http = allow_loopback_http && loopback && url.scheme() == "http";
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !(https || loopback_http)
    {
        return Err(rejected());
    }
    Ok(origin_of(&url))
}

/// Validate one inference origin: exactly an HTTP(S) origin, nothing else.
///
/// # Errors
///
/// Fails with the oracle's `inferenceOrigin` message.
pub fn inference_origin(value: &str) -> Result<String, AccountError> {
    let url = Url::parse(value).map_err(|_error| AccountError::config(INFERENCE_ORIGIN_MESSAGE))?;
    if !(url.scheme() == "http" || url.scheme() == "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AccountError::config(INFERENCE_ORIGIN_MESSAGE));
    }
    Ok(origin_of(&url))
}

/// Validate a platform-owned browser destination without forwarding an
/// arbitrary URL.
///
/// # Errors
///
/// Fails with the oracle's `protocol` failure for an unparseable URL, another
/// origin (unless `rewrite_origin` maps any HTTPS page), another path, embedded
/// credentials, or a fragment.
pub fn browser_url(
    value: &str,
    origin: &str,
    path: &str,
    rewrite_origin: bool,
) -> Result<String, AccountError> {
    let url = Url::parse(value).map_err(|_error| {
        AccountError::protocol().caused_by(RejectedBrowserUrl::new(path, "invalid-url"))
    })?;
    let origin_matches = origin_of(&url) == origin || (rewrite_origin && url.scheme() == "https");
    let rejected = !origin_matches
        || url.path() != path
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some();
    if rejected {
        return Err(AccountError::protocol()
            .caused_by(RejectedBrowserUrl::new(path, "origin-or-path-mismatch")));
    }
    if rewrite_origin {
        let query = url
            .query()
            .map(|query| format!("?{query}"))
            .unwrap_or_default();
        return Ok(format!("{origin}{path}{query}"));
    }
    Ok(url.into())
}

/// Diagnostic detail of one rejected browser URL; never carries the URL itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedBrowserUrl {
    /// The fixed path that was expected.
    pub path: String,
    /// The rejection reason the oracle logs.
    pub reason: &'static str,
}

impl RejectedBrowserUrl {
    fn new(path: &str, reason: &'static str) -> Self {
        Self {
            path: path.to_owned(),
            reason,
        }
    }
}

impl std::fmt::Display for RejectedBrowserUrl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "browser URL rejected ({}, {})",
            self.path, self.reason
        )
    }
}

impl std::error::Error for RejectedBrowserUrl {}

/// Accept a browser-accessible loopback HTTP origin for local or SSH-forwarded login.
///
/// # Errors
///
/// Fails with the oracle's `protocol` failure for anything but an explicit-port
/// HTTP origin on `localhost`, `127.0.0.1`, or `[::1]`.
pub fn login_origin(value: &str) -> Result<String, AccountError> {
    let lowered = value.to_ascii_lowercase();
    let rest = lowered
        .strip_prefix("http://")
        .ok_or_else(AccountError::protocol)?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.contains('/') || authority.contains('?') || authority.contains('#') {
        return Err(AccountError::protocol());
    }
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(AccountError::protocol)?;
    if !LOOPBACK_HOSTS.contains(&host)
        || port.is_empty()
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(AccountError::protocol());
    }
    let port: u32 = port.parse().map_err(|_error| AccountError::protocol())?;
    if port == 0 || port > u32::from(u16::MAX) {
        return Err(AccountError::protocol());
    }
    Ok(format!("http://{host}:{port}"))
}

/// Whether a header name is an RFC 9110 token.
fn is_token(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// Whether a header value can travel: visible ASCII, space, and horizontal tab.
fn is_header_value(value: &str) -> bool {
    value
        .chars()
        .all(|character| character == '\t' || ('\u{20}'..='\u{7e}').contains(&character))
}

/// Validate host-only deployment headers, lowercasing their names.
///
/// # Errors
///
/// Fails with the oracle's reserved-or-duplicate message or its invalid-header
/// message. Neither message quotes a value.
pub fn platform_headers(
    values: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, AccountError> {
    let mut headers = BTreeMap::new();
    for (name, value) in values {
        let key = name.to_ascii_lowercase();
        if RESERVED_HEADERS.contains(&key.as_str()) || headers.contains_key(&key) {
            return Err(AccountError::config(RESERVED_HEADER_MESSAGE));
        }
        if !is_token(name) || !is_header_value(value) {
            return Err(AccountError::config(INVALID_HEADER_MESSAGE));
        }
        headers.insert(key, value.trim_matches([' ', '\t']).to_owned());
    }
    Ok(headers)
}

/// Merge two `Cookie` header values by case-sensitive name, later entries winning.
#[must_use]
pub fn merge_cookies(base: &str, overlay: &str) -> String {
    let mut cookies: Vec<(String, String)> = Vec::new();
    for header in [base, overlay] {
        for pair in header.split(';') {
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let value = value.trim().to_owned();
            match cookies.iter_mut().find(|(existing, _)| *existing == name) {
                Some(entry) => entry.1 = value,
                None => cookies.push((name.to_owned(), value)),
            }
        }
    }
    cookies
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The desktop identity a native composition reports; `None` identifies the
/// client as web.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopPlatform {
    /// macOS.
    Darwin,
    /// Windows.
    Win32,
}

impl DesktopPlatform {
    /// The `x-client-platform` value this identity overrides `web` with.
    #[must_use]
    pub fn client_platform(self) -> &'static str {
        match self {
            Self::Darwin => "desktop-mac",
            Self::Win32 => "desktop-win",
        }
    }
}

/// The five Platform client identity headers for one call.
///
/// The bundle id is intentionally empty, and the locale is the region-tagged
/// wire locale rather than the caller's raw language.
#[must_use]
pub fn platform_client_headers(
    platform: Option<DesktopPlatform>,
    client: &AccountClientMetadata,
) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("x-client-bundle-id".to_owned(), String::new());
    headers.insert(
        "x-client-platform".to_owned(),
        platform
            .map_or("web", DesktopPlatform::client_platform)
            .to_owned(),
    );
    headers.insert("x-client-version".to_owned(), client.version.clone());
    headers.insert(
        "x-client-locale".to_owned(),
        WireLocale::of(&client.locale).as_str().to_owned(),
    );
    headers.insert(
        "x-client-timezone-offset".to_owned(),
        client.timezone_offset_seconds.to_string(),
    );
    headers
}
