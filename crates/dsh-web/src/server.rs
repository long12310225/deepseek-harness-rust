//! Loopback HTTP/WS host for the vendored web client.

use axum::{
    Json, Router,
    extract::{
        State as AxumState,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower_http::services::{ServeDir, ServeFile};

/// API authentication policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebAuth {
    /// No token required.
    Anonymous,
    /// Require `Authorization: Bearer <token>` or `x-dsh-token: <token>`.
    Required(String),
}

/// Server configuration.
#[derive(Clone, Debug)]
pub struct WebServerConfig {
    /// Bind address; use port 0 for an ephemeral port.
    pub bind: SocketAddr,
    /// Built frontend directory.
    pub static_dir: PathBuf,
    /// API auth policy.
    pub auth: WebAuth,
}

impl WebServerConfig {
    /// Build a loopback configuration.
    #[must_use]
    pub fn loopback(static_dir: impl Into<PathBuf>, auth: WebAuth) -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            static_dir: static_dir.into(),
            auth,
        }
    }
}

/// A running server.
pub struct WebServerHandle {
    addr: SocketAddr,
    shutdown: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}

impl WebServerHandle {
    /// Bound address.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Base URL.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Stop the server.
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        let _ = self.join.await;
    }
}

struct ServerState {
    auth: WebAuth,
}

/// Start the web host.
pub async fn start_server(config: WebServerConfig) -> Result<WebServerHandle, String> {
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(|error| format!("cannot bind {}: {error}", config.bind))?;
    let addr = listener
        .local_addr()
        .map_err(|error| format!("cannot read bound address: {error}"))?;
    let index = config.static_dir.join("index.html");
    let state = Arc::new(ServerState {
        auth: config.auth.clone(),
    });
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/session/list", post(session_list))
        .route("/api/remote.mux", get(ws))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authorize,
        ));
    let app = Router::new()
        .merge(api)
        .fallback_service(
            ServeDir::new(&config.static_dir).not_found_service(ServeFile::new(index)),
        )
        .with_state(state);
    let shutdown = CancellationToken::new();
    let signal = shutdown.clone();
    let join = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            signal.cancelled().await;
        });
        if let Err(error) = server.await {
            eprintln!("dsh web server: {error}");
        }
    });
    Ok(WebServerHandle {
        addr,
        shutdown,
        join,
    })
}

async fn authorize(
    AxumState(state): AxumState<Arc<ServerState>>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path();
    if path == "/api/health" {
        return next.run(request).await;
    }
    let WebAuth::Required(expected) = &state.auth else {
        return next.run(request).await;
    };
    let bearer = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let token = headers
        .get("x-dsh-token")
        .and_then(|value| value.to_str().ok());
    if bearer == Some(expected.as_str()) || token == Some(expected.as_str()) {
        next.run(request).await
    } else {
        (StatusCode::UNAUTHORIZED, "unauthorized").into_response()
    }
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true}))
}

async fn session_list() -> Json<Value> {
    Json(json!({"sessions": []}))
}

async fn ws(
    upgrade: WebSocketUpgrade,
    AxumState(state): AxumState<Arc<ServerState>>,
) -> impl IntoResponse {
    let _ = state;
    upgrade.on_upgrade(handle_socket)
}

async fn handle_socket(mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            Message::Text(text) => {
                let _ = socket.send(Message::Text(text)).await;
            }
            Message::Ping(payload) => {
                let _ = socket.send(Message::Pong(payload)).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fixture_server(auth: WebAuth) -> (tempfile::TempDir, WebServerHandle) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html>hi</html>").expect("index");
        std::fs::write(dir.path().join("asset.txt"), "asset").expect("asset");
        let server = start_server(WebServerConfig::loopback(dir.path(), auth))
            .await
            .expect("server");
        (dir, server)
    }

    #[tokio::test]
    async fn serves_health_static_and_spa_fallback() {
        let (_dir, server) = fixture_server(WebAuth::Anonymous).await;
        let client = reqwest::Client::new();
        let health: Value = client
            .get(format!("{}/api/health", server.url()))
            .send()
            .await
            .expect("health")
            .json()
            .await
            .expect("json");
        assert_eq!(health["ok"], true);
        let asset = client
            .get(format!("{}/asset.txt", server.url()))
            .send()
            .await
            .expect("asset")
            .text()
            .await
            .expect("text");
        assert_eq!(asset, "asset");
        let spa = client
            .get(format!("{}/deep/link", server.url()))
            .send()
            .await
            .expect("spa")
            .text()
            .await
            .expect("text");
        assert!(spa.contains("hi"));
        server.shutdown().await;
    }

    #[tokio::test]
    async fn enforces_bearer_token() {
        let (_dir, server) = fixture_server(WebAuth::Required("secret".to_owned())).await;
        let client = reqwest::Client::new();
        let status = client
            .post(format!("{}/api/session/list", server.url()))
            .send()
            .await
            .expect("request")
            .status();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let status = client
            .post(format!("{}/api/session/list", server.url()))
            .header("authorization", "Bearer secret")
            .send()
            .await
            .expect("request")
            .status();
        assert_eq!(status, StatusCode::OK);
        server.shutdown().await;
    }
}
