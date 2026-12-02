//! The real HTTP transport: one thin `reqwest` module.
//!
//! The oracle fetches with `redirect: 'error'`, so a redirect is a transport
//! failure rather than a response and is classified `no-response`, exactly like a
//! connection error. Timeouts are not configured here: every caller bounds its
//! own call with [`crate::account::DeepSeekAccount`]'s request deadline, or with
//! the revocation policy's.

use async_trait::async_trait;
use reqwest::redirect::Policy;

use crate::transport::{
    AuthTransport, HttpMethod, PlatformRequest, PlatformResponse, TransportError,
};

/// A `reqwest` transport with no redirect following and no cookie jar.
#[derive(Clone, Debug)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Build the transport.
    ///
    /// # Errors
    ///
    /// Fails when the TLS backend cannot be initialized.
    pub fn new() -> Result<Self, TransportError> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|error| TransportError::new(format!("http client unavailable: {error}")))?;
        Ok(Self { client })
    }

    /// Wrap a client the caller already configured.
    #[must_use]
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }
}

impl Default for ReqwestTransport {
    fn default() -> Self {
        Self::new().expect("the default TLS backend initializes")
    }
}

#[async_trait]
impl AuthTransport for ReqwestTransport {
    async fn execute(&self, request: PlatformRequest) -> Result<PlatformResponse, TransportError> {
        let method = match request.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
        };
        let mut builder = self.client.request(method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| TransportError::new(error.to_string()))?;
        let status = response.status();
        if status.is_redirection() {
            // `redirect: 'error'`: a redirect never reaches the protocol layer.
            return Err(TransportError::new(format!(
                "redirect not followed (HTTP {})",
                status.as_u16()
            )));
        }
        let body = response
            .bytes()
            .await
            .map_err(|error| TransportError::new(error.to_string()))?;
        Ok(PlatformResponse::new(status.as_u16(), body.to_vec()))
    }
}
