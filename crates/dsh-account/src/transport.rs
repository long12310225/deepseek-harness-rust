//! The pluggable HTTP transport every Platform request goes through.
//!
//! The oracle calls the global `fetch`; the port takes [`AuthTransport`] so a
//! test scripts exact responses without a socket. The transport carries bytes
//! only: status handling, the response envelope, and the authorization rules
//! belong to [`crate::protocol`].

use std::collections::BTreeMap;

use async_trait::async_trait;

/// The HTTP method of one Platform request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
}

impl HttpMethod {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// One outbound Platform request, exactly as the oracle builds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformRequest {
    /// HTTP method.
    pub method: HttpMethod,
    /// Absolute URL.
    pub url: String,
    /// Request headers; names are lowercase.
    pub headers: BTreeMap<String, String>,
    /// Request body, when the method carries one.
    pub body: Option<Vec<u8>>,
}

impl PlatformRequest {
    /// The path (and query) of the request, for diagnostics.
    #[must_use]
    pub fn path(&self) -> String {
        reqwest::Url::parse(&self.url).map_or_else(
            |_error| self.url.clone(),
            |url| match url.query() {
                Some(query) => format!("{}?{query}", url.path()),
                None => url.path().to_owned(),
            },
        )
    }

    /// The request body parsed as JSON, when it is one.
    #[must_use]
    pub fn json_body(&self) -> Option<serde_json::Value> {
        let body = self.body.as_deref()?;
        serde_json::from_slice(body).ok()
    }
}

/// One inbound Platform response, before any interpretation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformResponse {
    /// HTTP status.
    pub status: u16,
    /// Response body bytes.
    pub body: Vec<u8>,
}

impl PlatformResponse {
    /// Build one response.
    #[must_use]
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }
}

/// A transport failure: `fetch` rejected before returning a response.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TransportError {
    /// The failure text. Never contains a token or a request body.
    pub message: String,
}

impl TransportError {
    /// Build one failure.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// The HTTP transport one account service sends its Platform requests through.
#[async_trait]
pub trait AuthTransport: Send + Sync {
    /// Send one request and return the response, whatever its status.
    ///
    /// # Errors
    ///
    /// Fails when no response arrived at all: a connection error, a timeout, or
    /// a redirect the transport refused to follow.
    async fn execute(&self, request: PlatformRequest) -> Result<PlatformResponse, TransportError>;
}

#[async_trait]
impl<T: AuthTransport + ?Sized> AuthTransport for std::sync::Arc<T> {
    async fn execute(&self, request: PlatformRequest) -> Result<PlatformResponse, TransportError> {
        (**self).execute(request).await
    }
}
