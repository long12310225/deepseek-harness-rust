//! Plugin detail document selection and image destinations.
//!
//! Ports `packages/util/plugin-detail/src/document.ts` and the response mapping
//! from `response.ts`.

use crate::files::{DetailFailure, DetailFailureReason, DetailFiles, join_path};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

fn valid_language(language: &str) -> bool {
    let mut parts = language.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    (2..=8).contains(&first.len())
        && first.bytes().all(|byte| byte.is_ascii_lowercase())
        && parts.all(|part| {
            (1..=8).contains(&part.len())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

/// The languages a document is chosen in: the language, each shorter prefix,
/// then English.
///
/// # Errors
///
/// The input is not a language id.
pub fn language_chain(language: &str) -> Result<Vec<String>, DetailFailure> {
    let id = language.to_ascii_lowercase();
    if !valid_language(&id) {
        return Err(DetailFailure::new(
            DetailFailureReason::Invalid,
            format!("Not a language id: {language}"),
        ));
    }
    let parts: Vec<&str> = id.split('-').collect();
    let mut chain: Vec<String> = Vec::new();
    for length in (1..=parts.len()).rev() {
        let candidate = parts[..length].join("-");
        if !chain.contains(&candidate) {
            chain.push(candidate);
        }
    }
    if !chain.iter().any(|candidate| candidate == "en") {
        chain.push("en".to_owned());
    }
    Ok(chain)
}

/// A locale `meta.detail` value: a `/`-separated Markdown path inside the
/// package.
///
/// # Errors
///
/// `invalid` for a non-string, empty, escaping, or non-Markdown value.
pub fn detail_path(value: Option<&Value>, label: &str) -> Result<Option<String>, DetailFailure> {
    let Some(value) = value else {
        return Ok(None);
    };
    let invalid =
        |rule: &str| DetailFailure::new(DetailFailureReason::Invalid, format!("{label} {rule}"));
    let Some(value) = value.as_str() else {
        return Err(invalid("must be a non-empty string"));
    };
    if value.trim().is_empty() {
        return Err(invalid("must be a non-empty string"));
    }
    if value.contains('\\')
        || has_scheme(value)
        || value
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(invalid("must be a relative path inside the package"));
    }
    let lower = value.to_ascii_lowercase();
    if !lower.ends_with(".md") && !lower.ends_with(".markdown") {
        return Err(invalid("must name a Markdown file"));
    }
    Ok(Some(value.to_owned()))
}

fn has_scheme(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let scheme = &value[..colon];
    !scheme.is_empty()
        && scheme
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
}

/// Decode Markdown without a byte order mark or a leading YAML front matter
/// block.
#[must_use]
pub fn markdown_of(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    strip_front_matter(text).to_owned()
}

fn strip_front_matter(text: &str) -> &str {
    let Some(after_open) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return text;
    };
    let mut offset = 0;
    for line in after_open.split_inclusive('\n') {
        offset += line.len();
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
        if trimmed.trim_end_matches([' ', '\t']) == "---" {
            return &after_open[offset..];
        }
    }
    text
}

/// Where a package's detail document came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageDocumentOrigin {
    /// The file a locale `meta.detail` names.
    Locale,
    /// The package's README.
    Readme,
}

/// A package's detail document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageDocument {
    /// Where the document came from.
    pub origin: PackageDocumentOrigin,
    /// `/`-separated path inside the files.
    pub path: String,
    /// The decoded Markdown.
    pub markdown: String,
}

async fn locale_detail(
    files: &dyn DetailFiles,
    dir: &str,
    languages: &[String],
    max_bytes: usize,
    cancellation: Option<&CancellationToken>,
) -> Result<Option<String>, DetailFailure> {
    for language in languages {
        let mut names = vec![language.clone()];
        if let Some((base, region)) = language.split_once('-')
            && (2..=3).contains(&base.len())
            && region.len() == 2
        {
            let upper = format!("{base}-{}", region.to_ascii_uppercase());
            if !names.contains(&upper) {
                names.push(upper);
            }
        }
        for name in names {
            let path = join_path(dir, &format!("locale/{name}.json"));
            let Some(bytes) = files.read(&path, max_bytes, cancellation).await? else {
                continue;
            };
            let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
                DetailFailure::new(DetailFailureReason::Invalid, format!("{path}: {error}"))
            })?;
            let meta = value.get("meta");
            let detail = meta
                .and_then(Value::as_object)
                .and_then(|meta| meta.get("detail"));
            if let Some(detail) = detail_path(detail, &format!("{path}: meta.detail"))? {
                return Ok(Some(detail));
            }
            break;
        }
    }
    Ok(None)
}

/// Read a package's detail document: the file `meta.detail` names for the first
/// language that declares one, otherwise the README.
///
/// # Errors
///
/// `invalid` for a malformed locale file, `meta.detail`, or a missing named
/// file, plus the file source's failures.
pub async fn read_package_document(
    files: &dyn DetailFiles,
    dir: &str,
    languages: &[String],
    max_bytes: usize,
    cancellation: Option<&CancellationToken>,
) -> Result<Option<PackageDocument>, DetailFailure> {
    if let Some(detail) = locale_detail(files, dir, languages, max_bytes, cancellation).await? {
        let path = join_path(dir, &detail);
        let Some(bytes) = files.read(&path, max_bytes, cancellation).await? else {
            return Err(DetailFailure::new(
                DetailFailureReason::Invalid,
                format!("{path}, named by meta.detail, does not exist"),
            ));
        };
        return Ok(Some(PackageDocument {
            origin: PackageDocumentOrigin::Locale,
            path,
            markdown: markdown_of(&bytes),
        }));
    }
    match files.readme(dir, max_bytes, cancellation).await? {
        Some(readme) => Ok(Some(PackageDocument {
            origin: PackageDocumentOrigin::Readme,
            path: readme.path,
            markdown: markdown_of(&readme.bytes),
        })),
        None => Ok(None),
    }
}

/// One image beside a detail document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailImage {
    /// Image bytes.
    pub bytes: Vec<u8>,
    /// Media type.
    pub media_type: String,
}

/// A resolved image destination inside the document's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedImage {
    /// `/`-separated path inside the files.
    pub path: String,
    /// Media type by extension.
    pub media_type: String,
}

/// Resolve a destination a document writes.
#[must_use]
pub fn detail_image(document: &str, authored: &str) -> Option<ResolvedImage> {
    let stripped = authored.split(['?', '#']).next().unwrap_or("");
    let decoded = percent_encoding::percent_decode_str(stripped)
        .decode_utf8()
        .ok()?
        .into_owned();
    if decoded.contains('\\') || decoded.contains('\0') {
        return None;
    }
    let joined = if let Some(rooted) = decoded.strip_prefix('/') {
        if rooted.starts_with('/') {
            return None;
        }
        rooted.to_owned()
    } else {
        let parent = document.rsplit_once('/').map_or("", |(parent, _)| parent);
        if parent.is_empty() {
            decoded
        } else {
            format!("{parent}/{decoded}")
        }
    };
    let path = posix_normalize(&joined)?;
    if path == "." || path == ".." || path.starts_with("../") {
        return None;
    }
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())?;
    let media_type = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        _ => return None,
    };
    Some(ResolvedImage {
        path,
        media_type: media_type.to_owned(),
    })
}

fn posix_normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// The status an image route answers for a detail failure.
#[must_use]
pub fn detail_failure_status(reason: DetailFailureReason) -> u16 {
    match reason {
        DetailFailureReason::TooLarge => 413,
        DetailFailureReason::Network => 502,
        DetailFailureReason::Denied => 403,
        DetailFailureReason::GitUnavailable => 503,
        DetailFailureReason::Invalid => 400,
    }
}

/// An image route outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetailImageOutcome<'a> {
    /// The image.
    Image(&'a DetailImage),
    /// No image.
    Missing,
    /// A failure reason.
    Failure(DetailFailureReason),
}

/// A pure HTTP response description of an image route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailImageResponse {
    /// HTTP status.
    pub status: u16,
    /// Body bytes.
    pub body: Vec<u8>,
    /// Content-Type header.
    pub content_type: String,
    /// Cache-Control header.
    pub cache_control: String,
    /// Always `nosniff`.
    pub x_content_type_options: String,
    /// Sandboxing content security policy.
    pub content_security_policy: String,
}

/// Build the image route response.
#[must_use]
pub fn detail_image_response(
    outcome: DetailImageOutcome<'_>,
    cache_control: &str,
) -> DetailImageResponse {
    let (status, body, content_type) = match outcome {
        DetailImageOutcome::Image(image) => (200, image.bytes.clone(), image.media_type.clone()),
        DetailImageOutcome::Missing => (
            404,
            b"not found".to_vec(),
            "text/plain; charset=utf-8".to_owned(),
        ),
        DetailImageOutcome::Failure(reason) => (
            detail_failure_status(reason),
            reason_token(reason).as_bytes().to_vec(),
            "text/plain; charset=utf-8".to_owned(),
        ),
    };
    DetailImageResponse {
        status,
        body,
        content_type,
        cache_control: if status == 200 {
            cache_control.to_owned()
        } else {
            "no-store".to_owned()
        },
        x_content_type_options: "nosniff".to_owned(),
        content_security_policy: "sandbox; default-src 'none'; style-src 'unsafe-inline'"
            .to_owned(),
    }
}

fn reason_token(reason: DetailFailureReason) -> &'static str {
    match reason {
        DetailFailureReason::TooLarge => "too-large",
        DetailFailureReason::Network => "network",
        DetailFailureReason::Denied => "denied",
        DetailFailureReason::GitUnavailable => "git-unavailable",
        DetailFailureReason::Invalid => "invalid",
    }
}
