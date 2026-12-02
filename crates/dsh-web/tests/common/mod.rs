//! Local HTTP fixtures for the `dsh-web` integration tests.
//!
//! Each fixture owns a real loopback listener so the tests exercise the same
//! transport the provider uses in production instead of a mock client.

#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request, Response, StatusCode};
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

/// A running loopback HTTP server.
pub struct TestServer {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl TestServer {
    /// Serve `app` on an ephemeral loopback port.
    pub async fn start(app: Router) -> Self {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind fixture listener");
        let addr = listener.local_addr().expect("fixture address");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { addr, task }
    }

    /// The `http://127.0.0.1:<port>` base URL.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The bound port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Build a response with an optional `Content-Type` and a fixed body.
pub fn response(
    status: u16,
    content_type: Option<&str>,
    body: impl Into<Vec<u8>>,
) -> Response<Body> {
    let mut builder = Response::builder().status(StatusCode::from_u16(status).expect("status"));
    if let Some(content_type) = content_type {
        builder = builder.header(
            "content-type",
            HeaderValue::from_str(content_type).expect("type"),
        );
    }
    builder
        .body(Body::from(body.into()))
        .expect("fixture response")
}

/// Build a chunked response with no declared length.
pub fn streamed(status: u16, content_type: Option<&str>, body: &'static [u8]) -> Response<Body> {
    let stream = futures::stream::iter(vec![Ok::<_, std::io::Error>(
        axum::body::Bytes::from_static(body),
    )]);
    let mut builder = Response::builder().status(StatusCode::from_u16(status).expect("status"));
    if let Some(content_type) = content_type {
        builder = builder.header(
            "content-type",
            HeaderValue::from_str(content_type).expect("type"),
        );
    }
    builder
        .body(Body::from_stream(stream))
        .expect("streamed fixture response")
}

/// Build a redirect response with the given `Location`.
pub fn redirect(location: &str) -> Response<Body> {
    Response::builder()
        .status(StatusCode::FOUND)
        .header(
            "location",
            HeaderValue::from_str(location).expect("location"),
        )
        .body(Body::empty())
        .expect("redirect response")
}

/// One recorded request.
#[derive(Clone, Debug, Default)]
pub struct RecordedRequest {
    /// Method.
    pub method: String,
    /// Request path.
    pub path: String,
    /// Header pairs, lower-cased names.
    pub headers: Vec<(String, String)>,
    /// Raw body bytes.
    pub body: Vec<u8>,
}

impl RecordedRequest {
    /// A lower-cased header value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The body parsed as JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("recorded body is JSON")
    }
}

/// Shared request log a fixture handler appends to.
pub type RequestLog = Arc<Mutex<Vec<RecordedRequest>>>;

/// Record a request and return its log entry.
pub async fn record(request: Request<Body>) -> RecordedRequest {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, 10_000_000)
        .await
        .unwrap_or_default();
    RecordedRequest {
        method: parts.method.to_string(),
        path: parts.uri.path().to_owned(),
        headers: parts
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_ascii_lowercase(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect(),
        body: bytes.to_vec(),
    }
}
