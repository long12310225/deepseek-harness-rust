//! Loopback browser authentication: the launch token, its signed cookie, and
//! the HTTP responses the oracle pins.
//!
//! Ported from `@deepseek-ai/dsh-host-authentication-token` at the pinned
//! oracle commit. The entry URL carries `?token=<launch token>`; a `GET /` with
//! that one token mints a `dsh-auth-<authority digest>` cookie and answers 303
//! to `./`. Every later request is authenticated by that cookie alone.
//!
//! Deliberate differences from the oracle, all documented rather than silent:
//! a non-browser caller may present the launch token itself as
//! `Authorization: Bearer` or `x-dsh-token`, which the port keeps from its
//! first loopback host so a CLI can script the same API.

use axum::http::{HeaderMap, StatusCode, header};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

/// Cookie lifetime the oracle defaults to (`cookieMaxAgeDays`).
pub const DEFAULT_COOKIE_MAX_AGE_DAYS: u32 = 30;

/// Query parameter carrying the launch token.
pub const TOKEN_QUERY: &str = "token";

/// Cookie name prefix.
pub const COOKIE_PREFIX: &str = "dsh-auth-";

/// Launch-token exchange route for API clients.
pub const CONNECT_PATH: &str = "/connect";

/// Index path answered with the application document.
pub const INDEX_PATH: &str = "/";

/// Body of the oracle's 401 response.
pub const UNAUTHORIZED_BODY: &str =
    "dsh web authentication required; reopen the URL printed by dsh web.\n";

/// Body of the oracle's 400 `/connect` response.
pub const INTERACTIONS_BODY: &str = "interactions must be declared once as answer or none\n";

const DAY_MILLISECONDS: u64 = 24 * 60 * 60 * 1000;
const SECRET_BYTES: usize = 32;
const COOKIE_PAYLOAD_VERSION: u8 = 1;

/// Other authorities' cookies a browser sign-in leaves in place.
///
/// Browsers send one hostname's cookies to every port, so each signed-in port
/// adds a ~226-byte pair to every request. Node.js answers 431 once request
/// headers pass 16 KiB (about 70 cookies). Keep the newest 16 other cookies and
/// expire the rest on every sign-in.
const RETAINED_OTHER_COOKIES: usize = 16;

/// One authenticated browser-authorization outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexOutcome {
    /// The request may be answered with the application document.
    Serve,
    /// The caller owns the response: a redirect or the 401 refusal.
    Respond(Box<AuthResponse>),
}

/// One complete minimal HTTP response the auth layer writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthResponse {
    /// Status code.
    pub status: StatusCode,
    /// Response headers in oracle order.
    pub headers: Vec<(String, String)>,
    /// Response body; empty for `HEAD` and redirects.
    pub body: String,
}

impl AuthResponse {
    fn new(status: StatusCode) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: String::new(),
        }
    }

    fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_owned(), value.into()));
        self
    }
}

/// Launch-token and cookie owner of one server process.
#[derive(Debug)]
pub struct LaunchAuth {
    token: String,
    secret: [u8; SECRET_BYTES],
    max_age_days: u32,
}

impl LaunchAuth {
    /// Create one process authorization from its launch token.
    ///
    /// The signing secret comes from the standard library's randomly seeded
    /// hasher rather than a new dependency; it lives only as long as this
    /// process, exactly like the oracle's per-Home credential.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        let mut seed = Sha256::new();
        loop {
            let state = std::collections::hash_map::RandomState::new();
            seed.update(format!("{state:?}").as_bytes());
            seed.update(now_millis().to_le_bytes());
            seed.update(std::process::id().to_le_bytes());
            let digest = seed.clone().finalize();
            if digest.iter().any(|byte| *byte != 0) {
                let mut secret = [0_u8; SECRET_BYTES];
                secret.copy_from_slice(&digest);
                return Self {
                    token: token.into(),
                    secret,
                    max_age_days: DEFAULT_COOKIE_MAX_AGE_DAYS,
                };
            }
        }
    }

    /// Override the cookie lifetime in days.
    #[must_use]
    pub fn with_max_age_days(mut self, days: u32) -> Self {
        self.max_age_days = days.max(1);
        self
    }

    /// This process's launch token.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Add this process's launch token to an application URL.
    #[must_use]
    pub fn authenticated_url(&self, base_url: &str) -> String {
        let separator = if base_url.contains('?') { '&' } else { '?' };
        format!("{base_url}{separator}{TOKEN_QUERY}={}", self.token)
    }

    /// Whether one request carries a credential this host accepts.
    #[must_use]
    pub fn is_authenticated(&self, headers: &HeaderMap, secure: bool) -> bool {
        if self.read_cookie(headers, secure).is_some() {
            return true;
        }
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        let token = headers
            .get("x-dsh-token")
            .and_then(|value| value.to_str().ok());
        constant_time_eq(bearer.unwrap_or_default(), &self.token)
            || constant_time_eq(token.unwrap_or_default(), &self.token)
    }

    /// Answer one index request: mint the cookie from a valid launch token,
    /// serve the document to a valid cookie, or refuse with the oracle's 401.
    #[must_use]
    pub fn authorize_index(
        &self,
        method: &str,
        path: &str,
        query: &str,
        headers: &HeaderMap,
        secure: bool,
    ) -> IndexOutcome {
        let tokens = query_values(query, TOKEN_QUERY);
        if !tokens.is_empty() {
            if method == "GET"
                && path == INDEX_PATH
                && tokens.len() == 1
                && constant_time_eq(&tokens[0], &self.token)
                && let Some(authority) = request_audience(headers, secure)
            {
                return IndexOutcome::Respond(Box::new(
                    self.mint_index_cookie(&authority, headers, secure),
                ));
            }
            if method == "GET" && path == INDEX_PATH && self.is_authenticated(headers, secure) {
                return IndexOutcome::Respond(Box::new(
                    AuthResponse::new(StatusCode::SEE_OTHER)
                        .with_header("cache-control", "no-store")
                        .with_header("location", "./")
                        .with_header("referrer-policy", "no-referrer"),
                ));
            }
            return IndexOutcome::Respond(Box::new(self.unauthorized(method)));
        }
        if self.is_authenticated(headers, secure) {
            return IndexOutcome::Serve;
        }
        IndexOutcome::Respond(Box::new(self.unauthorized(method)))
    }

    /// Answer one `/connect` exchange: mint an API credential and redirect to
    /// the stream mux, or refuse with the oracle's status and body.
    #[must_use]
    pub fn authorize_connect(
        &self,
        method: &str,
        path: &str,
        query: &str,
        headers: &HeaderMap,
        secure: bool,
    ) -> AuthResponse {
        let declarations = query_values(query, "interactions");
        let interactions = declarations
            .first()
            .cloned()
            .unwrap_or_else(|| "none".to_owned());
        if declarations.len() > 1 || (interactions != "answer" && interactions != "none") {
            return AuthResponse::new(StatusCode::BAD_REQUEST)
                .with_header("cache-control", "no-store")
                .with_header("content-type", "text/plain; charset=utf-8")
                .with_body(INTERACTIONS_BODY);
        }
        let tokens = query_values(query, TOKEN_QUERY);
        let authority = request_audience(headers, secure);
        if method != "GET"
            || path != CONNECT_PATH
            || tokens.len() != 1
            || authority.is_none()
            || !constant_time_eq(&tokens[0], &self.token)
        {
            return self.unauthorized(method);
        }
        let authority = authority.unwrap_or_default();
        let issued_at = now_millis();
        let expires_at = issued_at.saturating_add(self.max_age_millis());
        let payload = serde_json::json!({
            "version": 2,
            "authority": authority,
            "id": anonymous_peer_id(),
            "issuedAt": issued_at,
            "expiresAt": expires_at,
        });
        let cookie = encode_cookie(2, &payload, &self.secret);
        AuthResponse::new(StatusCode::FOUND)
            .with_header("cache-control", "no-store")
            .with_header("location", "./api/remote.mux")
            .with_header("referrer-policy", "no-referrer")
            .with_header(
                "set-cookie",
                session_cookie(
                    &cookie_name(&authority),
                    &cookie,
                    expires_at,
                    self.max_age_millis() / 1000,
                    secure,
                ),
            )
    }

    /// The oracle's minimal 401 response.
    #[must_use]
    pub fn unauthorized(&self, method: &str) -> AuthResponse {
        AuthResponse::new(StatusCode::UNAUTHORIZED)
            .with_header("cache-control", "no-store")
            .with_header("content-type", "text/plain; charset=utf-8")
            .with_body(if method == "HEAD" {
                ""
            } else {
                UNAUTHORIZED_BODY
            })
    }

    fn max_age_millis(&self) -> u64 {
        u64::from(self.max_age_days) * DAY_MILLISECONDS
    }

    fn mint_index_cookie(
        &self,
        authority: &str,
        headers: &HeaderMap,
        secure: bool,
    ) -> AuthResponse {
        let issued_at = now_millis();
        let expires_at = issued_at.saturating_add(self.max_age_millis());
        let payload = serde_json::json!({
            "version": COOKIE_PAYLOAD_VERSION,
            "authority": authority,
            "issuedAt": issued_at,
            "expiresAt": expires_at,
        });
        let cookie = encode_cookie(COOKIE_PAYLOAD_VERSION, &payload, &self.secret);
        let name = cookie_name(authority);
        let mut response = AuthResponse::new(StatusCode::SEE_OTHER)
            .with_header("cache-control", "no-store")
            .with_header("location", "./")
            .with_header("referrer-policy", "no-referrer")
            .with_header(
                "set-cookie",
                session_cookie(
                    &name,
                    &cookie,
                    expires_at,
                    self.max_age_millis() / 1000,
                    secure,
                ),
            );
        let raw = headers
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok());
        for other in superseded_cookie_names(raw, &name) {
            response = response.with_header("set-cookie", session_cookie(&other, "", 0, 0, secure));
        }
        response
    }

    fn read_cookie(&self, headers: &HeaderMap, secure: bool) -> Option<serde_json::Value> {
        let authority = request_audience(headers, secure)?;
        let raw = headers.get(header::COOKIE)?.to_str().ok()?;
        let name = cookie_name(&authority);
        let value = cookie_value(raw, &name)?;
        let payload = decode_cookie(&value, &self.secret)?;
        if payload["authority"].as_str() != Some(authority.as_str()) {
            return None;
        }
        let issued_at = payload["issuedAt"].as_u64()?;
        let expires_at = payload["expiresAt"].as_u64()?;
        let now = now_millis();
        if issued_at > now
            || expires_at <= now
            || expires_at <= issued_at
            || expires_at - issued_at > self.max_age_millis()
        {
            return None;
        }
        Some(payload)
    }
}

impl AuthResponse {
    fn with_body(mut self, body: &str) -> Self {
        body.clone_into(&mut self.body);
        self
    }
}

/// Protocol-scoped cookie audience: the request's `host` header.
#[must_use]
pub fn request_audience(headers: &HeaderMap, secure: bool) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    if secure {
        Some(format!("https://{host}"))
    } else {
        Some(host.to_owned())
    }
}

/// Cookie name for one authority.
#[must_use]
pub fn cookie_name(authority: &str) -> String {
    format!(
        "{COOKIE_PREFIX}{}",
        base64url(&Sha256::digest(authority.as_bytes()))
    )
}

/// Read every value of one query parameter, in order.
#[must_use]
pub fn query_values(query: &str, name: &str) -> Vec<String> {
    let mut values = Vec::new();
    for segment in query.split('&') {
        if segment.is_empty() {
            continue;
        }
        let (key, value) = segment.split_once('=').unwrap_or((segment, ""));
        if percent_decode(key) == name {
            values.push(percent_decode(value));
        }
    }
    values
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let high = (bytes[index + 1] as char).to_digit(16);
                let low = (bytes[index + 2] as char).to_digit(16);
                match (high, low) {
                    (Some(high), Some(low)) => {
                        out.push((high * 16 + low) as u8);
                        index += 3;
                    }
                    _ => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn session_cookie(
    name: &str,
    value: &str,
    expires_at: u64,
    max_age_seconds: u64,
    secure: bool,
) -> String {
    let mut cookie = format!(
        "{name}={value}; Max-Age={max_age_seconds}; Path=/; Expires={}; HttpOnly; SameSite=Strict",
        http_date(expires_at)
    );
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// RFC 7231 IMF-fixdate, the form the oracle's `toUTCString` emits.
fn http_date(millis: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let total_seconds = millis / 1000;
    let days = total_seconds / 86_400;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        day,
        MONTHS[(month - 1) as usize],
        year,
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60,
    )
}

/// Howard Hinnant's civil-from-days conversion.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = i64::try_from(days).unwrap_or(i64::MAX) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (
        u64::try_from(year).unwrap_or(0),
        u64::try_from(month).unwrap_or(1),
        u64::try_from(day).unwrap_or(1),
    )
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn anonymous_peer_id() -> String {
    let mut seed = Sha256::new();
    seed.update(format!("{:?}", std::collections::hash_map::RandomState::new()).as_bytes());
    seed.update(now_millis().to_le_bytes());
    hex(&seed.finalize())
}

fn encode_cookie(version: u8, payload: &serde_json::Value, secret: &[u8; SECRET_BYTES]) -> String {
    let body = base64url(payload.to_string().as_bytes());
    let signature = base64url(&hmac_sha256(secret, body.as_bytes()));
    format!("v{version}.{body}.{signature}")
}

fn decode_cookie(value: &str, secret: &[u8; SECRET_BYTES]) -> Option<serde_json::Value> {
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let version = match parts[0] {
        "v1" => 1_u8,
        "v2" => 2_u8,
        _ => return None,
    };
    let body = parts[1];
    let expected = hmac_sha256(secret, body.as_bytes());
    let actual = base64url_decode(parts[2])?;
    if actual.len() != expected.len() || !constant_time_eq_bytes(&actual, &expected) {
        return None;
    }
    let decoded = serde_json::from_slice::<serde_json::Value>(&base64url_decode(body)?).ok()?;
    if decoded["version"].as_u64() != Some(u64::from(version)) {
        return None;
    }
    Some(decoded)
}

/// Split a Cookie header into name/value pairs without general Cookie decoding.
fn cookie_pairs(header_value: &str) -> Vec<(&str, &str)> {
    header_value
        .split(';')
        .filter_map(|segment| segment.split_once('='))
        .map(|(name, value)| (name.trim(), value.trim()))
        .collect()
}

/// Whether a name has the exact shape `cookie_name` generates.
fn generated_cookie_name(name: &str) -> bool {
    name.strip_prefix(COOKIE_PREFIX).is_some_and(|digest| {
        digest.len() == 43
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    })
}

/// Issue time a cookie value claims, read without checking its signature.
///
/// Another Harness home signs with a secret this process does not hold. The
/// result only orders cookies for expiry, never authenticates.
fn claimed_issued_at(value: &str) -> u64 {
    let Some(body) = value.split('.').nth(1) else {
        return 0;
    };
    let Some(decoded) = base64url_decode(body) else {
        return 0;
    };
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&decoded) else {
        return 0;
    };
    payload["issuedAt"].as_u64().unwrap_or(0)
}

/// Other authorities' cookies a sign-in expires.
///
/// Keep every generated-name cookie except `own_name` and the newest
/// [`RETAINED_OTHER_COOKIES`]; equal times keep request order.
fn superseded_cookie_names(header_value: Option<&str>, own_name: &str) -> Vec<String> {
    let Some(raw) = header_value else {
        return Vec::new();
    };
    let mut issued: Vec<(String, u64)> = Vec::new();
    for (name, value) in cookie_pairs(raw) {
        if name == own_name || !generated_cookie_name(name) {
            continue;
        }
        if let Some(existing) = issued.iter_mut().find(|(candidate, _)| candidate == name) {
            existing.1 = claimed_issued_at(value);
        } else {
            issued.push((name.to_owned(), claimed_issued_at(value)));
        }
    }
    issued.sort_by_key(|(_, issued_at)| std::cmp::Reverse(*issued_at));
    issued
        .into_iter()
        .skip(RETAINED_OTHER_COOKIES)
        .map(|(name, _)| name)
        .collect()
}

fn cookie_value(header_value: &str, name: &str) -> Option<String> {
    for segment in header_value.split(';') {
        if let Some((candidate, value)) = segment.split_once('=')
            && candidate.trim() == name
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

fn hmac_sha256(key: &[u8; SECRET_BYTES], message: &[u8]) -> [u8; 32] {
    let mut block = [0_u8; 64];
    block[..SECRET_BYTES].copy_from_slice(key);
    let mut inner = Sha256::new();
    for byte in block {
        inner.update([byte ^ 0x36]);
    }
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    for byte in block {
        outer.update([byte ^ 0x5c]);
    }
    outer.update(inner);
    outer.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = chunk.get(1).map_or(0, |byte| u32::from(*byte));
        let third = chunk.get(2).map_or(0, |byte| u32::from(*byte));
        let combined = (first << 16) | (second << 8) | third;
        out.push(BASE64URL[(combined >> 18) as usize & 0x3f] as char);
        out.push(BASE64URL[(combined >> 12) as usize & 0x3f] as char);
        if chunk.len() > 1 {
            out.push(BASE64URL[(combined >> 6) as usize & 0x3f] as char);
        }
        if chunk.len() > 2 {
            out.push(BASE64URL[combined as usize & 0x3f] as char);
        }
    }
    out
}

fn base64url_decode(value: &str) -> Option<Vec<u8>> {
    let mut accumulator = 0_u32;
    let mut bits = 0_u32;
    let mut out = Vec::with_capacity(value.len() * 3 / 4);
    for byte in value.bytes() {
        let digit = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        accumulator = (accumulator << 6) | digit;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((accumulator >> bits) & 0xff).ok()?);
        }
    }
    Some(out)
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    constant_time_eq_bytes(left.as_bytes(), right.as_bytes())
}

fn constant_time_eq_bytes(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).expect("value"));
        }
        map
    }

    #[test]
    fn mints_a_cookie_and_redirects() {
        let auth = LaunchAuth::new("launch");
        let request = headers(&[("host", "127.0.0.1:4000")]);
        let IndexOutcome::Respond(response) =
            auth.authorize_index("GET", "/", "token=launch", &request, false)
        else {
            panic!("expected a response");
        };
        assert_eq!(response.status, StatusCode::SEE_OTHER);
        assert_eq!(response.headers[0].1, "no-store");
        assert_eq!(response.headers[1].1, "./");
        assert_eq!(response.headers[2].1, "no-referrer");
        let cookie = &response.headers[3].1;
        assert!(cookie.starts_with(&format!("{}={}", cookie_name("127.0.0.1:4000"), "v1.")));
        assert!(cookie.ends_with("; HttpOnly; SameSite=Strict"));
        assert_eq!(
            response.headers[3].0, "set-cookie",
            "the cookie must be the last header"
        );
    }

    #[test]
    fn refuses_a_wrong_token_with_the_oracle_body() {
        let auth = LaunchAuth::new("launch");
        let request = headers(&[("host", "127.0.0.1:4000")]);
        let IndexOutcome::Respond(response) =
            auth.authorize_index("GET", "/", "token=other", &request, false)
        else {
            panic!("expected a response");
        };
        assert_eq!(response.status, StatusCode::UNAUTHORIZED);
        assert_eq!(response.body, UNAUTHORIZED_BODY);
        assert_eq!(response.headers[1].1, "text/plain; charset=utf-8");
    }

    #[test]
    fn trims_old_authority_cookies_on_sign_in() {
        let auth = LaunchAuth::new("launch");
        let own = cookie_name("127.0.0.1:9999");
        let secret = [7_u8; SECRET_BYTES];
        let mut pairs = Vec::new();
        for port in 1..=20_u64 {
            let authority = format!("127.0.0.1:{port}");
            let name = cookie_name(&authority);
            let value = encode_cookie(
                COOKIE_PAYLOAD_VERSION,
                &serde_json::json!({
                    "version": COOKIE_PAYLOAD_VERSION,
                    "authority": authority,
                    "issuedAt": port,
                    "expiresAt": port + 1,
                }),
                &secret,
            );
            pairs.push(format!("{name}={value}"));
        }
        let raw = pairs.join("; ");
        let expired = superseded_cookie_names(Some(&raw), &own);
        assert_eq!(expired.len(), 4);
        assert!(expired.iter().all(|name| name != &own));

        let request = headers(&[("host", "127.0.0.1:9999"), ("cookie", raw.as_str())]);
        let IndexOutcome::Respond(response) =
            auth.authorize_index("GET", "/", "token=launch", &request, false)
        else {
            panic!("expected a response");
        };
        let set_cookie: Vec<&str> = response
            .headers
            .iter()
            .filter(|(name, _)| name == "set-cookie")
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(set_cookie.len(), 1 + expired.len());
        assert!(set_cookie[0].starts_with(&own));
        assert!(
            set_cookie[1..]
                .iter()
                .all(|value| value.contains("Max-Age=0"))
        );
    }

    #[test]
    fn keeps_the_newest_sixteen_other_cookies() {
        let secret = [7_u8; SECRET_BYTES];
        let mut pairs = Vec::new();
        for port in 1..=18_u64 {
            let name = cookie_name(&format!("127.0.0.1:{port}"));
            let value = encode_cookie(
                COOKIE_PAYLOAD_VERSION,
                &serde_json::json!({ "issuedAt": port }),
                &secret,
            );
            pairs.push(format!("{name}={value}"));
        }
        let expired = superseded_cookie_names(Some(&pairs.join("; ")), "dsh-auth-other");
        assert_eq!(expired.len(), 2);
        assert_eq!(expired[0], cookie_name("127.0.0.1:2"));
        assert_eq!(expired[1], cookie_name("127.0.0.1:1"));
    }

    #[test]
    fn authenticates_the_minted_cookie_and_rejects_tampering() {
        let auth = LaunchAuth::new("launch");
        let request = headers(&[("host", "127.0.0.1:4000")]);
        let IndexOutcome::Respond(minted) =
            auth.authorize_index("GET", "/", "token=launch", &request, false)
        else {
            panic!("expected a response");
        };
        let cookie = minted.headers[3]
            .1
            .split(';')
            .next()
            .expect("cookie pair")
            .to_owned();
        let authenticated = headers(&[("host", "127.0.0.1:4000"), ("cookie", &cookie)]);
        assert!(auth.is_authenticated(&authenticated, false));
        assert_eq!(
            auth.authorize_index("GET", "/", "", &authenticated, false),
            IndexOutcome::Serve
        );
        let tampered = headers(&[
            ("host", "127.0.0.1:4000"),
            ("cookie", &format!("{cookie}x")),
        ]);
        assert!(!auth.is_authenticated(&tampered, false));
        let other_authority = headers(&[("host", "127.0.0.1:4001"), ("cookie", &cookie)]);
        assert!(!auth.is_authenticated(&other_authority, false));
    }

    #[test]
    fn connect_pins_its_statuses_and_body() {
        let auth = LaunchAuth::new("launch");
        let request = headers(&[("host", "127.0.0.1:4000")]);
        let bad = auth.authorize_connect(
            "GET",
            "/connect",
            "token=launch&interactions=x",
            &request,
            false,
        );
        assert_eq!(bad.status, StatusCode::BAD_REQUEST);
        assert_eq!(bad.body, INTERACTIONS_BODY);
        let missing = auth.authorize_connect("GET", "/connect", "", &request, false);
        assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
        let ok = auth.authorize_connect(
            "GET",
            "/connect",
            "token=launch&interactions=answer",
            &request,
            false,
        );
        assert_eq!(ok.status, StatusCode::FOUND);
        assert_eq!(ok.headers[1].1, "./api/remote.mux");
        assert!(ok.headers[3].1.contains("=v2."));
    }

    #[test]
    fn base64url_round_trips_and_dates_render() {
        for value in [&b""[..], &b"f"[..], &b"fo"[..], &b"foo"[..], &b"foobar"[..]] {
            let encoded = base64url(value);
            assert_eq!(base64url_decode(&encoded).expect("decode"), value);
        }
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(base64url(&[0xff, 0xfe, 0xfd]), "__79");
    }

    #[test]
    fn parses_repeated_query_values() {
        assert_eq!(query_values("a=1&b=2&a=3", "a"), vec!["1", "3"]);
        assert_eq!(query_values("token=a%2Bb", "token"), vec!["a+b"]);
        assert!(query_values("", "token").is_empty());
    }
}
