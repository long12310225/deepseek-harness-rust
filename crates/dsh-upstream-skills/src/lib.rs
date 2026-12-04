//! Pinned upstream skill archives: kept files, path checks, the size bound, and
//! the digest.
//!
//! Ports `packages/connector/upstream-skills/src/archive.ts`. A commit archive
//! is a gzip tarball whose entries all sit under one top-level directory; the
//! reader keeps the selection's directory and license file, refuses unsafe or
//! duplicate paths, bounds the kept bytes, and digests the kept files.

#![forbid(unsafe_code)]

mod entry;
mod provider;
mod skill_provider;

pub use entry::{EntryError, EntrySkill, is_skill_name, parse_entry, read_entry};
pub use provider::{
    BUNDLED_SKILL_RANK, InstallConfig, InstallError, InvocationPolicy, LocationError,
    LocationRequest, PIN_PREFIX, PublishError, RegistrationError, ResourceBase, StartConfig,
    UpstreamLocation, UpstreamRegistration, UpstreamSkillCandidate, UpstreamSkillDefinition,
    entry_skill, installed, pin_name, prepare_registration, prune_pins, publish, resolve_location,
};
pub use skill_provider::{
    UpstreamEntryRequest, UpstreamSkillHandle, UpstreamSkillProvider, register_upstream,
    register_upstream_entry,
};

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use flate2::read::GzDecoder;
use futures::StreamExt;
use sha2::{Digest, Sha256};
use tar::EntryType;
use tokio_util::sync::CancellationToken;

/// Which files of a GitHub repository an upstream skill set keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamSkillSelection {
    /// `<owner>/<repository>` on GitHub.
    pub repository: String,
    /// The full commit id whose archive holds the files.
    pub commit: String,
    /// The kept directory relative to the repository root, without a trailing
    /// slash; every regular file under it is kept.
    pub directory: String,
    /// Files under `directory` that are not kept, relative to the repository
    /// root.
    pub exclude: Vec<String>,
    /// The license file kept beside the directory, relative to the repository
    /// root.
    pub license: String,
}

/// A selection pinned by the total size and the digest of its kept files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamSkillSet {
    /// The selection.
    pub selection: UpstreamSkillSelection,
    /// Total bytes of the kept files; reading stops once its kept files exceed
    /// it.
    pub bytes: u64,
    /// Lowercase hexadecimal SHA-256 digest of the kept files' sorted paths and
    /// contents.
    pub sha256: String,
}

/// A refused or unreadable archive.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ArchiveError(pub String);

impl ArchiveError {
    fn refused(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Whether a slash-separated path relative to the repository root is one of the
/// selection's kept files.
#[must_use]
pub fn is_kept(selection: &UpstreamSkillSelection, path: &str) -> bool {
    path == selection.license
        || (path.starts_with(&format!("{}/", selection.directory))
            && !selection.exclude.iter().any(|excluded| excluded == path))
}

/// Read the kept files of a commit archive whose entries all sit under one
/// top-level directory.
///
/// # Errors
///
/// An empty, current-directory, parent, or backslash path segment; entries under
/// more than one top-level directory; a kept path that is not a regular file or
/// appears twice; kept files over `max_bytes`; a missing license; or a
/// malformed archive.
pub fn read_archive(
    archive: impl Read,
    selection: &UpstreamSkillSelection,
    max_bytes: u64,
) -> Result<BTreeMap<String, Vec<u8>>, ArchiveError> {
    let mut files = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut root: Option<String> = None;
    let mut bytes = 0_u64;
    let decoder = GzDecoder::new(archive);
    let mut entries = tar::Archive::new(decoder);
    let entries = entries
        .entries()
        .map_err(|error| ArchiveError(error.to_string()))?;
    for entry in entries {
        let mut entry = entry.map_err(|error| ArchiveError(error.to_string()))?;
        let raw = entry
            .path()
            .map_err(|error| ArchiveError(error.to_string()))?
            .to_string_lossy()
            .into_owned();
        let trimmed = raw.trim_end_matches('/');
        let segments: Vec<&str> = trimmed.split('/').collect();
        if segments.iter().any(|segment| {
            segment.is_empty() || *segment == "." || *segment == ".." || segment.contains('\\')
        }) {
            return Err(ArchiveError::refused(format!(
                "the archive holds the unsafe path {raw}"
            )));
        }
        let top = segments[0].to_owned();
        let root = root.get_or_insert_with(|| top.clone());
        if top != *root {
            return Err(ArchiveError::refused(format!(
                "the archive holds {raw} outside its top-level directory {root}"
            )));
        }
        let path = segments[1..].join("/");
        if segments.len() == 1 || !is_kept(selection, &path) || entry.header().entry_type().is_dir()
        {
            continue;
        }
        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() {
            return Err(ArchiveError::refused(format!(
                "the archive holds {path} as a {}, not a regular file",
                type_name(entry_type)
            )));
        }
        if !seen.insert(path.clone()) {
            return Err(ArchiveError::refused(format!(
                "the archive holds {path} twice"
            )));
        }
        bytes = bytes.saturating_add(entry.size());
        if bytes > max_bytes {
            return Err(ArchiveError::refused(format!(
                "the kept files of the archive exceed {max_bytes} bytes"
            )));
        }
        let mut content = Vec::new();
        entry
            .read_to_end(&mut content)
            .map_err(|error| ArchiveError(error.to_string()))?;
        files.insert(path, content);
    }
    if !files.contains_key(&selection.license) {
        return Err(ArchiveError::refused(format!(
            "the archive holds no {}",
            selection.license
        )));
    }
    Ok(files)
}

fn type_name(entry_type: EntryType) -> &'static str {
    if entry_type.is_symlink() {
        "SymbolicLink"
    } else if entry_type.is_hard_link() {
        "Link"
    } else if entry_type.is_dir() {
        "Directory"
    } else if entry_type.is_character_special() {
        "CharacterDevice"
    } else if entry_type.is_block_special() {
        "BlockDevice"
    } else if entry_type.is_fifo() {
        "Fifo"
    } else {
        "other entry"
    }
}

/// Digest files by their sorted paths and their contents; the digest covers the
/// files, not the archive bytes.
#[must_use]
pub fn digest_files(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hash = Sha256::new();
    for (path, content) in files {
        hash.update(path.as_bytes());
        hash.update(b"\0");
        hash.update(content.len().to_string().as_bytes());
        hash.update(b"\0");
        hash.update(content);
    }
    let digest = hash.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Write files under a directory at their repository paths.
///
/// # Errors
///
/// A directory or file cannot be created or written.
pub fn write_files(files: &BTreeMap<String, Vec<u8>>, into: &Path) -> std::io::Result<()> {
    for (path, content) in files {
        let file = path
            .split('/')
            .fold(into.to_path_buf(), |joined, part| joined.join(part));
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, content)?;
    }
    Ok(())
}

/// The archive URL of a selection's commit under one download prefix.
#[must_use]
pub fn archive_url(base: &str, selection: &UpstreamSkillSelection) -> String {
    format!(
        "{}/{}/tar.gz/{}",
        base.trim_end_matches('/'),
        selection.repository,
        selection.commit
    )
}

/// Most compressed archive bytes a fetch retains before refusing it. The
/// oracle streams the archive; the port bounds the compressed body so a hostile
/// or broken response cannot exhaust memory while the kept files are verified.
pub const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

/// Why one archive fetch failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ArchiveFetchError {
    /// The caller withdrew the download.
    #[error("download cancelled")]
    Cancelled,
    /// The prefix answered with an unsuccessful status.
    #[error("{url} returned HTTP {status}")]
    Http {
        /// The archive URL.
        url: String,
        /// The response status.
        status: u16,
    },
    /// The transport failed or the compressed body exceeded the retained bound.
    #[error("{0}")]
    Transport(String),
    /// One prefix exceeded its time bound.
    #[error("download timed out")]
    Timeout,
    /// The kept files did not match the pinned digest.
    #[error("the kept files of {url} do not match the pinned digest")]
    Digest {
        /// The archive URL.
        url: String,
    },
    /// The archive was malformed or refused.
    #[error("{0}")]
    Archive(ArchiveError),
}

/// Why a whole skill-set download failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    /// The caller withdrew the download; no further prefix is tried.
    #[error("download cancelled")]
    Cancelled,
    /// Every prefix failed.
    #[error(
        "could not download the upstream skills of {repository} at {commit} from any skills URL"
    )]
    AllSources {
        /// The repository.
        repository: String,
        /// The pinned commit.
        commit: String,
        /// The last prefix failure.
        last: Option<ArchiveFetchError>,
    },
}

/// Download one archive and read its kept files.
///
/// # Errors
///
/// The caller's cancellation, an unsuccessful response, a transport failure, a
/// compressed body over the retained bound, or a refused archive.
pub async fn fetch_archive(
    client: &reqwest::Client,
    url: &str,
    selection: &UpstreamSkillSelection,
    max_bytes: u64,
    cancellation: &CancellationToken,
) -> Result<BTreeMap<String, Vec<u8>>, ArchiveFetchError> {
    let send = client.get(url).send();
    let response = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(ArchiveFetchError::Cancelled),
        response = send => response.map_err(|error| ArchiveFetchError::Transport(error.to_string()))?,
    };
    let status = response.status();
    if !status.is_success() {
        return Err(ArchiveFetchError::Http {
            url: url.to_owned(),
            status: status.as_u16(),
        });
    }
    let limit = archive_body_limit(max_bytes);
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    loop {
        let next = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(ArchiveFetchError::Cancelled),
            next = stream.next() => next,
        };
        let Some(chunk) = next else {
            break;
        };
        let chunk = chunk.map_err(|error| ArchiveFetchError::Transport(error.to_string()))?;
        if body.len() as u64 + chunk.len() as u64 > limit {
            return Err(ArchiveFetchError::Transport(format!(
                "the compressed archive exceeds {limit} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    read_archive(std::io::Cursor::new(body), selection, max_bytes)
        .map_err(ArchiveFetchError::Archive)
}

fn archive_body_limit(max_bytes: u64) -> u64 {
    max_bytes
        .saturating_mul(16)
        .clamp(8 * 1024 * 1024, MAX_ARCHIVE_BYTES)
}

/// Download the archive of the pinned commit from the first prefix whose kept
/// files match the pinned size and digest.
///
/// `warn` receives one message and error for each prefix that fails. A caller
/// cancellation stops the loop without trying the next prefix.
///
/// # Errors
///
/// The caller's cancellation, or every prefix failed.
pub async fn download_skill_set<Warn>(
    client: &reqwest::Client,
    set: &UpstreamSkillSet,
    urls: &[String],
    timeout_ms: u64,
    cancellation: &CancellationToken,
    warn: &mut Warn,
) -> Result<BTreeMap<String, Vec<u8>>, DownloadError>
where
    Warn: FnMut(&str, &ArchiveFetchError) + Send,
{
    let mut last: Option<ArchiveFetchError> = None;
    for base in urls {
        let url = archive_url(base, &set.selection);
        let attempt = tokio::time::timeout(
            std::time::Duration::from_millis(timeout_ms),
            fetch_archive(client, &url, &set.selection, set.bytes, cancellation),
        )
        .await;
        let result = match attempt {
            Err(_elapsed) => Err(ArchiveFetchError::Timeout),
            Ok(result) => result.and_then(|files| {
                if digest_files(&files) == set.sha256 {
                    Ok(files)
                } else {
                    Err(ArchiveFetchError::Digest { url: url.clone() })
                }
            }),
        };
        match result {
            Ok(files) => return Ok(files),
            Err(_) if cancellation.is_cancelled() => return Err(DownloadError::Cancelled),
            Err(error) => {
                warn(
                    &format!("downloading the upstream skills from {base} failed"),
                    &error,
                );
                last = Some(error);
            }
        }
    }
    Err(DownloadError::AllSources {
        repository: set.selection.repository.clone(),
        commit: set.selection.commit.clone(),
        last,
    })
}
