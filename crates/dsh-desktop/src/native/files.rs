//! Trusted-window downloads, clipboard image reads, and dropped host paths.
//!
//! Oracle: `apps/desktop/src/file-actions.ts` (the `file-save` and
//! `clipboard-image-read` handlers) and `apps/desktop/src/preload-app.ts`
//! (`__DSH_HOST_PATHS__`).

use std::path::{Path, PathBuf};

use serde_json::Value;

/// A file is saved where the operator keeps downloads.
pub const DOWNLOADS_DIRECTORY: &str = "downloads";

/// Default clipboard-image read timeout (`DSH_DESKTOP_IMAGE_READ_TIMEOUT_MS`).
pub const DEFAULT_IMAGE_READ_TIMEOUT_MS: u64 = 30_000;

/// Default clipboard-image byte bound (`DSH_DESKTOP_IMAGE_READ_MAX_BYTES`,
/// 64 MiB).
pub const DEFAULT_IMAGE_READ_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Default download timeout (`DSH_DESKTOP_FILE_DOWNLOAD_TIMEOUT_MS`).
pub const DEFAULT_FILE_DOWNLOAD_TIMEOUT_MS: u64 = 300_000;

/// Redirects a clipboard-image read follows before refusing
/// (`redirects >= 20`).
pub const MAX_IMAGE_REDIRECTS: usize = 20;

/// Refusal for a save request whose shape is wrong.
pub const INVALID_SAVE_REQUEST: &str = "Invalid file save request";

/// Refusal for a save source the shell will not fetch.
pub const UNSUPPORTED_FILE_SOURCE: &str = "Unsupported file source";

/// Refusal for a clipboard-image URL the shell will not read.
pub const INVALID_IMAGE_URL: &str = "Invalid image URL";

/// Refusal for a redirect to an unreadable clipboard-image URL.
pub const INVALID_IMAGE_REDIRECT: &str = "Invalid image redirect";

/// Refusal when the original image cannot be fetched.
pub const ORIGINAL_IMAGE_UNAVAILABLE: &str = "Original image unavailable";

/// Refusal when the original image is larger than the byte bound.
pub const ORIGINAL_IMAGE_TOO_LARGE: &str = "Original image exceeds the download limit";

/// A download was interrupted before it completed.
pub const DOWNLOAD_INTERRUPTED: &str = "File download interrupted";

/// A download could not start at all.
pub const DOWNLOAD_UNAVAILABLE: &str = "File download unavailable";

/// A download missed its deadline.
pub const DOWNLOAD_TIMED_OUT: &str = "File download timed out";

/// A failed download whose partial file also could not be removed.
pub const DOWNLOAD_CLEANUP_FAILED: &str =
    "File download failed and its partial file could not be removed";

/// Host schemes a saved file may come from.
pub const ALLOWED_SOURCE_SCHEMES: [&str; 4] = ["https", "http", "blob", "data"];

/// Where a download goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveMode {
    /// The downloads directory, with a non-clashing name.
    Download,
    /// The operator picks the destination (`showOverwriteConfirmation`,
    /// `createDirectory`).
    SaveAs,
}

/// One validated save request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveRequest {
    /// The captured source URL (never a renderer path).
    pub url: String,
    /// Optional caller-supplied name.
    pub name: Option<String>,
    /// Optional caller-supplied media type.
    pub media_type: Option<String>,
    /// Destination policy.
    pub mode: SaveMode,
}

/// `saveRequest`: validate the untrusted IPC value.
///
/// # Errors
///
/// [`INVALID_SAVE_REQUEST`] for a malformed shape, [`UNSUPPORTED_FILE_SOURCE`]
/// for a scheme or credential the shell refuses.
pub fn parse_save_request(value: &Value) -> Result<SaveRequest, String> {
    let Some(object) = value.as_object() else {
        return Err(INVALID_SAVE_REQUEST.to_owned());
    };
    let Some(url) = object.get("url").and_then(Value::as_str) else {
        return Err(INVALID_SAVE_REQUEST.to_owned());
    };
    let name = match object.get("name") {
        None => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => return Err(INVALID_SAVE_REQUEST.to_owned()),
    };
    let media_type = match object.get("mediaType") {
        None => None,
        Some(Value::String(media_type)) => Some(media_type.clone()),
        Some(_) => return Err(INVALID_SAVE_REQUEST.to_owned()),
    };
    let mode = match object.get("mode").and_then(Value::as_str) {
        Some("download") => SaveMode::Download,
        Some("saveAs") => SaveMode::SaveAs,
        _ => return Err(INVALID_SAVE_REQUEST.to_owned()),
    };
    let parsed = url::Url::parse(url).map_err(|_| UNSUPPORTED_FILE_SOURCE.to_owned())?;
    if !ALLOWED_SOURCE_SCHEMES.contains(&parsed.scheme())
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(UNSUPPORTED_FILE_SOURCE.to_owned());
    }
    Ok(SaveRequest {
        url: url.to_owned(),
        name,
        media_type,
        mode,
    })
}

/// `checkedUrl`: accept only an http(s) URL without credentials that is not
/// the application's own host.
///
/// # Errors
///
/// [`INVALID_IMAGE_URL`].
pub fn validate_image_url(value: &str, host_url: Option<&str>) -> Result<url::Url, String> {
    let parsed = url::Url::parse(value).map_err(|_| INVALID_IMAGE_URL.to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(INVALID_IMAGE_URL.to_owned());
    }
    if let Some(host) = host_url
        && let Ok(application) = url::Url::parse(host)
        && same_port(&parsed, &application)
        && (parsed.host_str() == application.host_str()
            || matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    {
        return Err(INVALID_IMAGE_URL.to_owned());
    }
    Ok(parsed)
}

/// Two URLs whose effective ports match (the application host excludes its own
/// port on every loopback spelling).
fn same_port(left: &url::Url, right: &url::Url) -> bool {
    left.port_or_known_default() == right.port_or_known_default() && left.port() == right.port()
}

/// Whether one redirect chain may continue.
///
/// # Errors
///
/// [`INVALID_IMAGE_REDIRECT`] once the chain exceeds [`MAX_IMAGE_REDIRECTS`].
pub fn follow_redirect(index: usize) -> Result<(), String> {
    if index >= MAX_IMAGE_REDIRECTS {
        return Err(INVALID_IMAGE_REDIRECT.to_owned());
    }
    Ok(())
}

/// Read one duration from the environment the way `resolveDurationMs` does.
///
/// # Errors
///
/// `<name> must be an integer from 1000 through 2147483647`.
pub fn resolve_duration_ms(value: Option<&str>, name: &str, fallback: u64) -> Result<u64, String> {
    let parsed = match value {
        None => fallback,
        Some(text) => text
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("{name} must be an integer from 1000 through 2147483647"))?,
    };
    if !(1_000..=2_147_483_647).contains(&parsed) {
        return Err(format!(
            "{name} must be an integer from 1000 through 2147483647"
        ));
    }
    Ok(parsed)
}

/// Read one positive byte bound.
///
/// # Errors
///
/// `<name> must be a positive integer`.
pub fn resolve_max_bytes(value: Option<&str>, name: &str, fallback: u64) -> Result<u64, String> {
    let parsed = match value {
        None => fallback,
        Some(text) => text
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("{name} must be a positive integer"))?,
    };
    if parsed < 1 {
        return Err(format!("{name} must be a positive integer"));
    }
    Ok(parsed)
}

/// The non-clashing destination for a download that must not prompt
/// (`stem`, then `stem (1)`, `stem (2)`, …).
#[must_use]
pub fn unique_destination(directory: &Path, name: &str) -> PathBuf {
    let candidate = directory.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, extension) = match name.rfind('.') {
        Some(index) if index > 0 => (&name[..index], &name[index..]),
        _ => (name, ""),
    };
    for index in 1u32.. {
        let candidate = directory.join(format!("{stem} ({index}){extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!("the counter is unbounded")
}

/// The host path of one dropped file, or `None` when the file has none
/// (`webUtils.getPathForFile` returns `''` for pasted bytes).
///
/// A dropped file with a real path becomes an `@path` reference instead of an
/// upload; the path must already be absolute, because the shell never resolves
/// a renderer-supplied relative path against its own working directory.
#[must_use]
pub fn dropped_host_path(path: Option<&str>) -> Option<PathBuf> {
    let path = path?;
    let candidate = Path::new(path);
    if path.is_empty() || !candidate.is_absolute() {
        return None;
    }
    Some(candidate.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_a_download_request() {
        let request = parse_save_request(&json!({
            "url": "https://example.test/report.pdf",
            "name": "report.pdf",
            "mediaType": "application/pdf",
            "mode": "download",
        }))
        .expect("valid request");
        assert_eq!(request.name.as_deref(), Some("report.pdf"));
        assert_eq!(request.media_type.as_deref(), Some("application/pdf"));
        assert_eq!(request.mode, SaveMode::Download);

        let save_as = parse_save_request(&json!({
            "url": "blob:https://example.test/f3a1",
            "mode": "saveAs",
        }))
        .expect("blob request");
        assert_eq!(save_as.mode, SaveMode::SaveAs);
        assert!(save_as.name.is_none());

        assert!(
            parse_save_request(&json!({ "url": "data:text/plain,hi", "mode": "download" })).is_ok()
        );
    }

    #[test]
    fn rejects_a_malformed_save_request() {
        for value in [
            json!(null),
            json!("https://example.test/report.pdf"),
            json!({}),
            json!({ "mode": "download" }),
            json!({ "url": 7, "mode": "download" }),
            json!({ "url": "https://example.test/", "mode": "download", "name": 7 }),
            json!({ "url": "https://example.test/", "mode": "download", "mediaType": null }),
            json!({ "url": "https://example.test/" }),
            json!({ "url": "https://example.test/", "mode": "open" }),
        ] {
            assert_eq!(
                parse_save_request(&value).unwrap_err(),
                "Invalid file save request",
                "{value}"
            );
        }
    }

    #[test]
    fn rejects_a_source_the_shell_must_not_fetch() {
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "chrome://settings",
            "https://user@example.test/report.pdf",
            "https://user:secret@example.test/report.pdf",
            "not a url",
        ] {
            assert_eq!(
                parse_save_request(&json!({ "url": url, "mode": "download" })).unwrap_err(),
                "Unsupported file source",
                "{url}"
            );
        }
    }

    #[test]
    fn refuses_to_read_the_application_host_through_the_image_reader() {
        let host = Some("http://127.0.0.1:3080/");
        for url in [
            "http://127.0.0.1:3080/api/file/a.png",
            "http://localhost:3080/api/file/a.png",
            "http://[::1]:3080/api/file/a.png",
        ] {
            assert_eq!(
                validate_image_url(url, host).unwrap_err(),
                "Invalid image URL",
                "{url}"
            );
        }
        // Another port is a different origin and stays readable.
        assert!(validate_image_url("http://127.0.0.1:3081/a.png", host).is_ok());
        assert!(validate_image_url("https://example.test/a.png", host).is_ok());
        assert!(validate_image_url("http://127.0.0.1:3080/a.png", None).is_ok());
    }

    #[test]
    fn rejects_a_non_http_image_url() {
        for url in [
            "file:///tmp/a.png",
            "data:image/png;base64,AAAA",
            "https://user:secret@example.test/a.png",
            "not a url",
        ] {
            assert_eq!(
                validate_image_url(url, None).unwrap_err(),
                "Invalid image URL",
                "{url}"
            );
        }
    }

    #[test]
    fn bounds_the_image_redirect_chain() {
        assert!(follow_redirect(19).is_ok());
        assert_eq!(follow_redirect(20).unwrap_err(), "Invalid image redirect");
    }

    #[test]
    fn validates_the_documented_duration_settings() {
        assert_eq!(
            resolve_duration_ms(None, "DSH_DESKTOP_IMAGE_READ_TIMEOUT_MS", 30_000).unwrap(),
            30_000
        );
        assert_eq!(
            resolve_duration_ms(Some("1000"), "DSH_DESKTOP_FILE_DOWNLOAD_TIMEOUT_MS", 1).unwrap(),
            1_000
        );
        for value in ["", "999", "2147483648", "soon", "-1"] {
            assert_eq!(
                resolve_duration_ms(Some(value), "DSH_DESKTOP_IMAGE_READ_TIMEOUT_MS", 30_000)
                    .unwrap_err(),
                "DSH_DESKTOP_IMAGE_READ_TIMEOUT_MS must be an integer from 1000 through 2147483647",
                "{value}"
            );
        }
        assert_eq!(
            resolve_duration_ms(Some("0"), "DSH_DESKTOP_FILE_DOWNLOAD_TIMEOUT_MS", 1).unwrap_err(),
            "DSH_DESKTOP_FILE_DOWNLOAD_TIMEOUT_MS must be an integer from 1000 through 2147483647"
        );
    }

    #[test]
    fn validates_the_documented_byte_bound() {
        assert_eq!(
            resolve_max_bytes(
                None,
                "DSH_DESKTOP_IMAGE_READ_MAX_BYTES",
                DEFAULT_IMAGE_READ_MAX_BYTES
            )
            .unwrap(),
            64 * 1024 * 1024
        );
        assert_eq!(
            resolve_max_bytes(Some("1024"), "DSH_DESKTOP_IMAGE_READ_MAX_BYTES", 1).unwrap(),
            1_024
        );
        for value in ["", "0", "-5", "many"] {
            assert_eq!(
                resolve_max_bytes(Some(value), "DSH_DESKTOP_IMAGE_READ_MAX_BYTES", 1).unwrap_err(),
                "DSH_DESKTOP_IMAGE_READ_MAX_BYTES must be a positive integer",
                "{value}"
            );
        }
    }

    #[test]
    fn names_downloads_without_overwriting_an_existing_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert_eq!(
            unique_destination(directory.path(), "report.pdf"),
            directory.path().join("report.pdf")
        );
        std::fs::write(directory.path().join("report.pdf"), b"first").expect("existing file");
        assert_eq!(
            unique_destination(directory.path(), "report.pdf"),
            directory.path().join("report (1).pdf")
        );
        std::fs::write(directory.path().join("report (1).pdf"), b"second").expect("existing file");
        assert_eq!(
            unique_destination(directory.path(), "report.pdf"),
            directory.path().join("report (2).pdf")
        );
        assert_eq!(
            unique_destination(directory.path(), "Makefile"),
            directory.path().join("Makefile")
        );
    }

    #[test]
    fn keeps_only_absolute_dropped_paths() {
        let absolute = if cfg!(windows) {
            "C:\\workspace\\notes.md"
        } else {
            "/workspace/notes.md"
        };
        assert_eq!(
            dropped_host_path(Some(absolute)),
            Some(PathBuf::from(absolute))
        );
        assert_eq!(dropped_host_path(Some("")), None);
        assert_eq!(dropped_host_path(Some("relative/notes.md")), None);
        assert_eq!(dropped_host_path(None), None);
    }
}
