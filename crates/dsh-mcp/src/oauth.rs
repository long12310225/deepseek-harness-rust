//! OAuth grant consumption for Streamable HTTP MCP servers.
//!
//! The interactive browser authorization is owned by the desktop/sidecar's
//! official MCP client; this Rust CLI client reads and refreshes the same
//! `mcp-client/<id>` grant from `$DSH_HOME/.credentials.yaml`. That keeps one
//! authorization identity for both surfaces without duplicating the browser
//! callback and authorization service in the CLI.

use crate::config::OAuthConfig;
use crate::error::{MCP_AUTHORIZATION_REQUIRED, MCP_OAUTH_FAILED, McpError};
use dsh_credentials::{
    CredentialKey, CredentialProviderConfig, CredentialRecord, LocalCredentialProvider,
    resolve_dsh_home,
};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

/// A cached access token and the epoch milliseconds at which it expires.
#[derive(Clone, Debug)]
struct Cached {
    token: String,
    expires_at: Option<u64>,
}

/// Reads and refreshes one server's shared OAuth grant.
#[derive(Clone, Debug)]
pub struct OAuthTokenSource {
    config: OAuthConfig,
    home: PathBuf,
    cached: Arc<Mutex<Option<Cached>>>,
}

impl OAuthTokenSource {
    /// Bind a token source to one grant and the harness home.
    #[must_use]
    pub fn new(config: OAuthConfig) -> Self {
        Self::with_home(config, resolve_dsh_home(None))
    }

    /// Bind a token source to an explicit harness home.
    #[must_use]
    pub fn with_home(config: OAuthConfig, home: PathBuf) -> Self {
        Self {
            config,
            home,
            cached: Arc::new(Mutex::new(None)),
        }
    }

    /// Return the `Authorization` header value, refreshing an expired grant.
    ///
    /// # Errors
    ///
    /// Returns `MCP_AUTHORIZATION_REQUIRED` when no grant is stored and
    /// `MCP_OAUTH_FAILED` when the refresh or the credential write fails.
    pub async fn authorization(&self) -> Result<String, McpError> {
        let mut cached = self.cached.lock().await;
        if let Some(value) = cached.as_ref()
            && value
                .expires_at
                .is_none_or(|expires| expires > now_ms().saturating_add(60_000))
        {
            return Ok(value.token.clone());
        }
        let grant = self.read_grant()?;
        let tokens = grant
            .get("tokens")
            .and_then(Value::as_object)
            .ok_or_else(|| oauth_failed("MCP OAuth grant has no tokens"))?;
        let access = tokens
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| oauth_failed("MCP OAuth grant has no access token"))?;
        let expires_at = grant_expiry(&grant, tokens);
        if expires_at.is_none_or(|expires| expires > now_ms().saturating_add(60_000)) {
            let header = bearer(tokens, access);
            *cached = Some(Cached {
                token: header.clone(),
                expires_at,
            });
            return Ok(header);
        }
        let refreshed = self.refresh(&grant, tokens).await?;
        *cached = Some(refreshed.clone());
        Ok(refreshed.token)
    }

    fn provider(&self) -> Result<LocalCredentialProvider, McpError> {
        LocalCredentialProvider::open(CredentialProviderConfig {
            dsh_home: Some(self.home.clone()),
            watch: false,
            load_dotenv: false,
            ..CredentialProviderConfig::default()
        })
        .map_err(|error| oauth_failed(format!("MCP OAuth credentials unavailable: {error}")))
    }

    fn read_grant(&self) -> Result<Value, McpError> {
        let key = CredentialKey::parse(&self.config.credential_key)
            .map_err(|error| oauth_failed(format!("invalid MCP OAuth credential key: {error}")))?;
        let provider = self.provider()?;
        let Some(record) = provider.read_record(&key) else {
            return Err(McpError::Local {
                code: MCP_AUTHORIZATION_REQUIRED,
                message: format!(
                    "mcp-client: no OAuth grant is stored at {}; authorize this server in the desktop or dsh UI first",
                    self.config.credential_key
                ),
            });
        };
        match record {
            CredentialRecord::Grant { payload } => Ok(payload),
            CredentialRecord::ApiKey { .. } => Err(oauth_failed(
                "MCP OAuth credential key holds an API-key record, not a grant",
            )),
        }
    }

    async fn refresh(
        &self,
        grant: &Value,
        tokens: &Map<String, Value>,
    ) -> Result<Cached, McpError> {
        let refresh_token = tokens
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                McpError::Local {
                    code: MCP_AUTHORIZATION_REQUIRED,
                    message: format!(
                        "mcp-client: OAuth grant at {} expired and has no refresh token; reauthorize the server",
                        self.config.credential_key
                    ),
                }
            })?;
        let endpoint = grant
            .get("metadata")
            .and_then(|metadata| metadata.get("token_endpoint"))
            .or_else(|| grant.get("tokenEndpoint"))
            .and_then(Value::as_str)
            .ok_or_else(|| oauth_failed("MCP OAuth grant has no token endpoint"))?;
        let client_id = self
            .config
            .client_id
            .as_deref()
            .or_else(|| grant.get("clientId").and_then(Value::as_str))
            .ok_or_else(|| oauth_failed("MCP OAuth grant has no client id"))?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| oauth_failed(format!("MCP OAuth client failed: {error}")))?;
        let mut form = vec![
            ("grant_type", "refresh_token".to_owned()),
            ("refresh_token", refresh_token.to_owned()),
            ("client_id", client_id.to_owned()),
        ];
        if let Some(scope) = self
            .config
            .scope
            .as_deref()
            .or_else(|| grant.get("configuredScope").and_then(Value::as_str))
        {
            form.push(("scope", scope.to_owned()));
        }
        let response = client
            .post(endpoint)
            .form(&form)
            .timeout(std::time::Duration::from_millis(
                self.config.request_timeout_ms,
            ))
            .send()
            .await
            .map_err(|error| oauth_failed(format!("MCP OAuth refresh request failed: {error}")))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| oauth_failed(format!("MCP OAuth refresh body failed: {error}")))?;
        if !status.is_success() {
            return Err(oauth_failed(format!(
                "MCP OAuth refresh returned HTTP {}: {}",
                status.as_u16(),
                body.trim()
            )));
        }
        let next: Value = serde_json::from_str(&body)
            .map_err(|error| oauth_failed(format!("MCP OAuth refresh JSON failed: {error}")))?;
        let Some(access) = next.get("access_token").and_then(Value::as_str) else {
            return Err(oauth_failed("MCP OAuth refresh returned no access_token"));
        };
        let expires_in = next.get("expires_in").and_then(Value::as_u64);
        let token_type = next
            .get("token_type")
            .and_then(Value::as_str)
            .unwrap_or("Bearer");
        let header = format!("{token_type} {access}");

        let key = CredentialKey::parse(&self.config.credential_key)
            .map_err(|error| oauth_failed(format!("invalid MCP OAuth credential key: {error}")))?;
        let mut provider = self.provider()?;
        let mut updated = grant.clone();
        if let Some(object) = updated.as_object_mut() {
            let token_object = object
                .entry("tokens")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| oauth_failed("MCP OAuth grant tokens are not an object"))?;
            token_object.insert("access_token".to_owned(), json!(access));
            token_object.insert("token_type".to_owned(), json!(token_type));
            if let Some(refresh) = next.get("refresh_token").and_then(Value::as_str) {
                token_object.insert("refresh_token".to_owned(), json!(refresh));
            }
            if let Some(expires_in) = expires_in {
                token_object.insert("expires_in".to_owned(), json!(expires_in));
                object.insert(
                    "expiresAt".to_owned(),
                    json!(now_ms().saturating_add(expires_in.saturating_mul(1000))),
                );
            } else {
                object.remove("expiresAt");
            }
        }
        provider
            .modify_record(&key, |current| match current {
                Some(CredentialRecord::Grant { .. }) => {
                    Ok(Some(CredentialRecord::Grant { payload: updated }))
                }
                _ => Ok(None),
            })
            .map_err(|error| oauth_failed(format!("MCP OAuth credential write failed: {error}")))?;
        Ok(Cached {
            token: header,
            expires_at: expires_in.map(|seconds| now_ms().saturating_add(seconds * 1000)),
        })
    }
}

fn grant_expiry(grant: &Value, tokens: &Map<String, Value>) -> Option<u64> {
    grant.get("expiresAt").and_then(Value::as_u64).or_else(|| {
        tokens
            .get("expires_in")
            .and_then(Value::as_u64)
            .map(|seconds| now_ms().saturating_add(seconds.saturating_mul(1000)))
    })
}

fn bearer(tokens: &Map<String, Value>, access: &str) -> String {
    let token_type = tokens
        .get("token_type")
        .and_then(Value::as_str)
        .unwrap_or("Bearer");
    format!("{token_type} {access}")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn oauth_failed(message: impl Into<String>) -> McpError {
    McpError::Local {
        code: MCP_OAUTH_FAILED,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_credentials::{
        CredentialKey, CredentialProviderConfig, CredentialRecord, LocalCredentialProvider,
    };
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn store_grant(home: &std::path::Path, key: &str, payload: Value) {
        let mut provider = LocalCredentialProvider::open(CredentialProviderConfig {
            dsh_home: Some(home.to_path_buf()),
            watch: false,
            load_dotenv: false,
            ..CredentialProviderConfig::default()
        })
        .expect("provider");
        let key = CredentialKey::parse(key).expect("key");
        provider
            .modify_record(&key, |_| {
                Ok(Some(CredentialRecord::Grant {
                    payload: payload.clone(),
                }))
            })
            .expect("grant");
    }

    #[test]
    fn a_live_grant_is_a_bearer_header() {
        let directory = tempfile::tempdir().expect("temp");
        store_grant(
            directory.path(),
            "mcp-client/test",
            json!({
                "type": "mcp-oauth-grant",
                "clientId": "client",
                "tokens": {"access_token": "live", "token_type": "Bearer"},
                "expiresAt": now_ms() + 3_600_000,
            }),
        );
        let source = OAuthTokenSource::with_home(
            OAuthConfig::new("mcp-client/test"),
            directory.path().to_path_buf(),
        );
        let header = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(source.authorization())
            .expect("header");
        assert_eq!(header, "Bearer live");
    }

    #[test]
    fn a_missing_grant_requires_authorization() {
        let directory = tempfile::tempdir().expect("temp");
        let source = OAuthTokenSource::with_home(
            OAuthConfig::new("mcp-client/test"),
            directory.path().to_path_buf(),
        );
        let error = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(source.authorization())
            .expect_err("missing");
        assert_eq!(error.code(), MCP_AUTHORIZATION_REQUIRED);
    }

    #[tokio::test]
    async fn an_expired_grant_refreshes_and_persists() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let endpoint = format!(
            "http://127.0.0.1:{}/token",
            listener.local_addr().expect("addr").port()
        );
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = vec![0u8; 4096];
            let read = socket.read(&mut request).await.expect("read");
            let request = String::from_utf8_lossy(&request[..read]);
            assert!(request.contains("grant_type=refresh_token"), "{request}");
            let body = json!({
                "access_token": "refreshed",
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": "next",
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.expect("write");
        });
        let directory = tempfile::tempdir().expect("temp");
        store_grant(
            directory.path(),
            "mcp-client/test",
            json!({
                "type": "mcp-oauth-grant",
                "clientId": "client",
                "metadata": {"token_endpoint": endpoint},
                "tokens": {
                    "access_token": "expired",
                    "refresh_token": "old",
                    "token_type": "Bearer",
                },
                "expiresAt": now_ms().saturating_sub(1000),
            }),
        );
        let source = OAuthTokenSource::with_home(
            OAuthConfig::new("mcp-client/test").with_client_id("client"),
            directory.path().to_path_buf(),
        );
        let header = source.authorization().await.expect("refresh");
        assert_eq!(header, "Bearer refreshed");
        server.await.expect("server");
        let provider = LocalCredentialProvider::open(CredentialProviderConfig {
            dsh_home: Some(directory.path().to_path_buf()),
            watch: false,
            load_dotenv: false,
            ..CredentialProviderConfig::default()
        })
        .expect("provider");
        let key = CredentialKey::parse("mcp-client/test").expect("key");
        let CredentialRecord::Grant { payload } = provider.read_record(&key).expect("record")
        else {
            panic!("grant");
        };
        assert_eq!(payload["tokens"]["access_token"], "refreshed");
        assert_eq!(payload["tokens"]["refresh_token"], "next");
    }
}
