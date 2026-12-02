//! Oracle-pinned contract tests for the binary carriers: the raw-byte upload
//! route, the `multipart/form-data` framing of byte-valued Remote results, and
//! the bounded file-display route.
//!
//! Every test starts the real axum server on an ephemeral loopback port and
//! speaks to it as the vendored client does: the `client-request` envelope over
//! `POST /api/<namespace>/<method>`, a raw `application/octet-stream` body for an
//! upload, and a browser `GET|HEAD /api/file`.

use dsh_web::{
    ATTACHMENT_INVALID_CODE, BinaryAttachment, FILE_UPLOAD_PATH, FileUploads,
    IMAGE_TOO_LARGE_MESSAGE, MEDIA_FILE_PATH, MediaFileFailure, MediaFileInfo, MediaFileKind,
    MediaFiles, MultipartBody, SessionFailure, UNAUTHORIZED_BODY, UPLOAD_JSON_CONTENT_TYPE,
    UploadKind, UploadRequest, WebAuth, WebServerConfig, WebServerHandle, WorkspaceByteRequest,
    WorkspaceByteValue, WorkspaceBytes, start_server,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDir,
    server: WebServerHandle,
}

fn index(dir: &TempDir) {
    std::fs::write(
        dir.path().join("index.html"),
        "<html><head></head><body>app</body></html>",
    )
    .expect("index");
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

fn sessions() -> Arc<dyn dsh_web::SessionSource> {
    Arc::new(dsh_web::MemorySessions::new())
}

async fn anonymous_fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    index(&dir);
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous).with_sessions(sessions()),
    )
    .await
    .expect("server");
    Fixture { _dir: dir, server }
}

async fn launch_fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    index(&dir);
    let server = start_server(WebServerConfig::loopback(
        dir.path(),
        WebAuth::LaunchToken("launch".to_owned()),
    ))
    .await
    .expect("server");
    Fixture { _dir: dir, server }
}

/// One recorded upload the route admitted.
#[derive(Default)]
struct RecordingUploads {
    requests: Mutex<Vec<UploadRequest>>,
}

impl RecordingUploads {
    fn last(&self) -> UploadRequest {
        self.requests
            .lock()
            .expect("lock")
            .last()
            .cloned()
            .expect("one upload")
    }
}

impl FileUploads for RecordingUploads {
    fn upload(&self, request: UploadRequest) -> Result<Value, SessionFailure> {
        let value = match &request.kind {
            UploadKind::File => json!({
                "receiptId": "receipt-1",
                "file": {
                    "attachmentId": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "name": "large & final.bin",
                    "bytes": request.data.len(),
                },
            }),
            UploadKind::Image { media_type } => json!({
                "receiptId": "receipt-2",
                "image": {
                    "attachmentId": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "mediaType": media_type,
                    "bytes": request.data.len(),
                    "width": 1,
                    "height": 1,
                },
            }),
        };
        self.requests.lock().expect("lock").push(request);
        Ok(value)
    }
}

/// One workspace byte source returning a fixed window.
struct FixedBytes {
    value: Value,
    bytes: Vec<u8>,
    seen: Mutex<Vec<WorkspaceByteRequest>>,
}

impl WorkspaceBytes for FixedBytes {
    fn read_bytes(
        &self,
        request: &WorkspaceByteRequest,
    ) -> Result<WorkspaceByteValue, SessionFailure> {
        self.seen.lock().expect("lock").push(request.clone());
        Ok(WorkspaceByteValue {
            value: self.value.clone(),
            bytes: self.bytes.clone(),
        })
    }
}

/// A `/api/file` provider over a real temp directory.
struct DirectoryFiles;

impl MediaFiles for DirectoryFiles {
    fn stat(&self, path: &str) -> Result<Option<MediaFileInfo>, MediaFileFailure> {
        let Ok(info) = std::fs::metadata(path) else {
            return Ok(None);
        };
        Ok(Some(MediaFileInfo {
            display_path: path.to_owned(),
            version: format!("v{}", info.len()),
            size: Some(info.len()),
            kind: if info.is_file() {
                MediaFileKind::File
            } else {
                MediaFileKind::Other
            },
        }))
    }

    fn read_bytes(&self, path: &str, limit: u64) -> Result<Vec<u8>, MediaFileFailure> {
        let bytes = std::fs::read(path).map_err(|_| MediaFileFailure::NotFound)?;
        if bytes.len() as u64 > limit {
            return Err(MediaFileFailure::TooLarge);
        }
        Ok(bytes)
    }
}

// ---------------------------------------------------------------------------
// Wire helpers
// ---------------------------------------------------------------------------

/// One parsed multipart body.
struct Multipart {
    parts: Vec<(String, Vec<u8>)>,
}

impl Multipart {
    fn part(&self, name: &str) -> &[u8] {
        &self
            .parts
            .iter()
            .find(|(candidate, _)| candidate == name)
            .unwrap_or_else(|| panic!("no part {name}"))
            .1
    }

    fn metadata(&self) -> Value {
        serde_json::from_slice(self.part("metadata")).expect("metadata JSON")
    }

    fn names(&self) -> Vec<&str> {
        self.parts.iter().map(|(name, _)| name.as_str()).collect()
    }
}

fn boundary_of(content_type: &str) -> String {
    content_type
        .split_once("boundary=")
        .unwrap_or_else(|| panic!("no boundary in {content_type}"))
        .1
        .trim()
        .to_owned()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_multipart(content_type: &str, body: &[u8]) -> Multipart {
    let marker = format!("--{}", boundary_of(content_type)).into_bytes();
    let mut parts = Vec::new();
    let mut index = 0;
    while let Some(found) = find(&body[index..], &marker) {
        let start = index + found + marker.len();
        if body[start..].starts_with(b"--") {
            break;
        }
        let Some(offset) = find(&body[start..], &marker) else {
            break;
        };
        let end = start + offset;
        let mut chunk = &body[start..end];
        if let Some(stripped) = chunk.strip_prefix(b"\r\n") {
            chunk = stripped;
        }
        if let Some(stripped) = chunk.strip_suffix(b"\r\n") {
            chunk = stripped;
        }
        if !chunk.is_empty() {
            let split = find(chunk, b"\r\n\r\n").expect("part header");
            let head = String::from_utf8_lossy(&chunk[..split]).into_owned();
            let name = head
                .split_once("name=\"")
                .and_then(|(_, rest)| rest.split_once('"'))
                .map(|(name, _)| name.to_owned())
                .expect("part name");
            parts.push((name, chunk[split + 4..].to_vec()));
        }
        index = end;
    }
    Multipart { parts }
}

async fn call_raw(
    server: &WebServerHandle,
    endpoint: &str,
    args: Value,
) -> (reqwest::StatusCode, String, Vec<u8>) {
    let body = json!({
        "type": "client-request",
        "rpcId": "rpc-binary",
        "method": endpoint,
        "payload": { "args": args },
    });
    let response = client()
        .post(format!("{}/api/{endpoint}", server.url()))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .expect("send");
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = response.bytes().await.expect("body").to_vec();
    (status, content_type, bytes)
}

async fn json_call(server: &WebServerHandle, endpoint: &str, args: Value) -> Value {
    let (_, content_type, bytes) = call_raw(server, endpoint, args).await;
    assert!(
        content_type.starts_with("application/json"),
        "{content_type}"
    );
    serde_json::from_slice(&bytes).expect("json")
}

/// Exchange the launch token for the browser cookie.
async fn launch_cookie(server: &WebServerHandle) -> String {
    let response = client()
        .get(format!("{}/?token=launch", server.url()))
        .send()
        .await
        .expect("token exchange");
    assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
    response
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("set-cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

/// Percent-encode every byte that is not unreserved, as a URL path query does.
fn encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char);
            }
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

// ---------------------------------------------------------------------------
// Raw-byte upload route
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_route_stores_the_body_and_returns_the_staged_receipt() {
    let dir = tempfile::tempdir().expect("tempdir");
    index(&dir);
    let uploads = Arc::new(RecordingUploads::default());
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_sessions(sessions())
            .with_uploads(uploads.clone()),
    )
    .await
    .expect("server");
    let response = client()
        .post(format!(
            "{}{FILE_UPLOAD_PATH}?sessionId=s1&name=large%20%26%20final.bin",
            server.url()
        ))
        .header("content-type", "application/octet-stream; charset=binary")
        .body(vec![1_u8, 2, 3, 4])
        .send()
        .await
        .expect("upload");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some(UPLOAD_JSON_CONTENT_TYPE)
    );
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let body: Value = response.json().await.expect("json");
    assert_eq!(
        body,
        json!({
            "ok": true,
            "value": {
                "receiptId": "receipt-1",
                "file": {
                    "attachmentId": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "name": "large & final.bin",
                    "bytes": 4,
                },
            },
        })
    );
    let upload = uploads.last();
    assert_eq!(upload.session_id, "s1");
    assert_eq!(upload.name.as_deref(), Some("large & final.bin"));
    assert_eq!(upload.kind, UploadKind::File);
    assert_eq!(upload.data, vec![1, 2, 3, 4]);
    server.shutdown().await;
}

#[tokio::test]
async fn upload_route_stages_an_image_when_the_request_names_its_media_type() {
    let dir = tempfile::tempdir().expect("tempdir");
    index(&dir);
    let uploads = Arc::new(RecordingUploads::default());
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_sessions(sessions())
            .with_uploads(uploads.clone()),
    )
    .await
    .expect("server");
    let response = client()
        .post(format!(
            "{}{FILE_UPLOAD_PATH}?sessionId=s1&name=shot.png&mediaType=image%2Fpng",
            server.url()
        ))
        .header("content-type", "application/octet-stream")
        .body(vec![7_u8, 8])
        .send()
        .await
        .expect("upload");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.expect("json");
    assert_eq!(body["ok"], true);
    assert_eq!(body["value"]["receiptId"], "receipt-2");
    assert_eq!(body["value"]["image"]["mediaType"], "image/png");
    assert_eq!(
        uploads.last().kind,
        UploadKind::Image {
            media_type: "image/png".to_owned()
        }
    );
    server.shutdown().await;
}

#[tokio::test]
async fn upload_route_refuses_an_image_type_the_deployment_does_not_accept() {
    let dir = tempfile::tempdir().expect("tempdir");
    index(&dir);
    let uploads = Arc::new(RecordingUploads::default());
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_sessions(sessions())
            .with_uploads(uploads.clone()),
    )
    .await
    .expect("server");
    let response = client()
        .post(format!(
            "{}{FILE_UPLOAD_PATH}?sessionId=s1&mediaType=image%2Favif",
            server.url()
        ))
        .header("content-type", "application/octet-stream")
        .body(vec![1_u8, 2])
        .send()
        .await
        .expect("upload");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.expect("json");
    assert_eq!(
        body,
        json!({
            "ok": false,
            "error": {
                "code": "session/attachment-invalid",
                "message": "Image type image/avif is not accepted by this deployment.",
                "details": { "reason": "UNSUPPORTED_IMAGE_TYPE" },
            },
        })
    );
    assert!(uploads.requests.lock().expect("lock").is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn upload_route_refuses_the_wrong_method_media_type_and_missing_session() {
    let fixture = anonymous_fixture().await;
    let url = format!("{}{FILE_UPLOAD_PATH}", fixture.server.url());
    let response = client().get(&url).send().await.expect("get");
    assert_eq!(response.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        response
            .headers()
            .get("allow")
            .and_then(|value| value.to_str().ok()),
        Some("POST")
    );

    let response = client()
        .post(format!("{url}?sessionId=s1"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("wrong type");
    assert_eq!(
        response.status(),
        reqwest::StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        response.text().await.expect("body"),
        "content type must be application/octet-stream"
    );

    let response = client()
        .post(url.as_str())
        .header("content-type", "application/octet-stream")
        .body(Vec::new())
        .send()
        .await
        .expect("missing session");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        response.text().await.expect("body"),
        "sessionId is required"
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn upload_route_without_a_composed_service_answers_the_carrier_404() {
    let fixture = anonymous_fixture().await;
    let response = client()
        .post(format!(
            "{}{FILE_UPLOAD_PATH}?sessionId=s1",
            fixture.server.url()
        ))
        .header("content-type", "application/octet-stream")
        .body(vec![1_u8])
        .send()
        .await
        .expect("upload");
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(response.text().await.expect("body"), "not found");
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn upload_route_requires_the_launch_credential() {
    let fixture = launch_fixture().await;
    let url = format!("{}{FILE_UPLOAD_PATH}?sessionId=s1", fixture.server.url());
    let response = client()
        .post(&url)
        .header("content-type", "application/octet-stream")
        .body(vec![1_u8])
        .send()
        .await
        .expect("upload");
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(response.text().await.expect("body"), UNAUTHORIZED_BODY);

    let cookie = launch_cookie(&fixture.server).await;
    let response = client()
        .post(&url)
        .header("cookie", cookie)
        .header("content-type", "application/octet-stream")
        .body(vec![1_u8])
        .send()
        .await
        .expect("upload");
    // Authenticated, but this host mounts no upload service.
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(response.text().await.expect("body"), "not found");
    fixture.server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Multipart byte responses
// ---------------------------------------------------------------------------

#[tokio::test]
async fn workspace_file_bytes_are_framed_as_multipart() {
    let dir = tempfile::tempdir().expect("tempdir");
    index(&dir);
    let source = Arc::new(FixedBytes {
        value: json!({
            "absolutePath": "/w/large.bin",
            "version": "v1",
            "bytes": 10,
            "offset": 7,
            "data": null,
            "eof": true,
        }),
        bytes: vec![7, 8, 9],
        seen: Mutex::new(Vec::new()),
    });
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_sessions(sessions())
            .with_workspace_bytes(source.clone()),
    )
    .await
    .expect("server");
    let (status, content_type, bytes) = call_raw(
        &server,
        "workspaceFiles/readBytes",
        json!({
            "workspaceFileScopeId": "s-1",
            "path": "large.bin",
            "options": { "range": { "offset": 7, "length": 8 } },
        }),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        content_type.starts_with("multipart/form-data;"),
        "{content_type}"
    );
    let multipart = parse_multipart(&content_type, &bytes);
    assert_eq!(multipart.names(), ["bytes-0", "metadata"]);
    assert_eq!(multipart.part("bytes-0"), &[7_u8, 8, 9][..]);
    assert_eq!(
        multipart.metadata(),
        json!({
            "type": "server-response",
            "rpcId": "rpc-binary",
            "result": {
                "ok": true,
                "value": {
                    "absolutePath": "/w/large.bin",
                    "version": "v1",
                    "bytes": 10,
                    "offset": 7,
                    "data": null,
                    "eof": true,
                },
            },
            "attachments": [{ "path": ["data"], "codec": "bytes", "part": "bytes-0" }],
        })
    );
    let seen = std::mem::take(&mut *source.seen.lock().expect("lock"));
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].scope_id, "s-1");
    assert_eq!(seen[0].path, "large.bin");
    assert_eq!(seen[0].options["range"]["offset"], 7);
    server.shutdown().await;
}

#[tokio::test]
async fn a_json_only_result_never_becomes_multipart() {
    let fixture = anonymous_fixture().await;
    let (status, content_type, bytes) = call_raw(&fixture.server, "session/list", json!({})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        content_type.starts_with("application/json"),
        "{content_type}"
    );
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(body["result"]["ok"], true);
    assert_eq!(body["result"]["value"]["items"], json!([]));
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn the_byte_carrier_reports_the_unexported_endpoint_without_a_source() {
    let fixture = anonymous_fixture().await;
    let body = json_call(
        &fixture.server,
        "workspaceFiles/readBytes",
        json!({ "workspaceFileScopeId": "s-1", "path": "f", "options": {} }),
    )
    .await;
    assert_eq!(body["result"]["ok"], false);
    assert_eq!(
        body["result"]["error"]["code"],
        "gateway/invocation-unavailable"
    );
    assert_eq!(
        body["result"]["error"]["message"],
        "typert gateway: workspaceFiles/readBytes: no active Remote method exports this endpoint"
    );
    assert_eq!(
        body["result"]["error"]["details"],
        json!({ "endpoint": "workspaceFiles/readBytes" })
    );
    fixture.server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Bounded file-display route
// ---------------------------------------------------------------------------

async fn media_fixture() -> (TempDir, TempDir, WebServerHandle) {
    let dist = tempfile::tempdir().expect("dist");
    index(&dist);
    let files = tempfile::tempdir().expect("files");
    std::fs::write(files.path().join("shot.png"), [0_u8, 128, 255, 1]).expect("file");
    std::fs::create_dir(files.path().join("dir")).expect("dir");
    let server = start_server(
        WebServerConfig::loopback(dist.path(), WebAuth::Anonymous)
            .with_sessions(sessions())
            .with_media_files(Arc::new(DirectoryFiles))
            .with_media_max_bytes(4),
    )
    .await
    .expect("server");
    (dist, files, server)
}

#[tokio::test]
async fn media_file_redirects_to_the_versioned_url_and_serves_bytes_there() {
    let (_dist, files, server) = media_fixture().await;
    let path = files.path().join("shot.png").to_string_lossy().into_owned();
    let encoded = encode(&path);
    let response = client()
        .get(format!("{}{MEDIA_FILE_PATH}?path={encoded}", server.url()))
        .send()
        .await
        .expect("redirect");
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("private, no-store")
    );
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("location")
        .to_owned();
    assert!(location.ends_with("&v=v4"), "{location}");

    let response = client()
        .get(format!(
            "{}{MEDIA_FILE_PATH}?path={encoded}&v=v4",
            server.url()
        ))
        .send()
        .await
        .expect("bytes");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("private, max-age=31536000, immutable")
    );
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok()),
        Some("4")
    );
    assert_eq!(
        response
            .headers()
            .get("x-content-type-options")
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        response
            .headers()
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok()),
        Some("sandbox; default-src 'none'")
    );
    assert_eq!(
        response.bytes().await.expect("body").as_ref(),
        &[0_u8, 128, 255, 1][..]
    );

    let response = client()
        .head(format!(
            "{}{MEDIA_FILE_PATH}?path={encoded}&v=v4",
            server.url()
        ))
        .send()
        .await
        .expect("head");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok()),
        Some("4")
    );
    assert!(response.bytes().await.expect("body").is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn media_file_maps_its_refusals_to_statuses_and_bodies() {
    let (_dist, files, server) = media_fixture().await;
    let response = client()
        .get(format!("{}{MEDIA_FILE_PATH}", server.url()))
        .send()
        .await
        .expect("missing path");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(response.text().await.expect("body"), "missing path");

    let response = client()
        .get(format!(
            "{}{MEDIA_FILE_PATH}?path=relative.png",
            server.url()
        ))
        .send()
        .await
        .expect("relative");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        response.text().await.expect("body"),
        "absolute path required"
    );

    let missing = encode(&files.path().join("gone.png").to_string_lossy());
    let response = client()
        .get(format!(
            "{}{MEDIA_FILE_PATH}?path={missing}&v=v1",
            server.url()
        ))
        .send()
        .await
        .expect("missing");
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(response.text().await.expect("body"), "not found");

    let directory = encode(&files.path().join("dir").to_string_lossy());
    let response = client()
        .get(format!(
            "{}{MEDIA_FILE_PATH}?path={directory}&v=v1",
            server.url()
        ))
        .send()
        .await
        .expect("directory");
    assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
    assert_eq!(response.text().await.expect("body"), "not a regular file");

    let big = files.path().join("big.bin");
    std::fs::write(&big, [1_u8, 2, 3, 4, 5]).expect("big");
    let big = encode(&big.to_string_lossy());
    let response = client()
        .get(format!("{}{MEDIA_FILE_PATH}?path={big}&v=v5", server.url()))
        .send()
        .await
        .expect("too large");
    assert_eq!(response.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        response.text().await.expect("body"),
        "file exceeds byte limit"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn media_file_without_a_provider_is_the_carrier_404() {
    let fixture = anonymous_fixture().await;
    let response = client()
        .get(format!(
            "{}{MEDIA_FILE_PATH}?path=%2Fw%2Fshot.png",
            fixture.server.url()
        ))
        .send()
        .await
        .expect("absent");
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(response.text().await.expect("body"), "not found");
    let response = client()
        .post(format!("{}{MEDIA_FILE_PATH}", fixture.server.url()))
        .send()
        .await
        .expect("method");
    assert_eq!(response.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        response
            .headers()
            .get("allow")
            .and_then(|value| value.to_str().ok()),
        Some("GET, HEAD")
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn media_file_requires_the_launch_credential() {
    let fixture = launch_fixture().await;
    let response = client()
        .get(format!(
            "{}{MEDIA_FILE_PATH}?path=%2Fw%2Fshot.png",
            fixture.server.url()
        ))
        .send()
        .await
        .expect("unauthorized");
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(response.text().await.expect("body"), UNAUTHORIZED_BODY);
    fixture.server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Framing primitives, pinned directly
// ---------------------------------------------------------------------------

#[test]
fn multipart_framing_keeps_the_oracle_field_names_and_order() {
    let attachments = vec![
        BinaryAttachment::new(vec![dsh_web::PathSegment::key("data")], vec![0, 128, 255]),
        BinaryAttachment::new(vec![dsh_web::PathSegment::key("empty")], Vec::new()),
    ];
    let metadata = dsh_web::binary_metadata(
        "rpc-1",
        &json!({ "data": null, "empty": null }),
        &attachments,
    );
    let MultipartBody { content_type, body } =
        dsh_web::frame_multipart(&metadata, &attachments, "dsh-fixed");
    assert_eq!(content_type, "multipart/form-data; boundary=dsh-fixed");
    let multipart = parse_multipart(&content_type, &body);
    assert_eq!(multipart.names(), ["bytes-0", "bytes-1", "metadata"]);
    assert_eq!(multipart.part("bytes-0"), &[0_u8, 128, 255][..]);
    assert!(multipart.part("bytes-1").is_empty());
    assert_eq!(
        multipart.metadata(),
        json!({
            "type": "server-response",
            "rpcId": "rpc-1",
            "result": { "ok": true, "value": { "data": null, "empty": null } },
            "attachments": [
                { "path": ["data"], "codec": "bytes", "part": "bytes-0" },
                { "path": ["empty"], "codec": "bytes", "part": "bytes-1" },
            ],
        })
    );
    assert_eq!(ATTACHMENT_INVALID_CODE, "session/attachment-invalid");
    assert_eq!(
        IMAGE_TOO_LARGE_MESSAGE,
        "Image exceeds the configured byte limit."
    );
}
