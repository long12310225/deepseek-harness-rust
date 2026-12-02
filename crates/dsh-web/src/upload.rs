//! The raw-byte upload route: `POST /api/session/uploadFileBinary`.
//!
//! Ported from the pinned oracle's `@deepseek-ai/dsh-client-file-upload`:
//! `src/protocol.ts` owns the path, `src/http-route.ts` owns the HTTP
//! contract, and `src/index.ts` owns the admission preconditions the route
//! enforces before it stores anything (`uploadImageStream`, `readAtMost`,
//! `resolveAgent`, `store`).
//!
//! ## The wire
//!
//! The body is the file itself under `content-type: application/octet-stream`
//! — there is no `multipart/form-data` request in this protocol, and the
//! response is always JSON (HTTP 200 after request validation) because the
//! upload route is an exact Fetch route, not a Remote endpoint:
//!
//! ```text
//! POST /api/session/uploadFileBinary?sessionId=<id>&name=<display>&mediaType=<type>
//! content-type: application/octet-stream
//! <raw bytes>
//! ```
//!
//! * `sessionId` is required; `name` and `mediaType` are optional. A request
//!   naming `mediaType` stages the body as a prompt image instead of a verbatim
//!   file, and that declared type must be one the deployment accepts.
//! * A missing or empty `sessionId` answers 400 `sessionId is required`, a
//!   non-`octet-stream` media type answers 415
//!   `content type must be application/octet-stream`, and another method
//!   answers 405 with `allow: POST` — all three before anything is stored.
//! * Success is `{"ok":true,"value":{"receiptId":..,"file"} }` (or `"image"`),
//!   and a refusal is `{"ok":false,"error":{"code","message","details"}}`,
//!   both with `content-type: application/json; charset=utf-8` and
//!   `cache-control: no-store`.
//!
//! ## Deferred depth
//!
//! The oracle streams the request body (`requestBody: 'streaming'`) so a file
//! upload is never aggregated in memory, and it enforces the image bounds while
//! reading (`readAtMost`). This port buffers the body because the attachment
//! store that consumes the chunk stream is not composed yet; the *image* bound
//! is still enforced at the same length the oracle would refuse at, so the
//! observable refusal is identical. Streaming intake belongs to the attachment
//! store unit.
//!
//! The oracle's `uploadImageStream` resolves the Session before it validates the
//! declared image type, so a request naming both an unattached Session and an
//! unsupported type answers `session/not-found`. The port validates the type and
//! the byte bound at the route, because the service that owns
//! `uploadImageStream` is not composed; such a request therefore answers the
//! attachment refusal instead. The receiver moves with the store.
//!
//! The route claims every method so a `GET` reaches [`handle_upload`] and gets
//! its documented `405` with `allow: POST`; the oracle's exact route claims only
//! `POST` and lets another method fall to the shared channel's `404 not found`.
//! Nothing in the client sends another method.

use crate::rpc::RpcFailure;
use crate::sessions::SessionFailure;
use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Value, json};

/// Exact route the file-upload service registers on the shared API channel.
pub const FILE_UPLOAD_PATH: &str = "/api/session/uploadFileBinary";

/// Browser-relative spelling of [`FILE_UPLOAD_PATH`].
pub const FILE_UPLOAD_ROUTE: &str = "api/session/uploadFileBinary";

/// The only request media type this route accepts.
pub const UPLOAD_REQUEST_CONTENT_TYPE: &str = "application/octet-stream";

/// Body of the 415 refusal.
pub const CONTENT_TYPE_REFUSAL: &str = "content type must be application/octet-stream";

/// Body of the 400 refusal.
pub const SESSION_ID_REFUSAL: &str = "sessionId is required";

/// Body of the carrier's "no such route" refusal, answered when this
/// deployment composes no upload service (the oracle's plugin is not mounted).
pub const NOT_FOUND_BODY: &str = "not found";

/// Response media type of every JSON answer.
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";

/// Response cache directive of every JSON answer.
pub const UPLOAD_CACHE_CONTROL: &str = "no-store";

/// Default maximum encoded bytes for one submitted image; oversized sources are refused, not shrunk.
pub const DEFAULT_MAX_IMAGE_BYTES: u64 = 50 * 1024 * 1024;
/// Default maximum images in one prompt.
pub const DEFAULT_MAX_IMAGES_PER_MESSAGE: usize = 20;
/// Default maximum aggregate image bytes in one prompt.
pub const DEFAULT_MAX_MESSAGE_IMAGE_BYTES: u64 = 200 * 1024 * 1024;
/// Default maximum intrinsic pixels for one submitted image.
pub const DEFAULT_MAX_IMAGE_PIXELS: u64 = 64_000_000;
/// Default per-side pixel cap for one submitted image.
pub const DEFAULT_MAX_IMAGE_DIMENSION: u32 = 65_535;

/// Raster formats the version-one attachment path accepts.
pub const IMAGE_MEDIA_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// Failure code every attachment refusal reaches the route under.
pub const ATTACHMENT_INVALID_CODE: &str = "session/attachment-invalid";
/// Reason of an oversized image upload (`IMAGE_TOO_LARGE`).
pub const IMAGE_TOO_LARGE_REASON: &str = "IMAGE_TOO_LARGE";
/// Reason of an image whose declared type the deployment refuses.
pub const UNSUPPORTED_IMAGE_TYPE_REASON: &str = "UNSUPPORTED_IMAGE_TYPE";
/// Reason of a file prompt addressed to a subagent Session.
pub const SUBAGENT_FILE_UNSUPPORTED_REASON: &str = "SUBAGENT_FILE_UNSUPPORTED";

/// Message of an image upload that passes the deployment's byte bound.
pub const IMAGE_TOO_LARGE_MESSAGE: &str = "Image exceeds the configured byte limit.";

/// Message of a file prompt addressed to a subagent Session.
pub const SUBAGENT_FILE_UNSUPPORTED_MESSAGE: &str =
    "subagent conversations do not accept file uploads";

/// Deployment-resolved image admission limits.
///
/// The oracle reads these from the attachment store
/// (`ctx.attachments.imageLimits`); the port carries them explicitly because no
/// attachment store is composed yet. Only the fields the upload route reads are
/// modelled here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLimits {
    /// Maximum encoded bytes for one submitted image.
    pub max_image_bytes: u64,
    /// Maximum image count accepted in one submitted message.
    pub max_images_per_message: usize,
    /// Maximum aggregate encoded image bytes accepted in one submitted message.
    pub max_message_image_bytes: u64,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self {
            max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
            max_images_per_message: DEFAULT_MAX_IMAGES_PER_MESSAGE,
            max_message_image_bytes: DEFAULT_MAX_MESSAGE_IMAGE_BYTES,
        }
    }
}

impl ImageLimits {
    /// Accepted declared media types, in the deployment's order.
    #[must_use]
    pub fn media_types(&self) -> &'static [&'static str] {
        &IMAGE_MEDIA_TYPES
    }

    /// The bound one image upload is read against: one image must also fit a
    /// whole message, so the smaller bound wins.
    #[must_use]
    pub fn upload_byte_bound(&self) -> u64 {
        self.max_image_bytes.min(self.max_message_image_bytes)
    }

    /// Refuse one declared media type the deployment does not accept.
    ///
    /// # Errors
    ///
    /// Returns the oracle's `session/attachment-invalid` refusal.
    pub fn admit_media_type(&self, media_type: &str) -> Result<String, SessionFailure> {
        self.media_types()
            .iter()
            .find(|accepted| **accepted == media_type)
            .map(|accepted| (*accepted).to_owned())
            .ok_or_else(|| {
                SessionFailure::new(
                    ATTACHMENT_INVALID_CODE,
                    format!("Image type {media_type} is not accepted by this deployment."),
                    json!({ "reason": UNSUPPORTED_IMAGE_TYPE_REASON }),
                )
            })
    }
}

/// Which attachment one upload request stages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadKind {
    /// A verbatim file; the body is stored byte-for-byte.
    File,
    /// A prompt image; the declared media type is validated before storage.
    Image {
        /// Declared media type from the `mediaType` query parameter.
        media_type: String,
    },
}

/// One admitted upload ready for the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadRequest {
    /// Session that owns the staged receipt.
    pub session_id: String,
    /// Optional display name; the store sanitizes it into the stored leaf name.
    pub name: Option<String>,
    /// File or prompt image.
    pub kind: UploadKind,
    /// Exact body bytes.
    pub data: Vec<u8>,
}

/// Host-side upload sink: the oracle's `FileUploads` service.
///
/// The implementation owns agent resolution, staging, the receipt identity, and
/// the durable reference; the route owns the HTTP contract and the image
/// admission bounds. Returned values are the receipt shapes the browser reads:
/// `{"receiptId":..,"file":{"attachmentId","name","bytes"}}` for a file and
/// `{"receiptId":..,"image":{"attachmentId","mediaType","bytes","width","height",..}}`
/// for an image.
pub trait FileUploads: Send + Sync {
    /// Store one admitted upload and return its receipt.
    ///
    /// # Errors
    ///
    /// Returns the failure the oracle's `FileUploads` would raise, such as
    /// `session/not-found` for an unattached Session.
    fn upload(&self, request: UploadRequest) -> Result<Value, SessionFailure>;
}

/// One response the upload route writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadResponse {
    /// Status code.
    pub status: StatusCode,
    /// Response headers.
    pub headers: Vec<(String, String)>,
    /// Response body bytes.
    pub body: Vec<u8>,
}

impl UploadResponse {
    fn text(status: StatusCode, extra: &[(&str, &str)], body: &str) -> Self {
        let mut headers = Vec::new();
        for (name, value) in extra {
            headers.push(((*name).to_owned(), (*value).to_owned()));
        }
        Self {
            status,
            headers,
            body: body.as_bytes().to_vec(),
        }
    }

    /// The carrier's refusal when this deployment composes no upload service.
    #[must_use]
    pub fn not_found() -> Self {
        Self::text(StatusCode::NOT_FOUND, &[], NOT_FOUND_BODY)
    }

    /// Encode one business result or failure the way the oracle's route does.
    fn json(result: &Result<Value, SessionFailure>) -> Self {
        let value = match result {
            Ok(value) => json!({ "ok": true, "value": value }),
            Err(failure) => json!({
                "ok": false,
                "error": {
                    "code": failure.code,
                    "message": failure.message,
                    "details": failure.details,
                },
            }),
        };
        Self {
            status: StatusCode::OK,
            headers: vec![
                (
                    header::CONTENT_TYPE.as_str().to_owned(),
                    JSON_CONTENT_TYPE.to_owned(),
                ),
                (
                    header::CACHE_CONTROL.as_str().to_owned(),
                    UPLOAD_CACHE_CONTROL.to_owned(),
                ),
            ],
            body: value.to_string().into_bytes(),
        }
    }
}

/// Handle one upload request after the carrier authenticated it.
///
/// `uploads` is `None` when the deployment composes no upload service; the
/// oracle's equivalent is a plugin that is not mounted, which leaves the exact
/// route unregistered and answers the shared channel's 404.
#[must_use]
pub fn handle_upload(
    uploads: Option<&std::sync::Arc<dyn FileUploads>>,
    headers: &HeaderMap,
    method: &str,
    query: &str,
    body: &[u8],
) -> UploadResponse {
    if method != "POST" {
        return UploadResponse::text(
            StatusCode::METHOD_NOT_ALLOWED,
            &[(header::ALLOW.as_str(), "POST")],
            "",
        );
    }
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if media_type != UPLOAD_REQUEST_CONTENT_TYPE {
        return UploadResponse::text(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            &[],
            CONTENT_TYPE_REFUSAL,
        );
    }
    let session_id = crate::auth::query_values(query, "sessionId")
        .into_iter()
        .next();
    let Some(session_id) = session_id.filter(|value| !value.is_empty()) else {
        return UploadResponse::text(StatusCode::BAD_REQUEST, &[], SESSION_ID_REFUSAL);
    };
    let name = crate::auth::query_values(query, "name").into_iter().next();
    let image_media_type = crate::auth::query_values(query, "mediaType")
        .into_iter()
        .next();
    let Some(uploads) = uploads else {
        return UploadResponse::not_found();
    };
    let kind = match image_media_type {
        None => UploadKind::File,
        Some(media_type) => {
            let admitted =
                match admit_image(&ImageLimits::default(), &media_type, body.len() as u64) {
                    Ok(admitted) => admitted,
                    Err(failure) => return UploadResponse::json(&Err(failure)),
                };
            UploadKind::Image {
                media_type: admitted,
            }
        }
    };
    let request = UploadRequest {
        session_id,
        name,
        kind,
        data: body.to_vec(),
    };
    UploadResponse::json(&uploads.upload(request))
}

/// Admit one prompt image: the declared type must be accepted and the body must
/// fit the smaller of the per-image and per-message byte bounds.
///
/// # Errors
///
/// Returns the oracle's `session/attachment-invalid` refusal for an unsupported
/// declared type or an oversized body.
pub fn admit_image(
    limits: &ImageLimits,
    media_type: &str,
    body_bytes: u64,
) -> Result<String, SessionFailure> {
    let admitted = limits.admit_media_type(media_type)?;
    if body_bytes > limits.upload_byte_bound() {
        return Err(SessionFailure::new(
            ATTACHMENT_INVALID_CODE,
            IMAGE_TOO_LARGE_MESSAGE,
            json!({ "reason": IMAGE_TOO_LARGE_REASON }),
        ));
    }
    Ok(admitted)
}

/// One upload refusal as the Remote failure shape, for callers that frame the
/// route as a Remote endpoint.
#[must_use]
pub fn as_rpc_failure(failure: &SessionFailure) -> RpcFailure {
    RpcFailure::new(
        failure.code.clone(),
        failure.message.clone(),
        failure.details.clone(),
    )
}

/// Refuse one upload body past `limit` bytes without reading further.
///
/// This is the oracle's `readAtMost`: byte length is accumulated per chunk and
/// the refusal happens the moment the bound is crossed.
///
/// # Errors
///
/// Returns the oracle's `IMAGE_TOO_LARGE` refusal.
pub fn read_at_most(chunks: &[&[u8]], limit: u64) -> Result<Vec<u8>, SessionFailure> {
    let mut total = 0_u64;
    let mut bytes = Vec::new();
    for chunk in chunks {
        total += chunk.len() as u64;
        if total > limit {
            return Err(SessionFailure::new(
                ATTACHMENT_INVALID_CODE,
                IMAGE_TOO_LARGE_MESSAGE,
                json!({ "reason": IMAGE_TOO_LARGE_REASON }),
            ));
        }
        bytes.extend_from_slice(chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).expect("value"));
        }
        map
    }

    fn text_of(response: &UploadResponse) -> &str {
        std::str::from_utf8(&response.body).expect("utf-8")
    }

    #[test]
    fn refuses_non_post_media_type_and_session_before_storing() {
        let response = handle_upload(None, &headers(&[]), "GET", "", b"");
        assert_eq!(response.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            response.headers,
            vec![("allow".to_owned(), "POST".to_owned())]
        );
        assert!(response.body.is_empty());

        let response = handle_upload(
            None,
            &headers(&[("content-type", "application/json")]),
            "POST",
            "sessionId=s1",
            b"{}",
        );
        assert_eq!(response.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(text_of(&response), CONTENT_TYPE_REFUSAL);

        let response = handle_upload(
            None,
            &headers(&[("content-type", "application/octet-stream")]),
            "POST",
            "",
            b"",
        );
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        assert_eq!(text_of(&response), SESSION_ID_REFUSAL);
        let response = handle_upload(
            None,
            &headers(&[("content-type", "application/octet-stream")]),
            "POST",
            "sessionId=",
            b"",
        );
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        assert_eq!(text_of(&response), SESSION_ID_REFUSAL);
    }

    #[test]
    fn without_a_composed_upload_service_the_route_is_absent() {
        let response = handle_upload(
            None,
            &headers(&[("content-type", "application/octet-stream")]),
            "POST",
            "sessionId=s1",
            b"data",
        );
        assert_eq!(response.status, StatusCode::NOT_FOUND);
        assert_eq!(text_of(&response), NOT_FOUND_BODY);
    }

    #[test]
    fn an_unsupported_image_type_reports_the_attachment_refusal() {
        struct Unused;
        impl FileUploads for Unused {
            fn upload(&self, _request: UploadRequest) -> Result<Value, SessionFailure> {
                panic!("unsupported media types must not reach the store")
            }
        }
        let uploads: std::sync::Arc<dyn FileUploads> = std::sync::Arc::new(Unused);
        let response = handle_upload(
            Some(&uploads),
            &headers(&[("content-type", "application/octet-stream")]),
            "POST",
            "sessionId=s1&mediaType=image/avif",
            b"xx",
        );
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(
            text_of(&response),
            json!({
                "ok": false,
                "error": {
                    "code": "session/attachment-invalid",
                    "message": "Image type image/avif is not accepted by this deployment.",
                    "details": { "reason": "UNSUPPORTED_IMAGE_TYPE" },
                },
            })
            .to_string()
        );
    }

    #[test]
    fn an_oversized_image_is_refused_at_the_smaller_message_bound() {
        let limits = ImageLimits {
            max_image_bytes: 8,
            max_images_per_message: 2,
            max_message_image_bytes: 4,
        };
        assert_eq!(limits.upload_byte_bound(), 4);
        assert_eq!(
            admit_image(&limits, "image/png", 4).expect("exact bound"),
            "image/png"
        );
        let failure = admit_image(&limits, "image/png", 5).expect_err("over the bound");
        assert_eq!(failure.code, ATTACHMENT_INVALID_CODE);
        assert_eq!(failure.message, IMAGE_TOO_LARGE_MESSAGE);
        assert_eq!(failure.details, json!({ "reason": "IMAGE_TOO_LARGE" }));
        assert_eq!(
            read_at_most(&[&[1, 2], &[3, 4, 5]], 4)
                .expect_err("over the bound")
                .message,
            IMAGE_TOO_LARGE_MESSAGE
        );
        assert_eq!(
            read_at_most(&[&[1, 2], &[3, 4]], 4).expect("exact bound"),
            vec![1, 2, 3, 4]
        );
        let failure = admit_image(&limits, "image/avif", 1).expect_err("type");
        assert_eq!(
            failure.message,
            "Image type image/avif is not accepted by this deployment."
        );
    }
}
