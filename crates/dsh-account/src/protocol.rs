//! The Platform authorization protocol: the two `auth-api` calls, the code
//! exchange, logout, and the response envelope every call answers.
//!
//! Port of `packages/account/deepseek-account/src/protocol.ts`'s request
//! builders and `platformRequest`. The oracle fetches with `redirect: 'error'`,
//! caps a body at 64 KiB, reads `{code: 0, data: {biz_code, biz_data}}`, and
//! classifies every failure into the five sign-in codes:
//!
//! * `no-response` — the transport rejected, including a request timeout;
//! * `expired` — HTTP 401, or top-level response code `40003`, on a request that
//!   carried the account token;
//! * `network` — any other non-2xx status, or a body the transport dropped;
//! * `protocol` — an unparseable or oversized body, a non-zero envelope `code`,
//!   or a non-zero business `biz_code`.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::error::{AccountError, AccountErrorCode};
use crate::transport::{
    AuthTransport, HttpMethod, PlatformRequest, PlatformResponse, TransportError,
};

/// Request header carrying the account token on every request it authenticates.
pub const ACCOUNT_TOKEN_HEADER: &str = "x-dsh-auth-token";

/// Largest response body the protocol reads.
pub const MAX_RESPONSE_BYTES: usize = 65_536;

/// Top-level response code Platform uses for an invalid authorization.
pub const INVALID_AUTHORIZATION_CODE: i64 = 40003;

/// Path of the registered browser callback.
pub const CALLBACK_PATH: &str = "/oauth/callback";
/// Path of the Platform authorization page.
pub const AUTHORIZE_PATH: &str = "/dsh/authorize";
/// Path of the Platform completion page.
pub const AUTHORIZED_PATH: &str = "/dsh/authorized";
/// Account profile endpoint.
pub const CURRENT_USER_PATH: &str = "/auth-api/v0/users/current";
/// Account wallet endpoint.
pub const USER_SUMMARY_PATH: &str = "/api/v0/users/get_user_summary";
/// Session logout endpoint.
pub const LOGOUT_PATH: &str = "/auth-api/v0/users/logout";

/// One authorization initialization response.
#[derive(Clone, Debug, PartialEq)]
pub struct Initialization {
    /// The platform-owned authorization page.
    pub authorize_url: String,
    /// The Platform request id the cancellation and exchange refer to.
    pub authorize_id: String,
    /// Server-advertised lifetime in seconds.
    pub expires_in_seconds: f64,
}

/// One authorization code exchange response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exchange {
    /// The account token.
    pub token: String,
    /// The platform-owned completion page.
    pub authorized_url: String,
}

/// `{origin}/auth-api/v0/dsh/<method>`.
#[must_use]
pub fn auth_endpoint(origin: &str, method: &str) -> String {
    format!("{origin}/auth-api/v0/dsh/{method}")
}

/// Whether a token is the printable-ASCII string the exchange validator accepts.
#[must_use]
pub fn is_valid_token(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

fn is_valid_url(value: &str) -> bool {
    reqwest::Url::parse(value).is_ok()
}

/// Parse an `auth_init` payload.
///
/// # Errors
///
/// Fails with the oracle's `protocol` failure when `authorize_url` is no URL,
/// `authorize_id` is empty, or `expires_in` is not a positive number.
pub fn parse_initialization(payload: &Value) -> Result<Initialization, AccountError> {
    let object = payload.as_object().ok_or_else(AccountError::protocol)?;
    let authorize_url = object
        .get("authorize_url")
        .and_then(Value::as_str)
        .filter(|value| is_valid_url(value))
        .ok_or_else(AccountError::protocol)?;
    let authorize_id = object
        .get("authorize_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(AccountError::protocol)?;
    let expires_in = object
        .get("expires_in")
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
        .ok_or_else(AccountError::protocol)?;
    Ok(Initialization {
        authorize_url: authorize_url.to_owned(),
        authorize_id: authorize_id.to_owned(),
        expires_in_seconds: expires_in,
    })
}

/// Parse an `auth_exchange` payload.
///
/// # Errors
///
/// Fails with the oracle's `protocol` failure when `token` is not a printable
/// non-empty string or `authorized_url` is no URL.
pub fn parse_exchange(payload: &Value) -> Result<Exchange, AccountError> {
    let object = payload.as_object().ok_or_else(AccountError::protocol)?;
    let token = object
        .get("token")
        .and_then(Value::as_str)
        .filter(|token| is_valid_token(token))
        .ok_or_else(AccountError::protocol)?;
    let authorized_url = object
        .get("authorized_url")
        .and_then(Value::as_str)
        .filter(|value| is_valid_url(value))
        .ok_or_else(AccountError::protocol)?;
    Ok(Exchange {
        token: token.to_owned(),
        authorized_url: authorized_url.to_owned(),
    })
}

/// The address of one transaction: the transport, the origin, and the deadline.
#[derive(Clone)]
pub struct PlatformCaller {
    /// The transport every request goes through.
    pub transport: std::sync::Arc<dyn AuthTransport>,
    /// The validated Platform origin.
    pub origin: String,
    /// One request's deadline.
    pub request_timeout: std::time::Duration,
}

impl std::fmt::Debug for PlatformCaller {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlatformCaller")
            .field("origin", &self.origin)
            .field("request_timeout", &self.request_timeout)
            .finish()
    }
}

impl PlatformCaller {
    /// Build one caller.
    #[must_use]
    pub fn new(
        transport: std::sync::Arc<dyn AuthTransport>,
        origin: &str,
        request_timeout: std::time::Duration,
    ) -> Self {
        Self {
            transport,
            origin: origin.to_owned(),
            request_timeout,
        }
    }

    /// `POST {origin}/auth-api/v0/dsh/<method>` with the deployment and client headers.
    ///
    /// # Errors
    ///
    /// Propagates the classified protocol failure.
    pub async fn auth_method(
        &self,
        method: &str,
        body: &Value,
        headers: &BTreeMap<String, String>,
    ) -> Result<Value, AccountError> {
        let mut headers = headers.clone();
        headers.insert("content-type".to_owned(), "application/json".to_owned());
        let request = PlatformRequest {
            method: HttpMethod::Post,
            url: auth_endpoint(&self.origin, method),
            headers,
            body: Some(serde_json::to_vec(body).unwrap_or_else(|_error| b"{}".to_vec())),
        };
        self.send(request).await
    }

    /// `POST {origin}/auth-api/v0/users/logout` carrying the account token.
    ///
    /// # Errors
    ///
    /// Propagates the classified protocol failure.
    pub async fn logout(
        &self,
        token: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<Value, AccountError> {
        let mut headers = headers.clone();
        headers.insert(ACCOUNT_TOKEN_HEADER.to_owned(), token.to_owned());
        let request = PlatformRequest {
            method: HttpMethod::Post,
            url: format!("{}{LOGOUT_PATH}", self.origin),
            headers,
            body: None,
        };
        self.send(request).await
    }

    /// `GET {origin}{path}` carrying the account token (profile and wallet reads).
    ///
    /// # Errors
    ///
    /// Propagates the classified protocol failure.
    pub async fn get_account(
        &self,
        path: &str,
        token: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<Value, AccountError> {
        let mut headers = headers.clone();
        headers.insert(ACCOUNT_TOKEN_HEADER.to_owned(), token.to_owned());
        let request = PlatformRequest {
            method: HttpMethod::Get,
            url: format!("{}{path}", self.origin),
            headers,
            body: None,
        };
        self.send(request).await
    }

    /// Send one request and classify its answer.
    ///
    /// # Errors
    ///
    /// See the module documentation for the five codes.
    pub async fn send(&self, request: PlatformRequest) -> Result<Value, AccountError> {
        let carries_token = request.headers.contains_key(ACCOUNT_TOKEN_HEADER);
        let response = self
            .transport
            .execute(request)
            .await
            .map_err(|error| transport_failure(&error))?;
        self.interpret(response, carries_token)
    }

    fn interpret(
        &self,
        response: PlatformResponse,
        carries_token: bool,
    ) -> Result<Value, AccountError> {
        if response.status == 401 && carries_token {
            return Err(AccountError::new(AccountErrorCode::Expired));
        }
        if !(200..300).contains(&response.status) {
            return Err(AccountError::new(AccountErrorCode::Network));
        }
        if response.body.len() > MAX_RESPONSE_BYTES {
            return Err(AccountError::protocol());
        }
        let payload: Value =
            serde_json::from_slice(&response.body).map_err(|_error| AccountError::protocol())?;
        if carries_token && payload_code(&payload) == Some(INVALID_AUTHORIZATION_CODE) {
            return Err(AccountError::new(AccountErrorCode::Expired));
        }
        let data = payload
            .as_object()
            .filter(|object| object.get("code").and_then(Value::as_i64) == Some(0))
            .and_then(|object| object.get("data"))
            .and_then(Value::as_object)
            .ok_or_else(AccountError::protocol)?;
        let biz_code = data
            .get("biz_code")
            .and_then(Value::as_i64)
            .ok_or_else(AccountError::protocol)?;
        if biz_code != 0 {
            // TODO(product-error-ui): product copy and UI for the supplied
            // biz_code values; until then a business failure is the generic one.
            return Err(AccountError::protocol());
        }
        Ok(data.get("biz_data").cloned().unwrap_or(Value::Null))
    }
}

fn transport_failure(error: &TransportError) -> AccountError {
    AccountError::new(AccountErrorCode::NoResponse).caused_by(error.clone())
}

/// The top-level `code` of one response payload.
fn payload_code(payload: &Value) -> Option<i64> {
    payload
        .as_object()
        .and_then(|object| object.get("code"))
        .and_then(Value::as_i64)
}

/// Build a JSON object from the pairs the protocol sends.
#[must_use]
pub fn json_object(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    let mut object = Map::new();
    for (name, value) in pairs {
        object.insert(name.to_owned(), value);
    }
    Value::Object(object)
}
