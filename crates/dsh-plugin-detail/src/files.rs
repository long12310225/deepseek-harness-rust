//! File sources for plugin detail documents.
//!
//! Ports `files.ts` without owning the HTTP client.

use async_trait::async_trait;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Why a detail document or one of its images cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DetailFailureReason {
    /// Beyond a size limit.
    TooLarge,
    /// A source cannot be reached.
    Network,
    /// Git refuses the repository with the user's credentials.
    Denied,
    /// A repository must be cloned and Git cannot run.
    GitUnavailable,
    /// A malformed file or one that does not exist.
    Invalid,
}

/// A refused detail read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DetailFailure {
    /// Failure kind a reader reports.
    pub reason: DetailFailureReason,
    /// Diagnostic naming the source.
    pub message: String,
}

impl DetailFailure {
    /// Build one failure.
    #[must_use]
    pub fn new(reason: DetailFailureReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

/// One file found by name lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundFile {
    /// `/`-separated path relative to the source root.
    pub path: String,
    /// File bytes.
    pub bytes: Vec<u8>,
}

/// Files below one root, read by safe `/`-separated relative paths.
#[async_trait]
pub trait DetailFiles: Send + Sync {
    /// Identity of the files' content.
    fn key(&self) -> &str;
    /// Read one regular file; `None` when absent.
    async fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure>;
    /// Read the README of a directory; `None` when it has none.
    async fn readme(
        &self,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure>;
}

/// README names tried in order where a source cannot list a directory.
pub const README_NAMES: [&str; 5] = [
    "README.md",
    "readme.md",
    "Readme.md",
    "README.markdown",
    "README",
];

fn is_readme(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "readme" || lower == "readme.md" || lower == "readme.markdown"
}

/// Join a directory and a name into a root-relative path.
#[must_use]
pub fn join_path(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// Pick the README entry of a directory listing by name order, then name.
#[must_use]
pub fn readme_name(names: &[String]) -> Option<String> {
    let rank = |name: &str| {
        README_NAMES
            .iter()
            .position(|candidate| candidate == &name)
            .unwrap_or(README_NAMES.len())
    };
    names
        .iter()
        .filter(|name| is_readme(name))
        .min_by(|left, right| rank(left).cmp(&rank(right)).then_with(|| left.cmp(right)))
        .cloned()
}

/// Read the first README of `names` that exists.
///
/// # Errors
///
/// What the read reports.
pub async fn readme_by_name(
    files: &dyn DetailFiles,
    dir: &str,
    max_bytes: usize,
    cancellation: Option<&CancellationToken>,
    names: &[&str],
) -> Result<Option<FoundFile>, DetailFailure> {
    for name in names {
        let path = join_path(dir, name);
        if let Some(bytes) = files.read(&path, max_bytes, cancellation).await? {
            return Ok(Some(FoundFile { path, bytes }));
        }
    }
    Ok(None)
}

/// Files of one local absolute package directory.
#[derive(Clone, Debug)]
pub struct LocalFiles {
    root: PathBuf,
    key: String,
}

/// Files of a local package directory; a real path outside it reads as absent.
#[must_use]
pub fn local_files(root: impl Into<PathBuf>, revision: &str) -> LocalFiles {
    let root = root.into();
    LocalFiles {
        key: format!("local:{}@{revision}", root.display()),
        root,
    }
}

impl LocalFiles {
    fn path_for(&self, path: &str) -> Option<PathBuf> {
        if path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
        {
            return None;
        }
        Some(self.root.join(path))
    }
}

#[async_trait]
impl DetailFiles for LocalFiles {
    fn key(&self) -> &str {
        &self.key
    }

    async fn read(
        &self,
        path: &str,
        max_bytes: usize,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        let Some(requested) = self.path_for(path) else {
            return Ok(None);
        };
        let Ok(base) = std::fs::canonicalize(&self.root) else {
            return Ok(None);
        };
        let Ok(resolved) = std::fs::canonicalize(&requested) else {
            return Ok(None);
        };
        if !resolved.starts_with(&base) || resolved == base {
            return Ok(None);
        }
        let Ok(metadata) = std::fs::metadata(&resolved) else {
            return Ok(None);
        };
        if !metadata.is_file() {
            return Ok(None);
        }
        if metadata.len() > max_bytes as u64 {
            return Err(too_large(path, max_bytes));
        }
        let Ok(bytes) = std::fs::read(&resolved) else {
            return Ok(None);
        };
        if bytes.len() > max_bytes {
            return Err(too_large(path, max_bytes));
        }
        Ok(Some(bytes))
    }

    async fn readme(
        &self,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        let directory = if dir.is_empty() {
            self.root.clone()
        } else {
            if dir
                .split('/')
                .any(|segment| segment.is_empty() || segment == "." || segment == "..")
            {
                return Ok(None);
            }
            self.root.join(dir)
        };
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return Ok(None);
        };
        let names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_type()
                    .map(|kind| kind.is_file() || kind.is_symlink())
                    .unwrap_or(false)
            })
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        let Some(name) = readme_name(&names) else {
            return Ok(None);
        };
        let path = join_path(dir, &name);
        Ok(self
            .read(&path, max_bytes, cancellation)
            .await?
            .map(|bytes| FoundFile { path, bytes }))
    }
}

fn too_large(label: &str, max_bytes: usize) -> DetailFailure {
    DetailFailure::new(
        DetailFailureReason::TooLarge,
        format!("{label} exceeds {max_bytes} bytes"),
    )
}

/// Public npm file CDNs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NpmFileSource {
    Jsdelivr,
    Unpkg,
    Npmmirror,
}

impl NpmFileSource {
    /// Parse one configured source name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "jsdelivr" => Some(Self::Jsdelivr),
            "unpkg" => Some(Self::Unpkg),
            "npmmirror" => Some(Self::Npmmirror),
            _ => None,
        }
    }

    /// The configured name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Jsdelivr => "jsdelivr",
            Self::Unpkg => "unpkg",
            Self::Npmmirror => "npmmirror",
        }
    }

    fn url(self, name: &str, version: &str, path: &str) -> String {
        match self {
            Self::Jsdelivr => format!(
                "https://cdn.jsdelivr.net/npm/{name}@{version}/{}",
                encode_path(path)
            ),
            Self::Unpkg => format!("https://unpkg.com/{name}@{version}/{}", encode_path(path)),
            Self::Npmmirror => {
                format!(
                    "https://registry.npmmirror.com/{name}/{version}/files/{}",
                    encode_path(path)
                )
            }
        }
    }
}

/// Order configured CDNs by a caller's preference.
#[must_use]
pub fn npm_file_source_order(
    configured: &[NpmFileSource],
    preferred: &[NpmFileSource],
) -> Vec<NpmFileSource> {
    let mut first: Vec<NpmFileSource> = configured
        .iter()
        .copied()
        .filter(|source| preferred.contains(source))
        .collect();
    first.sort_by_key(|source| {
        preferred
            .iter()
            .position(|candidate| candidate == source)
            .unwrap_or(usize::MAX)
    });
    let mut ordered = first.clone();
    ordered.extend(
        configured
            .iter()
            .copied()
            .filter(|source| !first.contains(source)),
    );
    ordered
}

const ENCODE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Percent-encode each segment of a `/`-separated path.
#[must_use]
pub fn encode_path(path: &str) -> String {
    path.split('/')
        .map(|segment| utf8_percent_encode(segment, ENCODE).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// Percent-encode one URL component, including `/`.
#[must_use]
pub fn encode_component(value: &str) -> String {
    utf8_percent_encode(value, ENCODE).to_string()
}

/// A failed HTTP body read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DetailFetchError {
    /// The server answered this status.
    #[error("HTTP {0}")]
    Status(u16),
    /// The body could not be read.
    #[error("{0}")]
    Network(String),
    /// The body exceeded the caller's bound.
    #[error("body exceeds the byte limit")]
    TooLarge,
    /// The caller cancelled the request.
    #[error("cancelled")]
    Cancelled,
}

/// Bounded HTTP GET results for detail files.
#[async_trait]
pub trait DetailFetcher: Send + Sync {
    /// Fetch one URL within `max_bytes` and `timeout_ms`.
    async fn get(
        &self,
        url: &str,
        max_bytes: usize,
        timeout_ms: u64,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, DetailFetchError>;
}

/// Files of one published npm package version, read from CDNs in order.
pub struct NpmFiles {
    key: String,
    name: String,
    version: String,
    sources: Vec<NpmFileSource>,
    fetcher: Arc<dyn DetailFetcher>,
    timeout_ms: u64,
}

/// Build an npm file source asking `sources` in order.
#[must_use]
pub fn npm_files(
    name: &str,
    version: &str,
    sources: Vec<NpmFileSource>,
    fetcher: Arc<dyn DetailFetcher>,
    timeout_ms: u64,
) -> NpmFiles {
    NpmFiles {
        key: format!("npm:{name}@{version}"),
        name: name.to_owned(),
        version: version.to_owned(),
        sources,
        fetcher,
        timeout_ms,
    }
}

#[async_trait]
impl DetailFiles for NpmFiles {
    fn key(&self) -> &str {
        &self.key
    }

    async fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        let mut failures = Vec::new();
        for source in &self.sources {
            let url = source.url(&self.name, &self.version, path);
            match self
                .fetcher
                .get(&url, max_bytes, self.timeout_ms, cancellation)
                .await
            {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(DetailFetchError::Status(404)) => return Ok(None),
                Err(DetailFetchError::Status(status)) => {
                    failures.push(format!("{url}: HTTP {status}"));
                }
                Err(DetailFetchError::TooLarge) => {
                    return Err(DetailFailure::new(
                        DetailFailureReason::TooLarge,
                        format!("{url} exceeds {max_bytes} bytes"),
                    ));
                }
                Err(DetailFetchError::Cancelled) => {
                    return Err(DetailFailure::new(
                        DetailFailureReason::Network,
                        "cancelled",
                    ));
                }
                Err(DetailFetchError::Network(message)) => failures.push(message),
            }
        }
        Err(DetailFailure::new(
            DetailFailureReason::Network,
            if failures.is_empty() {
                "no npm file source is configured".to_owned()
            } else {
                failures.join("; ")
            },
        ))
    }

    async fn readme(
        &self,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        readme_by_name(self, dir, max_bytes, cancellation, &README_NAMES).await
    }
}

/// The source names of the default npm CDN order.
#[must_use]
pub fn default_npm_sources() -> Vec<NpmFileSource> {
    vec![
        NpmFileSource::Jsdelivr,
        NpmFileSource::Unpkg,
        NpmFileSource::Npmmirror,
    ]
}
