//! The bounded file-display route: `GET|HEAD /api/file`.
//!
//! Ported from the pinned oracle's
//! `@deepseek-ai/dsh-api/session-controller/src/media-references.ts`. This is
//! the byte-response endpoint the built client uses to display an attachment or
//! workspace file: an authenticated GET of an absolute path, bounded by the
//! deployment's image byte limit, whose versioned URL is cacheable forever.
//!
//! ## The wire
//!
//! * `?path=<absolute path>` is required; a missing value is `400 missing
//!   path`, and a value with a NUL or a non-absolute spelling is `400 absolute
//!   path required`.
//! * A path with no stat is `404 not found`; a non-regular file is `403 not a
//!   regular file`; a file above the byte limit is `413 file exceeds byte
//!   limit`; a provider refusal answers its own status and code.
//! * Without the current `?v=<version>` the answer is an uncached `302` whose
//!   `Location` is the versioned relative URL; the versioned answer carries
//!   `Cache-Control: private, max-age=31536000, immutable` and the file's
//!   `Content-Type`.
//! * `HEAD` answers the same headers and length with no body.
//! * Every answer carries `X-Content-Type-Options: nosniff` and
//!   `Content-Security-Policy: sandbox; default-src 'none'`, so an HTML or SVG
//!   file opened on the authenticated API origin cannot run script.
//!
//! ## Composition
//!
//! `ctx.fs` — path resolution, workspace policy, size reporting, and version
//! tokens — belongs to the filesystem seam this workspace has not composed into
//! the web host (W5.4). The route is therefore registered only when a
//! [`MediaFiles`] provider is supplied; without one, `/api/file` is the
//! carrier's plain `404 not found`, exactly as when the oracle's plugin is not
//! mounted.
//!
//! The route claims every method so an authenticated `POST /api/file` answers
//! `405` with `allow: GET, HEAD` here, where the oracle's exact route claims only
//! `GET`/`HEAD` and leaves another method to the shared channel's `404 not
//! found`. Nothing in the client sends another method; the handler answers its
//! own method contract rather than the carrier's routing table.

use axum::http::StatusCode;

/// The route path on the shared API channel.
pub const MEDIA_FILE_PATH: &str = "/api/file";

/// Body of the missing-`path` refusal.
pub const MISSING_PATH: &str = "missing path";
/// Body of the non-absolute-`path` refusal.
pub const ABSOLUTE_PATH_REQUIRED: &str = "absolute path required";
/// Body of the not-found refusal.
pub const NOT_FOUND: &str = "not found";
/// Body of the non-regular-file refusal.
pub const NOT_A_REGULAR_FILE: &str = "not a regular file";
/// Body of the byte-limit refusal.
pub const FILE_TOO_LARGE: &str = "file exceeds byte limit";
/// Body of the carrier's "no such route" refusal.
pub const ROUTE_ABSENT: &str = "not found";

/// Fallback media type when the path's extension names none.
pub const DEFAULT_MEDIA_TYPE: &str = "application/octet-stream";

/// Header value every answer carries.
pub const NOSNIFF: &str = "nosniff";
/// Header value every answer carries.
pub const SANDBOX_POLICY: &str = "sandbox; default-src 'none'";
/// Cache directive of an unversioned answer.
pub const NO_STORE: &str = "private, no-store";
/// Cache directive of a versioned answer.
pub const VERSIONED_CACHE: &str = "private, max-age=31536000, immutable";

/// What one resolved path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaFileKind {
    /// A regular file.
    File,
    /// Anything else (directory, device, socket).
    Other,
}

/// Stat facts the route needs about one resolved path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaFileInfo {
    /// Absolute spelling the provider resolved, with symlinks resolved.
    pub display_path: String,
    /// Opaque freshness token; never parsed.
    pub version: String,
    /// Complete byte size, when the backend reports it.
    pub size: Option<u64>,
    /// What the path is.
    pub kind: MediaFileKind,
}

/// One filesystem refusal, tagged by the oracle's `FsError` code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaFileFailure {
    /// `FS_NOT_FOUND`.
    NotFound,
    /// `FS_NOT_REGULAR_FILE`.
    NotRegularFile,
    /// `FS_PERMISSION_DENIED`.
    PermissionDenied,
    /// `FS_SANDBOX_DENIED`.
    SandboxDenied,
    /// `FS_TOO_LARGE`.
    TooLarge,
    /// `FS_ABORTED`.
    Aborted,
    /// Any other provider failure, with its own code.
    Other(String),
}

impl MediaFileFailure {
    /// The status the route answers for this failure.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::NotRegularFile | Self::PermissionDenied | Self::SandboxDenied => {
                StatusCode::FORBIDDEN
            }
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            // 499 is the client-closed-request status; it is not a named code.
            Self::Aborted => StatusCode::from_u16(499).unwrap_or(StatusCode::BAD_REQUEST),
            Self::Other(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The body/failure code the route answers with (`FsError.code`).
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::NotFound => "FS_NOT_FOUND",
            Self::NotRegularFile => "FS_NOT_REGULAR_FILE",
            Self::PermissionDenied => "FS_PERMISSION_DENIED",
            Self::SandboxDenied => "FS_SANDBOX_DENIED",
            Self::TooLarge => "FS_TOO_LARGE",
            Self::Aborted => "FS_ABORTED",
            Self::Other(code) => code,
        }
    }
}

/// The filesystem provider the route reads through.
pub trait MediaFiles: Send + Sync {
    /// Resolve and stat one absolute path.
    ///
    /// # Errors
    ///
    /// Returns the provider's own [`MediaFileFailure`].
    fn stat(&self, path: &str) -> Result<Option<MediaFileInfo>, MediaFileFailure>;

    /// Read one file's exact bytes, refusing more than `limit`.
    ///
    /// # Errors
    ///
    /// Returns the provider's own [`MediaFileFailure`].
    fn read_bytes(&self, path: &str, limit: u64) -> Result<Vec<u8>, MediaFileFailure>;
}

/// One response the media route writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaResponse {
    /// Status code.
    pub status: StatusCode,
    /// Response headers in oracle order.
    pub headers: Vec<(String, String)>,
    /// Response body bytes; empty for `HEAD` and refusals.
    pub body: Vec<u8>,
}

impl MediaResponse {
    fn cached(status: StatusCode, cache: &str) -> Self {
        Self {
            status,
            headers: vec![
                ("X-Content-Type-Options".to_owned(), NOSNIFF.to_owned()),
                (
                    "Content-Security-Policy".to_owned(),
                    SANDBOX_POLICY.to_owned(),
                ),
                ("Cache-Control".to_owned(), cache.to_owned()),
            ],
            body: Vec::new(),
        }
    }

    fn fail(method: &str, status: StatusCode, text: &str) -> Self {
        let mut response = Self::cached(status, NO_STORE);
        if method != "HEAD" {
            response.body = text.as_bytes().to_vec();
        }
        response
    }

    /// The carrier's refusal when this deployment composes no media provider.
    #[must_use]
    pub fn route_absent() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            headers: vec![(
                "content-type".to_owned(),
                "text/plain; charset=utf-8".to_owned(),
            )],
            body: ROUTE_ABSENT.as_bytes().to_vec(),
        }
    }
}

/// Serve one `/api/file` request after the carrier authenticated it.
#[must_use]
pub fn serve_file(
    files: Option<&std::sync::Arc<dyn MediaFiles>>,
    method: &str,
    query: &str,
    max_bytes: u64,
) -> MediaResponse {
    let Some(files) = files else {
        return MediaResponse::route_absent();
    };
    let path = crate::auth::query_values(query, "path")
        .into_iter()
        .next()
        .filter(|path| !path.is_empty());
    let Some(path) = path else {
        return MediaResponse::fail(method, StatusCode::BAD_REQUEST, MISSING_PATH);
    };
    if path.contains('\0') || !is_absolute(&path) {
        return MediaResponse::fail(method, StatusCode::BAD_REQUEST, ABSOLUTE_PATH_REQUIRED);
    }
    let info = match files.stat(&path) {
        Ok(Some(info)) => info,
        Ok(None) => return MediaResponse::fail(method, StatusCode::NOT_FOUND, NOT_FOUND),
        Err(failure) => return failure_response(method, &failure),
    };
    if info.kind != MediaFileKind::File {
        return MediaResponse::fail(method, StatusCode::FORBIDDEN, NOT_A_REGULAR_FILE);
    }
    if info.size.is_some_and(|size| size > max_bytes) {
        return MediaResponse::fail(method, StatusCode::PAYLOAD_TOO_LARGE, FILE_TOO_LARGE);
    }
    let version = crate::auth::query_values(query, "v").into_iter().next();
    if version.as_deref() != Some(info.version.as_str()) {
        let mut response = MediaResponse::cached(StatusCode::FOUND, NO_STORE);
        response.headers.push((
            "Location".to_owned(),
            format!(
                "?{}",
                search_params(&[("path", &path), ("v", &info.version)])
            ),
        ));
        return response;
    }
    let mut response = MediaResponse::cached(StatusCode::OK, VERSIONED_CACHE);
    response.headers.push((
        "Content-Type".to_owned(),
        media_type(&info.display_path).to_owned(),
    ));
    if method == "HEAD" {
        if let Some(size) = info.size {
            response
                .headers
                .push(("Content-Length".to_owned(), size.to_string()));
        }
        return response;
    }
    let bytes = match files.read_bytes(&path, max_bytes) {
        Ok(bytes) => bytes,
        Err(failure) => return failure_response(method, &failure),
    };
    response
        .headers
        .push(("Content-Length".to_owned(), bytes.len().to_string()));
    response.body = bytes;
    response
}

fn failure_response(method: &str, failure: &MediaFileFailure) -> MediaResponse {
    MediaResponse::fail(method, failure.status(), failure.code())
}

/// Whether a path is absolute in the oracle's platform sense.
fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.first() == Some(&b'/') {
        return true;
    }
    // A Windows drive-rooted spelling: `C:\...` or `C:/...`.
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// `application/x-www-form-urlencoded` serialization, as `URLSearchParams` writes it.
fn search_params(pairs: &[(&str, &str)]) -> String {
    let mut encoded = String::new();
    for (index, (name, value)) in pairs.iter().enumerate() {
        if index > 0 {
            encoded.push('&');
        }
        encoded.push_str(&form_encode(name));
        encoded.push('=');
        encoded.push_str(&form_encode(value));
    }
    encoded
}

fn form_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                encoded.push(byte as char);
            }
            b' ' => encoded.push('+'),
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

/// Media type of one display path.
///
/// The oracle asks the `mime-types` package; the port maps the extensions this
/// client can display and falls back to `application/octet-stream` for anything
/// else, which is the same fallback the oracle applies to an unknown extension.
#[must_use]
pub fn media_type(display_path: &str) -> &'static str {
    let extension = display_path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "text/javascript",
        "json" | "map" => "application/json",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        _ => DEFAULT_MEDIA_TYPE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn info(kind: MediaFileKind, size: u64, version: &str) -> MediaFileInfo {
        MediaFileInfo {
            display_path: "/w/shot.png".to_owned(),
            version: version.to_owned(),
            size: Some(size),
            kind,
        }
    }

    struct Fixture;

    impl MediaFiles for Fixture {
        fn stat(&self, path: &str) -> Result<Option<MediaFileInfo>, MediaFileFailure> {
            match path {
                "/w/missing.png" => Ok(None),
                "/w/dir" => Ok(Some(MediaFileInfo {
                    display_path: path.to_owned(),
                    version: "v1".to_owned(),
                    size: None,
                    kind: MediaFileKind::Other,
                })),
                "/w/locked.png" => Err(MediaFileFailure::PermissionDenied),
                "/w/error.png" => Err(MediaFileFailure::Other("FS_UNKNOWN".to_owned())),
                _ => Ok(Some(info(MediaFileKind::File, 4, "v1"))),
            }
        }

        fn read_bytes(&self, _path: &str, _limit: u64) -> Result<Vec<u8>, MediaFileFailure> {
            Ok(vec![0, 128, 255, 1])
        }
    }

    fn files() -> Arc<dyn MediaFiles> {
        Arc::new(Fixture)
    }

    fn header<'a>(response: &'a MediaResponse, name: &str) -> Option<&'a str> {
        response
            .headers
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn refuses_a_missing_or_non_absolute_path() {
        let files = files();
        let response = serve_file(Some(&files), "GET", "", 1024);
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        assert_eq!(response.body, MISSING_PATH.as_bytes());
        assert_eq!(header(&response, "Cache-Control"), Some(NO_STORE));
        let response = serve_file(Some(&files), "GET", "path=w%2Fshot.png", 1024);
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        assert_eq!(response.body, ABSOLUTE_PATH_REQUIRED.as_bytes());
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Fshot%00.png", 1024);
        assert_eq!(response.body, ABSOLUTE_PATH_REQUIRED.as_bytes());
    }

    #[test]
    fn redirects_to_the_versioned_url_and_serves_bytes_there() {
        let files = files();
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Fshot.png", 1024);
        assert_eq!(response.status, StatusCode::FOUND);
        assert_eq!(header(&response, "Cache-Control"), Some(NO_STORE));
        assert_eq!(
            header(&response, "Location"),
            Some("?path=%2Fw%2Fshot.png&v=v1")
        );
        assert!(response.body.is_empty());
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Fshot.png&v=v1", 1024);
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(header(&response, "Cache-Control"), Some(VERSIONED_CACHE));
        assert_eq!(header(&response, "Content-Type"), Some("image/png"));
        assert_eq!(header(&response, "Content-Length"), Some("4"));
        assert_eq!(header(&response, "X-Content-Type-Options"), Some(NOSNIFF));
        assert_eq!(
            header(&response, "Content-Security-Policy"),
            Some(SANDBOX_POLICY)
        );
        assert_eq!(response.body, vec![0, 128, 255, 1]);
    }

    #[test]
    fn head_reports_the_length_without_a_body() {
        let files = files();
        let response = serve_file(Some(&files), "HEAD", "path=%2Fw%2Fshot.png&v=v1", 1024);
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(header(&response, "Content-Length"), Some("4"));
        assert!(response.body.is_empty());
        let response = serve_file(Some(&files), "HEAD", "path=%2Fw%2Fdir", 1024);
        assert_eq!(response.status, StatusCode::FORBIDDEN);
        assert!(response.body.is_empty());
    }

    #[test]
    fn maps_provider_failures_and_bounds_to_statuses_and_codes() {
        let files = files();
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Fmissing.png", 1024);
        assert_eq!(response.status, StatusCode::NOT_FOUND);
        assert_eq!(response.body, NOT_FOUND.as_bytes());
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Fdir", 1024);
        assert_eq!(response.status, StatusCode::FORBIDDEN);
        assert_eq!(response.body, NOT_A_REGULAR_FILE.as_bytes());
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Fshot.png&v=v1", 3);
        assert_eq!(response.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(response.body, FILE_TOO_LARGE.as_bytes());
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Flocked.png", 1024);
        assert_eq!(response.status, StatusCode::FORBIDDEN);
        assert_eq!(response.body, b"FS_PERMISSION_DENIED");
        let response = serve_file(Some(&files), "GET", "path=%2Fw%2Ferror.png", 1024);
        assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.body, b"FS_UNKNOWN");
    }

    #[test]
    fn without_a_provider_the_route_is_absent() {
        let response = serve_file(None, "GET", "path=%2Fw%2Fshot.png", 1024);
        assert_eq!(response.status, StatusCode::NOT_FOUND);
        assert_eq!(response.body, ROUTE_ABSENT.as_bytes());
    }

    #[test]
    fn encodes_the_redirect_query_like_url_search_params() {
        assert_eq!(
            search_params(&[("path", "/a b/c&d.png"), ("v", "1/2")]),
            "path=%2Fa+b%2Fc%26d.png&v=1%2F2"
        );
        assert_eq!(media_type("/w/shot.PNG"), "image/png");
        assert_eq!(media_type("/w/archive.tar.unknown"), DEFAULT_MEDIA_TYPE);
        assert_eq!(media_type("/w/no-extension"), DEFAULT_MEDIA_TYPE);
        assert!(is_absolute("/w/a"));
        assert!(is_absolute("C:\\w\\a"));
        assert!(!is_absolute("w/a"));
    }
}
