//! File-export naming and native drag request validation.
//!
//! Ports `packages/util/file-drag/src/index.ts` and the request validation in
//! `apps/desktop/src/file-drag.ts`. The Tauri shell owns the actual native drag;
//! this module decides the exported name and refuses malformed requests.

use serde_json::Value;
use std::sync::LazyLock;

/// Browser transfer token type; original bytes stay with the application owner.
pub const FILE_DRAG_TOKEN_TYPE: &str = "application/x-dsh-file";

/// Caller-supplied export naming, shared by Web and Desktop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragFileName {
    /// Requested base name; defaults to `file`.
    pub name: Option<String>,
    /// Declared content type.
    pub media_type: String,
    /// Explicit output suffix without a leading dot.
    pub output_extension: Option<String>,
}

/// One native preparation request: copied bytes or a Host-authorized resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopFileSource {
    /// Bytes the desktop process copies into a temporary export.
    Bytes {
        /// The export naming.
        naming: DragFileName,
        /// The copied bytes.
        bytes: Vec<u8>,
    },
    /// A Host resource the desktop process may borrow after verification.
    Resource {
        /// The export naming.
        naming: DragFileName,
        /// Opaque Host address; never a renderer filesystem path.
        address: String,
        /// Lowercase SHA-256 the resource must match.
        sha256: Option<String>,
        /// Expected resource size.
        size: Option<u64>,
    },
}

impl DesktopFileSource {
    /// The request's export naming.
    #[must_use]
    pub fn naming(&self) -> &DragFileName {
        match self {
            Self::Bytes { naming, .. } | Self::Resource { naming, .. } => naming,
        }
    }
}

/// Read one native drag request from its wire value.
///
/// # Errors
///
/// `Invalid file drag request` when the object, naming, bytes, address, digest,
/// or size has the wrong shape.
pub fn request_of(value: &Value) -> Result<DesktopFileSource, String> {
    const INVALID: &str = "Invalid file drag request";
    let Some(object) = value.as_object() else {
        return Err(INVALID.to_owned());
    };
    let Some(kind) = object.get("kind").and_then(Value::as_str) else {
        return Err(INVALID.to_owned());
    };
    let Some(media_type) = object.get("mediaType").and_then(Value::as_str) else {
        return Err(INVALID.to_owned());
    };
    let name = optional_string(object.get("name"))?;
    let output_extension = optional_string(object.get("outputExtension"))?;
    let naming = DragFileName {
        name,
        media_type: media_type.to_owned(),
        output_extension,
    };
    match kind {
        "bytes" => {
            let Some(items) = object.get("bytes").and_then(Value::as_array) else {
                return Err(INVALID.to_owned());
            };
            let mut bytes = Vec::with_capacity(items.len());
            for item in items {
                let Some(byte) = item.as_u64().and_then(|byte| u8::try_from(byte).ok()) else {
                    return Err(INVALID.to_owned());
                };
                bytes.push(byte);
            }
            Ok(DesktopFileSource::Bytes { naming, bytes })
        }
        "resource" => {
            let Some(address) = object.get("address").and_then(Value::as_str) else {
                return Err(INVALID.to_owned());
            };
            let sha256 = match object.get("sha256") {
                None | Some(Value::Null) => None,
                Some(Value::String(digest)) if SHA256.is_match(digest) => Some(digest.clone()),
                Some(_) => return Err(INVALID.to_owned()),
            };
            let size = match object.get("size") {
                None | Some(Value::Null) => None,
                Some(Value::Number(number)) => match number.as_u64() {
                    Some(size) => Some(size),
                    None => return Err(INVALID.to_owned()),
                },
                Some(_) => return Err(INVALID.to_owned()),
            };
            Ok(DesktopFileSource::Resource {
                naming,
                address: address.to_owned(),
                sha256,
                size,
            })
        }
        _ => Err(INVALID.to_owned()),
    }
}

fn optional_string(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err("Invalid file drag request".to_owned()),
    }
}

static SHA256: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[a-f0-9]{64}$").expect("sha256"));
static UNSAFE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"[<>:"/\\|?*\x00-\x1F]"#).expect("unsafe characters"));
static RESERVED: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)")
        .expect("reserved name")
});

/// Resolve one platform-safe export filename.
///
/// An explicit suffix wins; a compatible suffix survives; a known conflicting
/// suffix is replaced from the MIME type; an unknown MIME type never rejects a
/// supplied name. The result is at most 255 UTF-8 bytes and keeps its suffix.
#[must_use]
pub fn resolve_drag_file_name(request: &DragFileName) -> String {
    let raw = request.name.as_deref().unwrap_or("file");
    let mut clean = UNSAFE.replace_all(raw, "_").into_owned();
    clean = clean
        .trim_matches(|character| character == '.' || character == ' ')
        .to_owned();
    if clean.is_empty() {
        clean = "file".to_owned();
    }
    let dot = clean.rfind('.');
    let suffix = dot.map_or("", |dot| &clean[dot + 1..]);
    let declared = request
        .media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let preferred = preferred_extension(&declared);
    let explicit = request.output_extension.as_deref().map(|extension| {
        extension
            .strip_prefix('.')
            .unwrap_or(extension)
            .chars()
            .filter(|character| {
                character.is_ascii_alphanumeric() || *character == '_' || *character == '-'
            })
            .collect::<String>()
    });
    let compatible = mime_guess::get_mime_extensions_str(&declared).is_some_and(|set| {
        set.iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(suffix))
    });
    let extension = match explicit {
        Some(explicit) if !explicit.is_empty() => explicit,
        _ => {
            if suffix.is_empty() || (preferred.is_some() && !compatible) {
                preferred.unwrap_or_default()
            } else {
                suffix.to_owned()
            }
        }
    };
    if !extension.is_empty() {
        let base = dot.map_or(clean.as_str(), |dot| &clean[..dot]);
        clean = format!("{base}.{extension}");
    }
    if RESERVED.is_match(&clean) {
        clean = format!("_{clean}");
    }
    let final_dot = clean.rfind('.');
    let tail = final_dot.map_or("", |dot| &clean[dot..]);
    let tail = truncate_utf8(tail, 32);
    let base = final_dot.map_or(clean.as_str(), |dot| &clean[..dot]);
    format!("{}{}", truncate_utf8(base, 255 - tail.len()), tail)
}

fn preferred_extension(media_type: &str) -> Option<String> {
    mime_guess::get_mime_extensions_str(media_type)
        .and_then(|extensions| extensions.first())
        .map(|extension| (*extension).to_owned())
}

fn truncate_utf8(text: &str, bytes: usize) -> String {
    let mut result = String::new();
    let mut remaining = bytes;
    for character in text.chars() {
        let length = character.len_utf8();
        if length > remaining {
            break;
        }
        result.push(character);
        remaining -= length;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn naming(
        name: Option<&str>,
        media_type: &str,
        output_extension: Option<&str>,
    ) -> DragFileName {
        DragFileName {
            name: name.map(str::to_owned),
            media_type: media_type.to_owned(),
            output_extension: output_extension.map(str::to_owned),
        }
    }

    #[test]
    fn resolves_platform_safe_export_names() {
        let cases = [
            (naming(Some("photo.jpeg"), "image/jpeg", None), "photo.jpeg"),
            (
                naming(Some("photo.JPEG"), "IMAGE/JPEG; charset=utf-8", None),
                "photo.JPEG",
            ),
            (naming(Some("报告"), "application/pdf", None), "报告.pdf"),
            (naming(None, "application/pdf", None), "file.pdf"),
            (
                naming(Some("report.png"), "application/pdf", None),
                "report.pdf",
            ),
            (
                naming(Some("report.pdf"), "application/pdf", Some(".bin")),
                "report.bin",
            ),
            (
                naming(Some("report"), "application/pdf", Some("bin")),
                "report.bin",
            ),
            (
                naming(Some("custom.asset"), "application/x-custom", None),
                "custom.asset",
            ),
            (
                naming(Some("custom"), "application/x-custom", None),
                "custom",
            ),
            (naming(Some("  .. "), "", None), "file"),
            (naming(Some("CON.pdf"), "application/pdf", None), "_CON.pdf"),
            (
                naming(Some("../../report.pdf"), "application/pdf", None),
                "_.._report.pdf",
            ),
        ];
        for (request, expected) in cases {
            assert_eq!(resolve_drag_file_name(&request), expected, "{request:?}");
        }
    }

    #[test]
    fn bounds_the_name_without_cutting_off_its_extension() {
        let name = format!("{}.pdf", "a".repeat(500));
        assert_eq!(
            resolve_drag_file_name(&naming(Some(&name), "application/pdf", None)),
            format!("{}.pdf", "a".repeat(251))
        );
    }

    #[test]
    fn bounds_unicode_names_by_utf8_bytes_without_splitting_characters() {
        for name in [
            format!("{}.pdf", "图".repeat(90)),
            format!("{}.pdf", "😀".repeat(100)),
        ] {
            let output = resolve_drag_file_name(&naming(Some(&name), "application/pdf", None));
            assert!(output.len() <= 255, "{output}");
            assert!(output.ends_with(".pdf"), "{output}");
            assert!(!output.contains('\u{FFFD}'), "{output}");
        }
    }

    #[test]
    fn reads_byte_and_resource_drag_requests() {
        let bytes = request_of(&json!({
            "kind": "bytes",
            "mediaType": "application/pdf",
            "name": "report",
            "outputExtension": ".bin",
            "bytes": [1, 2, 255]
        }))
        .expect("bytes");
        assert_eq!(
            bytes,
            DesktopFileSource::Bytes {
                naming: naming(Some("report"), "application/pdf", Some(".bin")),
                bytes: vec![1, 2, 255],
            }
        );
        let resource = request_of(&json!({
            "kind": "resource",
            "mediaType": "image/png",
            "address": "dsh-resource:private",
            "sha256": "a".repeat(64),
            "size": 42
        }))
        .expect("resource");
        assert_eq!(
            resource,
            DesktopFileSource::Resource {
                naming: naming(None, "image/png", None),
                address: "dsh-resource:private".to_owned(),
                sha256: Some("a".repeat(64)),
                size: Some(42),
            }
        );
        assert_eq!(resource.naming().media_type, "image/png");
    }

    #[test]
    fn refuses_malformed_drag_requests() {
        for value in [
            json!(null),
            json!({"kind": "bytes", "mediaType": "text/plain"}),
            json!({"kind": "bytes", "mediaType": "text/plain", "bytes": [256]}),
            json!({"kind": "bytes", "mediaType": "text/plain", "bytes": [-1]}),
            json!({"kind": "bytes", "mediaType": "text/plain", "bytes": [], "name": 4}),
            json!({"kind": "resource", "mediaType": "text/plain"}),
            json!({"kind": "resource", "mediaType": "text/plain", "address": "x", "sha256": "A".repeat(64)}),
            json!({"kind": "resource", "mediaType": "text/plain", "address": "x", "sha256": "a".repeat(63)}),
            json!({"kind": "resource", "mediaType": "text/plain", "address": "x", "size": -1}),
            json!({"kind": "resource", "mediaType": "text/plain", "address": "x", "size": 1.5}),
            json!({"kind": "other", "mediaType": "text/plain"}),
            json!({"kind": "bytes"}),
        ] {
            assert_eq!(
                request_of(&value),
                Err("Invalid file drag request".to_owned())
            );
        }
    }
}

/// A verified local source the Host authorized for borrowing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalResource {
    /// Local path.
    pub path: std::path::PathBuf,
    /// Expected byte size.
    pub size: u64,
    /// Lowercase SHA-256 digest.
    pub sha256: String,
}

/// Outcome of checking a borrowed resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceCheck {
    /// The file still matches its size and digest.
    Verified,
    /// The file changed, vanished, or no longer matches.
    Stale,
    /// The caller withdrew the check.
    Cancelled,
}

/// A file could not be read while checking it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ResourceCheckError(pub String);

/// Verify that a local resource is still the same file with its expected size
/// and SHA-256. Identity is sampled before and after the read, so a file that
/// changes during hashing does not verify.
///
/// # Errors
///
/// The path metadata or contents cannot be read.
pub async fn verified_resource(
    resource: &LocalResource,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<ResourceCheck, ResourceCheckError> {
    use tokio::io::AsyncReadExt as _;
    let before = identity(&resource.path).await?;
    if !before.is_file || before.len != resource.size {
        return Ok(ResourceCheck::Stale);
    }
    let mut file = tokio::fs::File::open(&resource.path)
        .await
        .map_err(|error| ResourceCheckError(error.to_string()))?;
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest as _;
    loop {
        let read = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Ok(ResourceCheck::Cancelled),
            read = file.read(&mut buffer) => read.map_err(|error| ResourceCheckError(error.to_string()))?,
        };
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let after = identity(&resource.path).await?;
    if !same_version(&before, &after) {
        return Ok(ResourceCheck::Stale);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(if hex == resource.sha256 {
        ResourceCheck::Verified
    } else {
        ResourceCheck::Stale
    })
}

struct Identity {
    is_file: bool,
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    change_seconds: i64,
    #[cfg(unix)]
    change_nanos: i64,
}

async fn identity(path: &std::path::Path) -> Result<Identity, ResourceCheckError> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|error| ResourceCheckError(error.to_string()))?;
    Ok(identity_of(&metadata))
}

fn identity_of(metadata: &std::fs::Metadata) -> Identity {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;
    Identity {
        is_file: metadata.is_file(),
        len: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
        #[cfg(unix)]
        change_seconds: metadata.ctime(),
        #[cfg(unix)]
        change_nanos: metadata.ctime_nsec(),
    }
}

fn same_version(before: &Identity, after: &Identity) -> bool {
    let unchanged = after.is_file
        && before.len == after.len
        && before.modified == after.modified
        && before.created == after.created;
    #[cfg(unix)]
    {
        unchanged
            && before.device == after.device
            && before.inode == after.inode
            && before.change_seconds == after.change_seconds
            && before.change_nanos == after.change_nanos
    }
    #[cfg(not(unix))]
    {
        unchanged
    }
}

#[cfg(test)]
mod resource_tests {
    use super::*;
    use sha2::{Digest as _, Sha256};
    use tokio_util::sync::CancellationToken;

    fn digest(bytes: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(bytes);
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    async fn fixture() -> (tempfile::TempDir, LocalResource) {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("source.bin");
        tokio::fs::write(&path, b"verified bytes")
            .await
            .expect("write");
        let resource = LocalResource {
            path,
            size: 14,
            sha256: digest(b"verified bytes"),
        };
        (directory, resource)
    }

    #[tokio::test]
    async fn verifies_a_matching_resource() {
        let (_directory, local) = fixture().await;
        assert_eq!(
            verified_resource(&local, &CancellationToken::new())
                .await
                .expect("check"),
            ResourceCheck::Verified
        );
    }

    #[tokio::test]
    async fn reports_a_size_or_digest_mismatch_as_stale() {
        let (_directory, mut local) = fixture().await;
        local.size = 13;
        assert_eq!(
            verified_resource(&local, &CancellationToken::new())
                .await
                .expect("check"),
            ResourceCheck::Stale
        );
        let (_directory, mut local) = fixture().await;
        local.sha256 = "0".repeat(64);
        assert_eq!(
            verified_resource(&local, &CancellationToken::new())
                .await
                .expect("check"),
            ResourceCheck::Stale
        );
    }

    #[tokio::test]
    async fn reports_a_missing_resource_as_an_error_and_cancellation() {
        let (directory, mut local) = fixture().await;
        local.path = directory.path().join("gone.bin");
        assert!(
            verified_resource(&local, &CancellationToken::new())
                .await
                .is_err()
        );

        let (_directory, local) = fixture().await;
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert_eq!(
            verified_resource(&local, &cancellation)
                .await
                .expect("check"),
            ResourceCheck::Cancelled
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn treats_a_metadata_change_as_a_different_version() {
        let (_directory, local) = fixture().await;
        let before = identity(&local.path).await.expect("before");
        let mut permissions = tokio::fs::metadata(&local.path)
            .await
            .expect("metadata")
            .permissions();
        permissions.set_readonly(true);
        tokio::fs::set_permissions(&local.path, permissions)
            .await
            .expect("chmod");
        let after = identity(&local.path).await.expect("after");
        assert!(!same_version(&before, &after));
    }
}
