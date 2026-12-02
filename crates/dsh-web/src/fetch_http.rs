//! Bounded anonymous HTTP(S) retrieval for the web seam.
//!
//! Port of the pinned oracle `@deepseek-ai/dsh-web-fetch-http`: validates URLs,
//! follows only same-origin redirects, enforces time and size limits, classifies
//! and decodes text, and leaves presentation to the tool layer. Requests carry
//! no browser cookies or ambient credentials.

use crate::text::{truncate_utf16, utf16_len};
use crate::web::{WebError, WebFetchBody, WebFetchProvider, WebFetchRequest, WebFetchResult};
use async_trait::async_trait;
use encoding_rs::Encoding;
use reqwest::Url;
use reqwest::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, LOCATION, USER_AGENT};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Stable id this provider registers under.
pub const LOCAL_FETCH_PROVIDER_ID: &str = "http";

/// Maximum accepted request URL length enforced by the fetch provider.
pub const WEB_FETCH_MAX_URL_LENGTH: usize = 2048;

/// Default maximum response body size in bytes.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 5_000_000;

/// Default maximum decoded body length in characters.
pub const DEFAULT_MAX_BODY_CHARS: usize = 100_000;

/// Default fetch timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// Default maximum number of same-origin redirect hops.
pub const DEFAULT_MAX_REDIRECTS: u32 = 5;

/// Default `User-Agent`: an explicit product agent, never a browser disguise.
pub const DEFAULT_USER_AGENT: &str = "deepseek-harness/0.0.1 (+https://github.com/deepseek-ai)";

/// Picker description: what this provider suits and what it costs or cannot do.
pub const FETCH_PROVIDER_DESCRIPTION: &str = "Free, and can reach intranet and local addresses. Does not support pages that need \
     JavaScript or sign-in, or PDFs.";

/// The `Accept` header every request sends.
const ACCEPT_HEADER: &str = "text/html,application/xhtml+xml,text/*;q=0.9,application/json;q=0.8";

/// Resolved provider limits.
#[derive(Clone, Debug)]
pub struct HttpFetchLimits {
    /// Maximum response body size in bytes (read is aborted past this).
    pub max_response_bytes: usize,
    /// Maximum decoded body length in characters (truncated past this).
    pub max_body_chars: usize,
    /// Default fetch timeout in milliseconds.
    pub timeout_ms: u64,
    /// Maximum number of same-origin redirect hops to follow.
    pub max_redirects: u32,
    /// `User-Agent` header sent on every request.
    pub user_agent: String,
}

impl Default for HttpFetchLimits {
    fn default() -> Self {
        Self {
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            max_body_chars: DEFAULT_MAX_BODY_CHARS,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
        }
    }
}

impl HttpFetchLimits {
    /// Validate every resource limit, as the oracle's plugin load does.
    pub fn validate(&self) -> Result<(), String> {
        assert_positive("maxResponseBytes", self.max_response_bytes)?;
        assert_positive("maxBodyChars", self.max_body_chars)?;
        if self.timeout_ms == 0 {
            return Err("web-fetch-http: timeoutMs must be a positive finite number".to_owned());
        }
        if self.timeout_ms > 2_147_483_647 {
            return Err("web-fetch-http: timeoutMs must be no greater than 2147483647".to_owned());
        }
        Ok(())
    }
}

fn assert_positive(name: &str, value: usize) -> Result<(), String> {
    if value == 0 {
        return Err(format!(
            "web-fetch-http: {name} must be a positive finite number"
        ));
    }
    Ok(())
}

/// The anonymous HTTP(S) fetch provider.
pub struct HttpFetchProvider {
    limits: HttpFetchLimits,
    client: reqwest::Client,
}

impl HttpFetchProvider {
    /// Build the provider over resolved limits.
    #[must_use]
    pub fn new(limits: HttpFetchLimits) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { limits, client }
    }

    /// The limits this provider enforces.
    #[must_use]
    pub fn limits(&self) -> &HttpFetchLimits {
        &self.limits
    }

    /// Follow same-origin redirects up to the hop cap, then read the final
    /// response.
    async fn follow_and_read(&self, initial_url: &str) -> Result<WebFetchResult, WebError> {
        let mut current_url = validate_fetch_url(initial_url)?;
        let mut redirects_followed = 0u32;

        loop {
            let response = self.request_once(&current_url).await?;
            let status = response.status().as_u16();
            if is_redirect_status(status) {
                // Enforce the redirect budget before validating the next hop.
                if redirects_followed >= self.limits.max_redirects {
                    return Err(WebError::new(
                        "WEB_REDIRECT_BLOCKED",
                        format!(
                            "exceeded the maximum of {} redirects",
                            self.limits.max_redirects
                        ),
                    ));
                }
                let Some(location) = response.headers().get(LOCATION) else {
                    return Err(WebError::new(
                        "WEB_PROVIDER_ERROR",
                        format!("redirect response (HTTP {status}) without a Location header"),
                    ));
                };
                let location = location.to_str().map_err(|_error| {
                    WebError::new(
                        "WEB_PROVIDER_ERROR",
                        format!("redirect response (HTTP {status}) without a Location header"),
                    )
                })?;
                let target = current_url.join(location).map_err(|_error| {
                    WebError::new(
                        "WEB_PROVIDER_ERROR",
                        format!("invalid redirect Location \"{location}\""),
                    )
                })?;
                // Re-validate the target against the same transport hygiene a
                // direct request gets.
                let validated_target = validate_fetch_url(target.as_str())?;
                if !is_same_origin(&validated_target, &current_url) {
                    return Err(WebError::new(
                        "WEB_REDIRECT_BLOCKED",
                        format!(
                            "cross-origin redirect to {} is not followed automatically; retry against that URL directly",
                            validated_target.origin().ascii_serialization()
                        ),
                    ));
                }
                current_url = validated_target;
                redirects_followed += 1;
                continue;
            }

            return self.read_body(response, &current_url).await;
        }
    }

    /// Send one GET through the redirect-free client.
    async fn request_once(&self, url: &Url) -> Result<reqwest::Response, WebError> {
        self.client
            .get(url.clone())
            .header(USER_AGENT, &self.limits.user_agent)
            .header(ACCEPT, ACCEPT_HEADER)
            .send()
            .await
            .map_err(|error| translate_transport_failure(&error))
    }

    /// Read, byte-cap, classify, and decode the final response body.
    async fn read_body(
        &self,
        response: reqwest::Response,
        final_url: &Url,
    ) -> Result<WebFetchResult, WebError> {
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let Some(kind) = classify_content_type(content_type.as_deref()) else {
            return Err(WebError::new(
                "WEB_UNSUPPORTED_CONTENT_TYPE",
                format!(
                    "unsupported content type \"{}\"",
                    content_type.as_deref().unwrap_or("unknown")
                ),
            ));
        };
        let charset = parse_charset(content_type.as_deref());
        let decoder = decoder_for_charset(charset.as_deref())?;
        let status_code = response.status().as_u16();
        let (bytes, truncated_by_bytes) = self.read_capped(response).await?;
        let decoded = decode(&decoder, &bytes, truncated_by_bytes)?;
        let truncated_by_chars = utf16_len(&decoded) > self.limits.max_body_chars;
        let content = if truncated_by_chars {
            truncate_utf16(&decoded, self.limits.max_body_chars)
        } else {
            decoded
        };
        let body = if kind == "html" {
            WebFetchBody::Html(content)
        } else {
            WebFetchBody::Text(content)
        };
        Ok(WebFetchResult {
            url: final_url.to_string(),
            status_code,
            body,
            truncated: truncated_by_bytes || truncated_by_chars,
        })
    }

    /// Read the response stream up to `max_response_bytes`. A declared
    /// `Content-Length` over the cap rejects immediately; a stream that grows
    /// past the cap is cut short instead.
    async fn read_capped(
        &self,
        mut response: reqwest::Response,
    ) -> Result<(Vec<u8>, bool), WebError> {
        if let Some(declared) = response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            && declared > self.limits.max_response_bytes as u64
        {
            return Err(WebError::new(
                "WEB_FETCH_TOO_LARGE",
                format!(
                    "response exceeds the maximum of {} bytes",
                    self.limits.max_response_bytes
                ),
            ));
        }

        let mut bytes = Vec::new();
        let mut truncated_by_bytes = false;
        loop {
            let chunk = response
                .chunk()
                .await
                .map_err(|error| translate_transport_failure(&error))?;
            let Some(chunk) = chunk else {
                break;
            };
            let remaining = self.limits.max_response_bytes.saturating_sub(bytes.len());
            // Only DROPPED bytes count as truncation: a chunk that exactly fills
            // the remaining capacity keeps all its bytes.
            if chunk.len() > remaining {
                bytes.extend_from_slice(&chunk[..remaining]);
                truncated_by_bytes = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((bytes, truncated_by_bytes))
    }
}

#[async_trait]
impl WebFetchProvider for HttpFetchProvider {
    fn id(&self) -> &str {
        LOCAL_FETCH_PROVIDER_ID
    }

    fn description(&self) -> Option<&str> {
        Some(FETCH_PROVIDER_DESCRIPTION)
    }

    fn available(&self) -> bool {
        true
    }

    async fn fetch(
        &self,
        request: &WebFetchRequest,
        signal: &CancellationToken,
    ) -> Result<WebFetchResult, WebError> {
        if signal.is_cancelled() {
            return Err(WebError::new("WEB_ABORTED", "web fetch aborted"));
        }
        let operation = self.follow_and_read(&request.url);
        tokio::pin!(operation);
        tokio::select! {
            () = signal.cancelled() => Err(WebError::new("WEB_ABORTED", "web fetch aborted")),
            outcome = tokio::time::timeout(Duration::from_millis(self.limits.timeout_ms), operation) => {
                match outcome {
                    Ok(result) => result,
                    Err(_elapsed) => Err(WebError::new("WEB_FETCH_TIMEOUT", "web fetch timed out")),
                }
            }
        }
    }
}

/// Parse a request URL and enforce network-independent transport restrictions:
/// HTTP(S) only, no embedded credentials, and bounded length.
pub fn validate_fetch_url(input: &str) -> Result<Url, WebError> {
    if utf16_len(input) > WEB_FETCH_MAX_URL_LENGTH {
        return Err(WebError::new(
            "WEB_INVALID_URL",
            format!("URL exceeds the maximum length of {WEB_FETCH_MAX_URL_LENGTH}"),
        ));
    }
    let url = Url::parse(input)
        .map_err(|_error| WebError::new("WEB_INVALID_URL", format!("invalid URL: {input}")))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(WebError::new(
            "WEB_INVALID_URL",
            format!(
                "unsupported URL scheme \"{}:\" (only http and https are allowed)",
                url.scheme()
            ),
        ));
    }
    if !url.username().is_empty() || url.password().is_some_and(|password| !password.is_empty()) {
        return Err(WebError::new(
            "WEB_BLOCKED_URL",
            "credentials in URLs are not allowed",
        ));
    }
    Ok(url)
}

/// Two URLs are same-origin when scheme, hostname, and port match.
#[must_use]
pub fn is_same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// HTTP redirect status codes that carry a `Location`.
fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Classify a response `Content-Type` into a decodable body kind, or `None` for
/// an unsupported (e.g. binary) type.
#[must_use]
pub fn classify_content_type(content_type: Option<&str>) -> Option<&'static str> {
    let mime = content_type
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if mime == "text/html" || mime == "application/xhtml+xml" {
        return Some("html");
    }
    if mime.starts_with("text/") {
        return Some("text");
    }
    if mime == "application/json"
        || mime == "application/xml"
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
    {
        return Some("text");
    }
    None
}

/// Extract the lower-cased `charset` parameter from a response `Content-Type`.
#[must_use]
pub fn parse_charset(content_type: Option<&str>) -> Option<String> {
    for parameter in content_type.unwrap_or_default().split(';').skip(1) {
        let Some((key, value)) = parameter.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("charset") {
            continue;
        }
        let trimmed = value.trim_start();
        let value = trimmed.strip_prefix('"').unwrap_or(trimmed);
        let value = value
            .char_indices()
            .find_map(|(index, character)| matches!(character, '"' | ';').then_some(index))
            .map_or(value, |end| &value[..end]);
        let value = value.trim().to_ascii_lowercase();
        return if value.is_empty() { None } else { Some(value) };
    }
    None
}

/// The decoder one response body is read with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharsetDecoder {
    /// The declared (or defaulted) encoding.
    Declared(&'static Encoding),
    /// A malformed compound declaration containing a UTF-8 label: strict UTF-8.
    StrictUtf8,
}

/// Resolve the declared charset, defaulting to UTF-8 when absent. A malformed
/// comma- or whitespace-joined declaration containing a UTF-8 label requires
/// strict UTF-8; other unsupported declarations reject.
pub fn decoder_for_charset(charset: Option<&str>) -> Result<CharsetDecoder, WebError> {
    let declared = charset.unwrap_or("utf-8");
    if let Some(encoding) = Encoding::for_label(declared.as_bytes()) {
        return Ok(CharsetDecoder::Declared(encoding));
    }
    if declared
        .split([' ', ',', '\t', '\n', '\r'])
        .filter(|label| !label.is_empty())
        .any(is_utf8_label)
    {
        return Ok(CharsetDecoder::StrictUtf8);
    }
    Err(WebError::new(
        "WEB_UNSUPPORTED_CONTENT_TYPE",
        format!("unsupported charset \"{declared}\""),
    ))
}

/// Whether a label names UTF-8, including its standard aliases.
fn is_utf8_label(label: &str) -> bool {
    Encoding::for_label(label.as_bytes()) == Some(encoding_rs::UTF_8)
}

fn decode(
    decoder: &CharsetDecoder,
    bytes: &[u8],
    truncated_by_bytes: bool,
) -> Result<String, WebError> {
    match decoder {
        CharsetDecoder::Declared(encoding) => {
            let (decoded, _used, _had_errors) = encoding.decode(bytes);
            Ok(decoded.into_owned())
        }
        CharsetDecoder::StrictUtf8 => {
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
            match std::str::from_utf8(bytes) {
                Ok(text) => Ok(text.to_owned()),
                Err(error) if truncated_by_bytes && error.error_len().is_none() => {
                    // Only a real byte-cap truncation permits an incomplete
                    // UTF-8 suffix at EOF.
                    Ok(String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned())
                }
                Err(_error) => Err(WebError::new(
                    "WEB_UNSUPPORTED_CONTENT_TYPE",
                    "response body is not valid UTF-8 for the malformed charset declaration",
                )),
            }
        }
    }
}

/// Classify a transport rejection into a stable `WebError` code and a bounded
/// model-visible message.
fn translate_transport_failure(error: &reqwest::Error) -> WebError {
    let mut detail = error_chain(error).join(": ");
    if detail.chars().count() > 500 {
        detail = detail.chars().take(500).collect::<String>() + "…";
    }
    let lower = detail.to_ascii_lowercase();
    if error.is_timeout() || contains_os_error(&lower, &[10060, 110]) {
        return WebError::new(
            "WEB_FETCH_CONNECTION_TIMEOUT",
            format!("web fetch failed: the connection timed out: {detail}"),
        );
    }
    if lower.contains("dns")
        || lower.contains("name or service not known")
        || lower.contains("failed to lookup address")
        || lower.contains("no such host")
        || contains_os_error(&lower, &[11001, 11002, 11004])
    {
        return WebError::new(
            "WEB_FETCH_DNS_FAILED",
            format!("web fetch failed: could not resolve the host name: {detail}"),
        );
    }
    if lower.contains("certificate")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("handshake")
        || lower.contains("invalid peer certificate")
    {
        return WebError::new(
            "WEB_FETCH_CERTIFICATE_INVALID",
            format!("web fetch failed: the server certificate could not be verified: {detail}"),
        );
    }
    if lower.contains("refused") || contains_os_error(&lower, &[10061, 111]) {
        return WebError::new(
            "WEB_FETCH_CONNECTION_REFUSED",
            format!("web fetch failed: the server refused the connection: {detail}"),
        );
    }
    if lower.contains("unreachable")
        || lower.contains("no route")
        || contains_os_error(&lower, &[10051, 10065, 101, 113])
    {
        return WebError::new(
            "WEB_FETCH_NETWORK_UNREACHABLE",
            format!("web fetch failed: the network or host is unreachable: {detail}"),
        );
    }
    if lower.contains("connection reset")
        || lower.contains("connection closed")
        || lower.contains("unexpected eof")
        || lower.contains("broken pipe")
        || lower.contains("connection aborted")
        || lower.contains("forcibly closed")
        || contains_os_error(&lower, &[10054, 104])
    {
        return WebError::new(
            "WEB_FETCH_CONNECTION_INTERRUPTED",
            format!("web fetch failed: the connection was interrupted: {detail}"),
        );
    }
    WebError::new(
        "WEB_FETCH_NETWORK_ERROR",
        format!("web fetch failed: the network request failed: {detail}"),
    )
}

/// Collect every message in an error's `source` chain, innermost last.
fn error_chain(error: &(dyn std::error::Error + 'static)) -> Vec<String> {
    let mut messages = Vec::new();
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = current {
        let message = error.to_string();
        if !message.is_empty() {
            messages.push(message);
        }
        current = error.source();
    }
    messages
}

/// Whether a transport detail names one of the platform's error codes. Windows
/// localizes the OS message, so the numeric code is the stable signal.
fn contains_os_error(detail: &str, codes: &[i32]) -> bool {
    codes
        .iter()
        .any(|code| detail.contains(&format!("os error {code}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_scheme_credentials_and_length() {
        assert_eq!(
            validate_fetch_url("https://example.com/preflight")
                .expect("valid")
                .path(),
            "/preflight"
        );
        let error = validate_fetch_url("ftp://example.com").expect_err("scheme");
        assert_eq!(error.code, "WEB_INVALID_URL");
        assert_eq!(
            error.message,
            "unsupported URL scheme \"ftp:\" (only http and https are allowed)"
        );
        let error = validate_fetch_url("not a url").expect_err("invalid");
        assert_eq!(error.code, "WEB_INVALID_URL");
        assert_eq!(error.message, "invalid URL: not a url");
        let error = validate_fetch_url("https://user:pass@example.com").expect_err("credentials");
        assert_eq!(error.code, "WEB_BLOCKED_URL");
        assert_eq!(error.message, "credentials in URLs are not allowed");

        let prefix = "https://example.com/";
        let exact = format!(
            "{prefix}{}",
            "a".repeat(WEB_FETCH_MAX_URL_LENGTH - prefix.len())
        );
        assert!(validate_fetch_url(&exact).is_ok());
        let too_long = format!("{exact}a");
        let error = validate_fetch_url(&too_long).expect_err("length");
        assert_eq!(error.code, "WEB_INVALID_URL");
        assert_eq!(error.message, "URL exceeds the maximum length of 2048");
    }

    #[test]
    fn classifies_content_types() {
        assert_eq!(
            classify_content_type(Some("text/html; charset=utf-8")),
            Some("html")
        );
        assert_eq!(
            classify_content_type(Some("application/xhtml+xml")),
            Some("html")
        );
        assert_eq!(classify_content_type(Some("text/plain")), Some("text"));
        assert_eq!(
            classify_content_type(Some("application/json")),
            Some("text")
        );
        assert_eq!(
            classify_content_type(Some("application/ld+json")),
            Some("text")
        );
        assert_eq!(classify_content_type(Some("image/png")), None);
        assert_eq!(classify_content_type(None), None);
    }

    #[test]
    fn compares_origins() {
        assert!(is_same_origin(
            &Url::parse("https://a.com/x").expect("a"),
            &Url::parse("https://a.com/y").expect("b")
        ));
        assert!(!is_same_origin(
            &Url::parse("https://a.com").expect("a"),
            &Url::parse("https://b.com").expect("b")
        ));
        assert!(!is_same_origin(
            &Url::parse("http://a.com").expect("a"),
            &Url::parse("https://a.com").expect("b")
        ));
    }

    #[test]
    fn parses_charset_parameters() {
        assert_eq!(
            parse_charset(Some("text/html; charset=UTF-8")).as_deref(),
            Some("utf-8")
        );
        assert_eq!(
            parse_charset(Some("text/plain; charset=\"iso-8859-1\"")).as_deref(),
            Some("iso-8859-1")
        );
        assert_eq!(parse_charset(Some("text/plain")), None);
        assert_eq!(parse_charset(None), None);
    }

    #[test]
    fn resolves_decoders() {
        assert_eq!(
            decoder_for_charset(None).expect("default"),
            CharsetDecoder::Declared(encoding_rs::UTF_8)
        );
        assert_eq!(
            decoder_for_charset(Some("gb2312")).expect("gbk"),
            CharsetDecoder::Declared(encoding_rs::GBK)
        );
        for declaration in [
            "utf-8,gbk",
            "gbk,utf8",
            "not-a-charset, utf-8",
            "utf-8 utf8",
        ] {
            assert_eq!(
                decoder_for_charset(Some(declaration)).expect("strict"),
                CharsetDecoder::StrictUtf8,
                "{declaration}"
            );
        }
        for declaration in ["gb2312,gbk", "windows-1252,gbk", ","] {
            let error = decoder_for_charset(Some(declaration)).expect_err("unsupported");
            assert_eq!(error.code, "WEB_UNSUPPORTED_CONTENT_TYPE");
            assert_eq!(
                error.message,
                format!("unsupported charset \"{declaration}\"")
            );
        }
    }

    #[test]
    fn strict_utf8_allows_only_a_truncated_incomplete_suffix() {
        let decoder = CharsetDecoder::StrictUtf8;
        let error = decode(&decoder, &[0xE4, 0xB8], false).expect_err("incomplete");
        assert_eq!(error.code, "WEB_UNSUPPORTED_CONTENT_TYPE");
        assert_eq!(
            error.message,
            "response body is not valid UTF-8 for the malformed charset declaration"
        );
        assert_eq!(
            decode(&decoder, &[0xE4, 0xB8, 0xAD, 0xE6, 0x96], true).expect("truncated suffix"),
            "中"
        );
        let error = decode(&decoder, &[0x81, 0x20], true).expect_err("invalid");
        assert_eq!(error.code, "WEB_UNSUPPORTED_CONTENT_TYPE");
    }
}
