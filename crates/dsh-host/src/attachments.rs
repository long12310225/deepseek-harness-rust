//! Verbatim file attachments: content-addressed storage and Session receipts.
//!
//! Ports the file half of `packages/attachment/attachment` and
//! `packages/client/file-upload`: bytes are stored under their sha256 digest,
//! a sanitized leaf name is kept beside the ref, and an upload receipt is
//! staged under the receiving Agent (the Session id this host uses). Prompt
//! admission resolves the receipt to the durable `FileAttachmentRef`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use dsh_web::{FileUploadFailure, FileUploadsSource};
/// Content-addressed attachment storage for one Harness home.
pub struct AttachmentStore {
    root: PathBuf,
    receipts: Mutex<HashMap<String, (String, Value)>>,
}

impl std::fmt::Debug for AttachmentStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AttachmentStore")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl AttachmentStore {
    /// Open the store under `$DSH_HOME/attachments`.
    ///
    /// # Errors
    ///
    /// The object directory cannot be created.
    pub fn at_home(home: &Path) -> Result<Self, String> {
        let root = home.join("attachments").join("objects");
        std::fs::create_dir_all(&root)
            .map_err(|error| format!("cannot create {}: {error}", root.display()))?;
        Ok(Self {
            root,
            receipts: Mutex::new(HashMap::new()),
        })
    }

    /// The sanitized leaf name: the last path component, control-free and
    /// non-blank.
    #[must_use]
    pub fn sanitize_name(name: Option<&str>) -> String {
        let base = name
            .unwrap_or_default()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default();
        let cleaned: String = base
            .chars()
            .filter(|character| !character.is_control())
            .collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            "file".to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    /// Store one canonical-base64 upload and stage its receipt.
    ///
    /// # Errors
    ///
    /// `data` is missing/not canonical base64, or the object cannot be written.
    pub fn upload(
        &self,
        agent_id: &str,
        request: &Map<String, Value>,
    ) -> Result<Value, FileUploadFailure> {
        let data = request.get("data").and_then(Value::as_str).ok_or_else(|| {
            FileUploadFailure::new(
                "gateway/bad-request",
                "file upload data must be canonical base64",
                json!({}),
            )
        })?;
        let bytes = STANDARD.decode(data).map_err(|_| {
            FileUploadFailure::new(
                "gateway/bad-request",
                "file upload data must be canonical base64",
                json!({}),
            )
        })?;
        let name = request.get("name").and_then(Value::as_str);
        self.store_file(agent_id, name, &bytes)
    }

    /// Store one decoded file and stage its receipt.
    ///
    /// # Errors
    ///
    /// The object cannot be written.
    pub fn store_file(
        &self,
        agent_id: &str,
        name: Option<&str>,
        bytes: &[u8],
    ) -> Result<Value, FileUploadFailure> {
        let name = Self::sanitize_name(name);
        let attachment_id = self.write_object(bytes)?;
        let file = json!({
            "attachmentId": attachment_id,
            "name": name,
            "bytes": bytes.len(),
        });
        let receipt_id = self.stage(agent_id, file.clone());
        Ok(json!({ "receiptId": receipt_id, "file": file }))
    }

    /// Store one decoded image and stage its receipt.
    ///
    /// # Errors
    ///
    /// The object cannot be written.
    pub fn store_image(
        &self,
        agent_id: &str,
        name: Option<&str>,
        media_type: &str,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Value, FileUploadFailure> {
        let name = Self::sanitize_name(name);
        let attachment_id = self.write_object(bytes)?;
        let image = json!({
            "attachmentId": attachment_id,
            "mediaType": media_type,
            "bytes": bytes.len(),
            "width": width,
            "height": height,
            "name": name,
        });
        let receipt_id = self.stage(agent_id, image.clone());
        Ok(json!({ "receiptId": receipt_id, "image": image }))
    }

    /// Write one content-addressed object and return its attachment id.
    fn write_object(&self, bytes: &[u8]) -> Result<String, FileUploadFailure> {
        let attachment_id = hex_digest(bytes);
        let object = self.root.join(&attachment_id);
        if !object.is_file() {
            std::fs::write(&object, bytes).map_err(|error| {
                FileUploadFailure::new(
                    "gateway/internal",
                    format!("cannot store the uploaded file: {error}"),
                    json!({}),
                )
            })?;
        }
        Ok(attachment_id)
    }

    /// Stage one receipt value for an Agent and return its receipt id.
    fn stage(&self, agent_id: &str, value: Value) -> String {
        let receipt_id = uuid::Uuid::new_v4().to_string();
        self.receipts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(receipt_id.clone(), (agent_id.to_owned(), value));
        receipt_id
    }

    /// The durable ref one receipt names for this Agent.
    #[must_use]
    pub fn resolve(&self, agent_id: &str, receipt_id: &str) -> Option<Value> {
        let receipts = self
            .receipts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        receipts
            .get(receipt_id)
            .filter(|(owner, _)| owner == agent_id)
            .map(|(_, file)| file.clone())
    }

    /// The stored object path for one attachment id (for tests/tools).
    #[must_use]
    pub fn object_path(&self, attachment_id: &str) -> PathBuf {
        self.root.join(attachment_id)
    }

    /// Read one stored object by attachment id.
    #[must_use]
    pub fn read_object(&self, attachment_id: &str) -> Option<Vec<u8>> {
        if attachment_id.len() != 64
            || !attachment_id
                .chars()
                .all(|character| character.is_ascii_hexdigit())
        {
            return None;
        }
        std::fs::read(self.root.join(attachment_id)).ok()
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut id = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(id, "{byte:02x}");
    }
    id
}

/// The bridge-independent attachment service behind `fileUploads`.
pub struct LiveFileUploads {
    store: Arc<AttachmentStore>,
}

impl std::fmt::Debug for LiveFileUploads {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LiveFileUploads")
    }
}

impl LiveFileUploads {
    /// Mount the service over one store.
    #[must_use]
    pub fn new(store: Arc<AttachmentStore>) -> Self {
        Self { store }
    }
}

impl FileUploadsSource for LiveFileUploads {
    fn upload(
        &self,
        agent_id: &str,
        request: &Map<String, Value>,
    ) -> Result<Value, FileUploadFailure> {
        self.store.upload(agent_id, request)
    }

    fn resolve(&self, agent_id: &str, receipt_id: &str) -> Option<Value> {
        self.store.resolve(agent_id, receipt_id)
    }

    fn read(&self, attachment_id: &str) -> Option<Vec<u8>> {
        self.store.read_object(attachment_id)
    }
}

/// The raw-byte route sink behind `POST /api/session/uploadFileBinary`.
///
/// The `fileUploads` Remote namespace carries base64 in JSON; the browser's
/// background uploader posts the bytes themselves to this route. Both feed the
/// same content-addressed store, so a receipt minted either way resolves for
/// prompt admission.
pub struct LiveUploadRoute {
    store: Arc<AttachmentStore>,
}

impl std::fmt::Debug for LiveUploadRoute {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LiveUploadRoute")
    }
}

impl LiveUploadRoute {
    /// Mount the route sink over one store.
    #[must_use]
    pub fn new(store: Arc<AttachmentStore>) -> Self {
        Self { store }
    }
}

impl dsh_web::FileUploads for LiveUploadRoute {
    fn upload(&self, request: dsh_web::UploadRequest) -> Result<Value, dsh_web::SessionFailure> {
        let stored = match &request.kind {
            dsh_web::UploadKind::File => {
                self.store
                    .store_file(&request.session_id, request.name.as_deref(), &request.data)
            }
            dsh_web::UploadKind::Image { media_type } => {
                let Some((width, height)) = image_dimensions(&request.data) else {
                    return Err(dsh_web::SessionFailure::new(
                        "session/attachment-invalid",
                        "Image data could not be decoded.",
                        json!({ "reason": "INVALID_IMAGE" }),
                    ));
                };
                self.store.store_image(
                    &request.session_id,
                    request.name.as_deref(),
                    media_type,
                    &request.data,
                    width,
                    height,
                )
            }
        };
        stored.map_err(|failure| {
            dsh_web::SessionFailure::new(failure.code, failure.message, failure.details)
        })
    }
}

/// Intrinsic dimensions of one encoded PNG, GIF, JPEG, or WebP image.
///
/// The oracle decodes images with its native attachment provider; the port
/// reads only the headers it needs so an accepted upload can carry the
/// `width`/`height` the client's receipt requires.
#[must_use]
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    png_dimensions(bytes)
        .or_else(|| gif_dimensions(bytes))
        .or_else(|| jpeg_dimensions(bytes))
        .or_else(|| webp_dimensions(bytes))
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    nonzero(width, height)
}

fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return None;
    }
    let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    nonzero(width, height)
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut offset = 2;
    while offset + 1 < bytes.len() {
        if bytes[offset] != 0xFF {
            offset += 1;
            continue;
        }
        let marker = bytes[offset + 1];
        if marker == 0xFF {
            offset += 1;
            continue;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) {
            offset += 2;
            continue;
        }
        if offset + 4 > bytes.len() {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]));
        if length < 2 {
            return None;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if offset + 9 > bytes.len() {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]));
            let width = u32::from(u16::from_be_bytes([bytes[offset + 7], bytes[offset + 8]]));
            return nonzero(width, height);
        }
        offset += 2 + length;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " => {
            if bytes.len() < 30 || &bytes[23..26] != b"\x9d\x01\x2a" {
                return None;
            }
            let width = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let height = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            nonzero(width, height)
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            nonzero((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
        }
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let width = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]).saturating_add(1);
            let height = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]).saturating_add(1);
            nonzero(width, height)
        }
        _ => None,
    }
}

fn nonzero(width: u32, height: u32) -> Option<(u32, u32)> {
    (width > 0 && height > 0).then_some((width, height))
}

/// Open one attachment store under a Harness home.
///
/// # Errors
///
/// The object directory cannot be created.
pub fn attachment_store(home: &Path) -> Result<Arc<AttachmentStore>, String> {
    AttachmentStore::at_home(home).map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(data: &str, name: Option<&str>) -> Map<String, Value> {
        let mut request = Map::new();
        request.insert("data".to_owned(), json!(data));
        if let Some(name) = name {
            request.insert("name".to_owned(), json!(name));
        }
        request
    }

    #[test]
    fn stores_bytes_content_addressed_and_resolves_receipts() {
        let home = tempfile::tempdir().expect("home");
        let store = AttachmentStore::at_home(home.path()).expect("store");
        let first = store
            .upload("s-1", &request("aGk=", Some("greeting.txt")))
            .expect("upload");
        let expected = hex_digest(b"hi");
        assert_eq!(first["file"]["attachmentId"], expected);
        assert_eq!(first["file"]["name"], "greeting.txt");
        assert_eq!(first["file"]["bytes"], 2);
        assert_eq!(
            std::fs::read(store.object_path(&expected)).expect("object"),
            b"hi"
        );
        let receipt = first["receiptId"].as_str().expect("receipt").to_owned();
        assert_eq!(
            store.resolve("s-1", &receipt).expect("resolve")["attachmentId"],
            expected
        );
        assert!(store.resolve("other", &receipt).is_none());

        let second = store
            .upload("s-1", &request("aGk=", Some("again.txt")))
            .expect("again");
        assert_eq!(second["file"]["attachmentId"], expected);
        assert_ne!(second["receiptId"], first["receiptId"]);
    }

    #[test]
    fn sanitizes_leaf_names() {
        assert_eq!(
            AttachmentStore::sanitize_name(Some("../../etc/passwd")),
            "passwd"
        );
        assert_eq!(
            AttachmentStore::sanitize_name(Some("a\u{0}b.txt")),
            "ab.txt"
        );
        assert_eq!(AttachmentStore::sanitize_name(Some("   ")), "file");
        assert_eq!(AttachmentStore::sanitize_name(None), "file");
        assert_eq!(
            AttachmentStore::sanitize_name(Some("C:\\tmp\\x.rs")),
            "x.rs"
        );
    }

    #[test]
    fn reads_stored_objects_by_safe_ids() {
        let home = tempfile::tempdir().expect("home");
        let store = AttachmentStore::at_home(home.path()).expect("store");
        let uploaded = store
            .upload("s-1", &request("aGk=", Some("greeting.txt")))
            .expect("upload");
        let id = uploaded["file"]["attachmentId"].as_str().expect("id");
        assert_eq!(store.read_object(id).as_deref(), Some(&b"hi"[..]));
        assert!(store.read_object("../etc/passwd").is_none());
        assert!(store.read_object("not-hex").is_none());
        assert!(store.read_object(&"0".repeat(63)).is_none());
    }

    #[test]
    fn rejects_non_base64_payloads() {
        let home = tempfile::tempdir().expect("home");
        let store = AttachmentStore::at_home(home.path()).expect("store");
        let error = store
            .upload("s-1", &request("!!not-base64!!", None))
            .expect_err("invalid");
        assert_eq!(error.code, "gateway/bad-request");
    }

    #[test]
    fn raw_route_stores_files_and_images_under_the_session() {
        let home = tempfile::tempdir().expect("home");
        let store = Arc::new(AttachmentStore::at_home(home.path()).expect("store"));
        let route = LiveUploadRoute::new(Arc::clone(&store));

        let file = dsh_web::FileUploads::upload(
            &route,
            dsh_web::UploadRequest {
                session_id: "s-1".to_owned(),
                name: Some("notes.txt".to_owned()),
                kind: dsh_web::UploadKind::File,
                data: b"raw bytes".to_vec(),
            },
        )
        .expect("file receipt");
        assert_eq!(file["file"]["name"], "notes.txt");
        assert_eq!(file["file"]["bytes"], 9);
        assert_eq!(file["file"]["attachmentId"], hex_digest(b"raw bytes"));
        let receipt = file["receiptId"].as_str().expect("receipt").to_owned();
        assert_eq!(
            store.resolve("s-1", &receipt).expect("resolve")["attachmentId"],
            hex_digest(b"raw bytes")
        );

        let png = png_header(3, 4);
        let image = dsh_web::FileUploads::upload(
            &route,
            dsh_web::UploadRequest {
                session_id: "s-1".to_owned(),
                name: Some("shot.png".to_owned()),
                kind: dsh_web::UploadKind::Image {
                    media_type: "image/png".to_owned(),
                },
                data: png,
            },
        )
        .expect("image receipt");
        assert_eq!(image["image"]["mediaType"], "image/png");
        assert_eq!(image["image"]["width"], 3);
        assert_eq!(image["image"]["height"], 4);
        assert_eq!(image["image"]["name"], "shot.png");
    }

    #[test]
    fn raw_route_refuses_undecodable_images() {
        let home = tempfile::tempdir().expect("home");
        let store = AttachmentStore::at_home(home.path()).expect("store");
        let route = LiveUploadRoute::new(Arc::new(store));
        let error = dsh_web::FileUploads::upload(
            &route,
            dsh_web::UploadRequest {
                session_id: "s-1".to_owned(),
                name: None,
                kind: dsh_web::UploadKind::Image {
                    media_type: "image/png".to_owned(),
                },
                data: b"not an image".to_vec(),
            },
        )
        .expect_err("invalid image");
        assert_eq!(error.code, "session/attachment-invalid");
        assert_eq!(error.details, json!({ "reason": "INVALID_IMAGE" }));
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 2, 0, 0, 0]);
        bytes
    }

    #[test]
    fn reads_intrinsic_dimensions_from_supported_headers() {
        assert_eq!(image_dimensions(&png_header(3, 4)), Some((3, 4)));

        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&3_u16.to_le_bytes());
        gif.extend_from_slice(&4_u16.to_le_bytes());
        gif.extend_from_slice(&[0, 0, 0]);
        assert_eq!(image_dimensions(&gif), Some((3, 4)));

        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x04, 0x00, 0x03, 0x01, 0x01, 0x11,
            0x00,
        ];
        assert_eq!(image_dimensions(&jpeg), Some((3, 4)));

        let mut vp8l = b"RIFF\x00\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x2f".to_vec();
        let bits = 2_u32 | (3_u32 << 14);
        vp8l.extend_from_slice(&bits.to_le_bytes());
        assert_eq!(image_dimensions(&vp8l), Some((3, 4)));

        let mut vp8x = b"RIFF\x00\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00".to_vec();
        vp8x.extend_from_slice(&[0, 0, 0, 0]);
        vp8x.extend_from_slice(&[2, 0, 0, 3, 0, 0]);
        assert_eq!(image_dimensions(&vp8x), Some((3, 4)));

        assert_eq!(image_dimensions(b"nope"), None);
    }
}
