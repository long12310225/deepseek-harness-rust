//! Streamable HTTP transport for MCP servers.
//!
//! One JSON-RPC message is POSTed to the endpoint with `Accept:
//! application/json, text/event-stream`. A `202` response carries no message;
//! a `200` response is either one JSON message or an SSE stream whose `data:`
//! events carry JSON-RPC messages. The initialize response's `Mcp-Session-Id`
//! is echoed on every later request.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};

use crate::config::OAuthConfig;
use crate::error::{MCP_AUTHORIZATION_REQUIRED, McpError};
use crate::oauth::OAuthTokenSource;

/// One connected Streamable HTTP endpoint.
#[derive(Clone, Debug)]
pub struct StreamableHttpTransport {
    client: reqwest::Client,
    url: String,
    headers: BTreeMap<String, String>,
    oauth: Option<OAuthTokenSource>,
    session_id: Option<String>,
    protocol_version: Option<String>,
}

impl StreamableHttpTransport {
    /// Build a transport for one endpoint.
    ///
    /// # Errors
    ///
    /// Returns a wire diagnostic for an unparsable URL or invalid header.
    pub fn new(
        url: &str,
        headers: &BTreeMap<String, String>,
        oauth: Option<OAuthConfig>,
    ) -> Result<Self, McpError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| McpError::Wire(error.to_string()))?;
        let url = reqwest::Url::parse(url)
            .map_err(|error| McpError::Wire(format!("invalid MCP URL: {error}")))?
            .to_string();
        for (name, value) in headers {
            HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| McpError::Wire(format!("invalid MCP header {name:?}: {error}")))?;
            HeaderValue::from_str(value)
                .map_err(|error| McpError::Wire(format!("invalid MCP header {name:?}: {error}")))?;
        }
        Ok(Self {
            client,
            url,
            headers: headers.clone(),
            oauth: oauth.map(OAuthTokenSource::new),
            session_id: None,
            protocol_version: None,
        })
    }

    /// The negotiated `Mcp-Session-Id`, when the server issued one.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Record the negotiated protocol revision for later requests.
    pub fn set_protocol_version(&mut self, version: impl Into<String>) {
        self.protocol_version = Some(version.into());
    }

    fn header_map(&self) -> Result<HeaderMap, McpError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        for (name, value) in &self.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| McpError::Wire(error.to_string()))?;
            let value =
                HeaderValue::from_str(value).map_err(|error| McpError::Wire(error.to_string()))?;
            headers.insert(name, value);
        }
        if let Some(session) = &self.session_id {
            headers.insert(
                HeaderName::from_static("mcp-session-id"),
                HeaderValue::from_str(session)
                    .map_err(|error| McpError::Wire(error.to_string()))?,
            );
        }
        if let Some(version) = &self.protocol_version {
            headers.insert(
                HeaderName::from_static("mcp-protocol-version"),
                HeaderValue::from_str(version)
                    .map_err(|error| McpError::Wire(error.to_string()))?,
            );
        }
        Ok(headers)
    }

    /// POST one message and return the messages the response carried.
    async fn post(&mut self, message: &Value, timeout_ms: u64) -> Result<Vec<Value>, McpError> {
        let mut headers = self.header_map()?;
        if let Some(oauth) = &self.oauth {
            let value = oauth.authorization().await?;
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&value).map_err(|error| McpError::Wire(error.to_string()))?,
            );
        }
        let response = self
            .client
            .post(&self.url)
            .headers(headers)
            .timeout(Duration::from_millis(timeout_ms))
            .json(message)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    McpError::Timeout
                } else {
                    McpError::Wire(error.to_string())
                }
            })?;
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
        {
            self.session_id = Some(session.to_owned());
        }
        let status = response.status();
        if status.as_u16() == 401 && self.oauth.is_some() {
            return Err(McpError::Local {
                code: MCP_AUTHORIZATION_REQUIRED,
                message:
                    "mcp-client: MCP server rejected the OAuth access token; reauthorize the server"
                        .to_owned(),
            });
        }
        if status.as_u16() == 202 || status.as_u16() == 204 {
            return Ok(Vec::new());
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(McpError::Wire(format!(
                "MCP HTTP {}: {}",
                status.as_u16(),
                body.trim()
            )));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let text = response
            .text()
            .await
            .map_err(|error| McpError::Wire(error.to_string()))?;
        if content_type.contains("text/event-stream") {
            parse_sse(&text)
        } else {
            parse_json_messages(&text)
        }
    }

    /// Send one message without expecting a result (notifications and answers).
    ///
    /// # Errors
    ///
    /// Returns a transport failure.
    pub async fn send(&mut self, message: &Value, timeout_ms: u64) -> Result<(), McpError> {
        self.post(message, timeout_ms).await.map(|_| ())
    }

    /// Send one JSON-RPC request and return its result.
    ///
    /// # Errors
    ///
    /// Returns the server's JSON-RPC error, a timeout, or a transport failure.
    pub async fn request(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, McpError> {
        let messages = self
            .post(
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": method,
                    "params": params,
                }),
                timeout_ms,
            )
            .await?;
        let mut pending = Vec::new();
        for message in messages {
            if let Some(request_id) = message.get("id").cloned()
                && message.get("method").is_some()
            {
                pending.push((request_id, message));
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| error.to_string());
                return Err(McpError::Server {
                    code,
                    message: text,
                });
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
        for (request_id, request) in pending {
            let method = request
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let response = if method == "ping" {
                json!({"jsonrpc": "2.0", "id": request_id, "result": {}})
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32601, "message": format!("method not found: {method}")},
                })
            };
            let _ = self.post(&response, timeout_ms).await;
        }
        Err(McpError::Closed)
    }

    /// Send one JSON-RPC notification.
    ///
    /// # Errors
    ///
    /// Returns a transport failure.
    pub async fn notify(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<(), McpError> {
        self.post(
            &json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": params,
            }),
            timeout_ms,
        )
        .await
        .map(|_| ())
    }
}

fn parse_json_messages(text: &str) -> Result<Vec<Value>, McpError> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(messages)) => Ok(messages),
        Ok(message) => Ok(vec![message]),
        Err(error) => Err(McpError::Wire(format!(
            "invalid JSON-RPC response: {error}"
        ))),
    }
}

fn parse_sse(text: &str) -> Result<Vec<Value>, McpError> {
    let mut messages = Vec::new();
    let mut data = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
            continue;
        }
        if line.trim().is_empty() && !data.is_empty() {
            if let Ok(message) = serde_json::from_str::<Value>(&data) {
                messages.push(message);
            }
            data.clear();
        }
    }
    if !data.is_empty()
        && let Ok(message) = serde_json::from_str::<Value>(&data)
    {
        messages.push(message);
    }
    if messages.is_empty() {
        return Err(McpError::Wire(
            "event stream carried no JSON-RPC messages".to_owned(),
        ));
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn serve_once(response: &'static [u8]) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let read = socket.read(&mut buffer).await.expect("read");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            socket.write_all(response).await.expect("write");
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{address}/mcp"), task)
    }

    #[tokio::test]
    async fn parses_a_json_response_and_captures_the_session() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: session-1\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let (url, request) = serve_once(Box::leak(response.into_boxed_str()).as_bytes()).await;
        let mut transport =
            StreamableHttpTransport::new(&url, &BTreeMap::new(), None).expect("transport");
        let result = transport
            .request(1, "initialize", json!({}), 5_000)
            .await
            .expect("request");
        assert_eq!(result, json!({"ok": true}));
        assert_eq!(transport.session_id(), Some("session-1"));
        let request = request.await.expect("server");
        assert!(request.contains("\"method\":\"initialize\""));
        assert!(request.to_lowercase().contains("text/event-stream"));
    }

    #[tokio::test]
    async fn parses_an_sse_response() {
        let body =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let (url, _request) = serve_once(Box::leak(response.into_boxed_str()).as_bytes()).await;
        let mut transport =
            StreamableHttpTransport::new(&url, &BTreeMap::new(), None).expect("transport");
        let result = transport
            .request(1, "initialize", json!({}), 5_000)
            .await
            .expect("request");
        assert_eq!(result, json!({"ok": true}));
    }
}
