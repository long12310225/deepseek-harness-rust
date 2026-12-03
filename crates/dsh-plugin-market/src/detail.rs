//! Market entry detail documents: the package document, the repository README,
//! cached reads, and images beside a read document.
//!
//! Ports `packages/boot/plugin-market/src/detail.ts`.

use dsh_plugin_detail::{
    DetailFailure, DetailFailureReason, DetailFiles, NpmFileSource, RepositoryFileOptions,
    RepositoryRef, detail_image, join_path, markdown_of, npm_file_source_order, npm_files,
    read_package_document, repository_files,
};
use dsh_plugin_market_index::{MarketPlugin, MarketSource, MarketVersion};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Where a detail document came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginDetailOrigin {
    /// The file a locale `meta.detail` names.
    Locale,
    /// The package README.
    Readme,
    /// The repository README.
    Repository,
}

/// One market entry's detail result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum PluginDetail {
    /// A document and the id its images resolve with.
    Found {
        /// Where the document came from.
        origin: PluginDetailOrigin,
        /// Decoded Markdown.
        markdown: String,
        /// Document id for image requests.
        document: String,
    },
    /// No source provided a document.
    None,
}

/// A repository directory whose README is the last detail source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryLocation {
    /// Lower-case host name, without port.
    pub host: String,
    /// Project path below the host.
    pub project: String,
    /// URL Git fetches from.
    pub url: String,
    /// Package directory inside the repository.
    pub directory: String,
}

impl RepositoryLocation {
    fn reference(&self) -> RepositoryRef {
        RepositoryRef {
            host: self.host.clone(),
            project: self.project.clone(),
            url: self.url.clone(),
        }
    }
}

/// The repository a detail location reads last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepositorySource {
    /// Read `repository` from the package's `package.json`.
    Manifest,
    /// A declared repository and directory.
    Location(RepositoryLocation),
    /// No repository.
    None,
}

/// Where one package's detail sources are.
#[derive(Clone)]
pub struct DetailLocation {
    /// The package's files, when they can be read.
    pub files: Option<Arc<dyn DetailFiles>>,
    /// Package directory inside `files`.
    pub dir: String,
    /// The repository read last.
    pub repository: RepositorySource,
}

/// Settings of one entry's detail sources.
#[derive(Clone)]
pub struct DetailSourceOptions {
    /// Repository single-file API and clone settings.
    pub repository: RepositoryFileOptions,
    /// npm CDN order.
    pub npm_sources: Vec<NpmFileSource>,
    /// CDNs a caller measured as fastest.
    pub preferred_npm_sources: Vec<NpmFileSource>,
}

/// The detail location of one listed version: its Git source, a public npm
/// version on the configured CDNs, or a private registry with only the entry
/// repository left.
#[must_use]
pub fn detail_location(
    plugin: &MarketPlugin,
    version: &MarketVersion,
    options: &DetailSourceOptions,
) -> DetailLocation {
    let mut repository = plugin.repository.as_ref().and_then(|declared| {
        repository_of(&declared.url).map(|repository| RepositoryLocation {
            host: repository.host,
            project: repository.project,
            url: repository.url,
            directory: declared.directory.clone().unwrap_or_default(),
        })
    });
    match &version.source {
        MarketSource::Git { url, commit, path } => {
            let Some(reference) = repository_of(url) else {
                return DetailLocation {
                    files: None,
                    dir: path.clone().unwrap_or_default(),
                    repository: repository
                        .map_or(RepositorySource::None, RepositorySource::Location),
                };
            };
            let dir = path.clone().unwrap_or_default();
            if repository
                .as_ref()
                .is_some_and(|declared| declared.url == reference.url && declared.directory == dir)
            {
                repository = None;
            }
            let files: Arc<dyn DetailFiles> = Arc::new(repository_files(
                reference,
                Some(commit.clone()),
                options.repository.clone(),
            ));
            DetailLocation {
                files: Some(files),
                dir,
                repository: repository.map_or(RepositorySource::None, RepositorySource::Location),
            }
        }
        MarketSource::Npm { registry } => {
            let public = registry.as_deref().is_none_or(|registry| {
                Url::parse(registry).ok().is_some_and(|url| {
                    matches!(
                        url.host_str(),
                        Some("registry.npmjs.org" | "registry.npmmirror.com")
                    )
                })
            });
            if public {
                let sources =
                    npm_file_source_order(&options.npm_sources, &options.preferred_npm_sources);
                let files: Arc<dyn DetailFiles> = Arc::new(npm_files(
                    &plugin.name,
                    &version.version,
                    sources,
                    options.repository.fetcher.clone(),
                    options.repository.timeout_ms,
                ));
                DetailLocation {
                    files: Some(files),
                    dir: String::new(),
                    repository: repository
                        .map_or(RepositorySource::Manifest, RepositorySource::Location),
                }
            } else {
                DetailLocation {
                    files: None,
                    dir: String::new(),
                    repository: repository
                        .map_or(RepositorySource::None, RepositorySource::Location),
                }
            }
        }
    }
}

/// Limits of detail documents and their images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailLimits {
    /// Largest document.
    pub max_document_bytes: usize,
    /// Largest image.
    pub max_image_bytes: usize,
    /// Lifetime of a read result, including a lasting failure.
    pub ttl_ms: u64,
}

/// Wall-clock milliseconds for cache expiry.
pub trait DetailClock: Send + Sync {
    /// Unix milliseconds.
    fn now_ms(&self) -> u64;
}

/// The system clock.
#[derive(Debug, Default)]
pub struct SystemDetailClock;

impl DetailClock for SystemDetailClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis() as u64)
    }
}

struct DetailDocument {
    files: Arc<dyn DetailFiles>,
    path: String,
    used_at: u64,
}

enum CachedRead {
    Value(PluginDetail, u64),
    Failure(DetailFailure, u64),
}

/// Reads and caches detail documents for one service.
pub struct DetailReader {
    limits: DetailLimits,
    repositories: RepositoryFileOptions,
    clock: Arc<dyn DetailClock>,
    results: Mutex<HashMap<String, CachedRead>>,
    locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    documents: Mutex<HashMap<String, DetailDocument>>,
}

impl DetailReader {
    /// Build a reader.
    #[must_use]
    pub fn new(limits: DetailLimits, repositories: RepositoryFileOptions) -> Self {
        Self {
            limits,
            repositories,
            clock: Arc::new(SystemDetailClock),
            results: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
            documents: Mutex::new(HashMap::new()),
        }
    }

    /// Replace the clock, primarily for tests.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn DetailClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Read a package's detail document, reusing results for `ttlMs`.
    ///
    /// # Errors
    ///
    /// A source that should provide a document cannot be read.
    pub async fn read(
        &self,
        location: &DetailLocation,
        languages: &[String],
        refresh: bool,
        cancellation: Option<&CancellationToken>,
    ) -> Result<PluginDetail, DetailFailure> {
        let key = self.key(location, languages);
        if !refresh && let Some(result) = self.cached(&key) {
            return result;
        }
        let lock = self.lock(&key);
        let _guard = lock.lock().await;
        if !refresh && let Some(result) = self.cached(&key) {
            return result;
        }
        let result = self.resolve(location, languages, cancellation).await;
        match &result {
            Ok(value) => self.remember(&key, CachedRead::Value(value.clone(), self.expires_at())),
            Err(error)
                if matches!(
                    error.reason,
                    DetailFailureReason::TooLarge
                        | DetailFailureReason::Denied
                        | DetailFailureReason::Invalid
                ) =>
            {
                self.remember(&key, CachedRead::Failure(error.clone(), self.expires_at()));
            }
            Err(_) => {}
        }
        result
    }

    /// Read an image beside a document.
    ///
    /// # Errors
    ///
    /// The source fails or the image exceeds the image limit.
    pub async fn image(
        &self,
        id: &str,
        authored: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<dsh_plugin_detail::DetailImage>, DetailFailure> {
        let Some(document) = self.use_document(id) else {
            return Ok(None);
        };
        let Some(image) = detail_image(&document.path, authored) else {
            return Ok(None);
        };
        let bytes = document
            .files
            .read(&image.path, self.limits.max_image_bytes, cancellation)
            .await?;
        Ok(bytes.map(|bytes| dsh_plugin_detail::DetailImage {
            bytes,
            media_type: image.media_type,
        }))
    }

    fn cached(&self, key: &str) -> Option<Result<PluginDetail, DetailFailure>> {
        let now = self.clock.now_ms();
        let cached = self
            .results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .map(|cached| match cached {
                CachedRead::Value(value, expires) => (value.clone(), *expires, None),
                CachedRead::Failure(error, expires) => {
                    (PluginDetail::None, *expires, Some(error.clone()))
                }
            })?;
        let (value, expires, failure) = cached;
        if expires <= now {
            return None;
        }
        if let Some(failure) = failure {
            return Some(Err(failure));
        }
        if let PluginDetail::Found { document, .. } = &value {
            self.use_document(document);
        }
        Some(Ok(value))
    }

    fn remember(&self, key: &str, read: CachedRead) {
        let now = self.clock.now_ms();
        let mut results = self.results.lock().unwrap_or_else(PoisonError::into_inner);
        results.retain(|_, cached| match cached {
            CachedRead::Value(_, expires) | CachedRead::Failure(_, expires) => *expires > now,
        });
        results.insert(key.to_owned(), read);
    }

    fn expires_at(&self) -> u64 {
        self.clock.now_ms() + self.limits.ttl_ms
    }

    fn lock(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        locks
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    fn use_document(&self, id: &str) -> Option<DetailDocument> {
        let now = self.clock.now_ms();
        let mut documents = self
            .documents
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        documents.retain(|_, document| now.saturating_sub(document.used_at) <= self.limits.ttl_ms);
        let document = documents.get(id)?;
        let path = document.path.clone();
        let files = Arc::clone(&document.files);
        if let Some(document) = documents.get_mut(id) {
            document.used_at = now;
        }
        Some(DetailDocument {
            files,
            path,
            used_at: now,
        })
    }

    async fn resolve(
        &self,
        location: &DetailLocation,
        languages: &[String],
        cancellation: Option<&CancellationToken>,
    ) -> Result<PluginDetail, DetailFailure> {
        let mut repository = match &location.repository {
            RepositorySource::Location(repository) => Some(repository.clone()),
            _ => None,
        };
        if let Some(files) = &location.files {
            if let Some(document) = read_package_document(
                files.as_ref(),
                &location.dir,
                languages,
                self.limits.max_document_bytes,
                cancellation,
            )
            .await?
            {
                let origin = match document.origin {
                    dsh_plugin_detail::PackageDocumentOrigin::Locale => PluginDetailOrigin::Locale,
                    dsh_plugin_detail::PackageDocumentOrigin::Readme => PluginDetailOrigin::Readme,
                };
                return self.found(origin, Arc::clone(files), document.path, document.markdown);
            }
            if matches!(location.repository, RepositorySource::Manifest) {
                repository = manifest_repository_of(
                    files.as_ref(),
                    &location.dir,
                    self.limits.max_document_bytes,
                    cancellation,
                )
                .await?;
            }
        }
        let Some(repository) = repository else {
            return Ok(PluginDetail::None);
        };
        let source: Arc<dyn DetailFiles> = Arc::new(repository_files(
            repository.reference(),
            None,
            self.repositories.clone(),
        ));
        let Some(readme) = source
            .readme(
                &repository.directory,
                self.limits.max_document_bytes,
                cancellation,
            )
            .await?
        else {
            return Ok(PluginDetail::None);
        };
        self.found(
            PluginDetailOrigin::Repository,
            source,
            readme.path,
            markdown_of(&readme.bytes),
        )
    }

    fn found(
        &self,
        origin: PluginDetailOrigin,
        files: Arc<dyn DetailFiles>,
        path: String,
        markdown: String,
    ) -> Result<PluginDetail, DetailFailure> {
        let digest: String = Sha256::digest(format!("{}\0{path}", files.key()).as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let id = digest[..32].to_owned();
        let now = self.clock.now_ms();
        self.documents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id.clone(),
                DetailDocument {
                    files,
                    path,
                    used_at: now,
                },
            );
        let _ = self.use_document(&id);
        Ok(PluginDetail::Found {
            origin,
            markdown,
            document: id,
        })
    }

    fn key(&self, location: &DetailLocation, languages: &[String]) -> String {
        let files = location.files.as_ref().map_or("", |files| files.key());
        let repository = match &location.repository {
            RepositorySource::Manifest => "manifest".to_owned(),
            RepositorySource::None => String::new(),
            RepositorySource::Location(repository) => {
                format!("{}:{}", repository.url, repository.directory)
            }
        };
        format!(
            "{files}\u{0}{}\u{0}{repository}\u{0}{}",
            location.dir,
            languages.join(",")
        )
    }
}

async fn manifest_repository_of(
    files: &dyn DetailFiles,
    dir: &str,
    max_bytes: usize,
    cancellation: Option<&CancellationToken>,
) -> Result<Option<RepositoryLocation>, DetailFailure> {
    let Some(bytes) = files
        .read(&join_path(dir, "package.json"), max_bytes, cancellation)
        .await?
    else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    Ok(manifest_repository(value.get("repository")))
}

/// The repository a URL or shorthand names.
#[must_use]
pub fn repository_of(url: &str) -> Option<RepositoryRef> {
    let declared = url.split('#').next().unwrap_or(url);
    let lower = declared.to_ascii_lowercase();
    for (prefix, host) in [
        ("github:", "github.com"),
        ("gitlab:", "gitlab.com"),
        ("bitbucket:", "bitbucket.org"),
        ("gist:", "gist.github.com"),
    ] {
        if lower.starts_with(prefix) {
            if prefix == "gist:" {
                return None;
            }
            let project = declared[prefix.len()..].trim_matches('/');
            if project.split('/').count() < 2 {
                return None;
            }
            return Some(RepositoryRef {
                host: host.to_owned(),
                project: project.trim_end_matches(".git").to_owned(),
                url: format!("https://{host}/{}.git", project.trim_end_matches(".git")),
            });
        }
    }
    if let Some(rest) = declared.strip_prefix("git@")
        && let Some((host, project)) = rest.split_once(':')
    {
        let project = project.trim_start_matches('/').trim_end_matches(".git");
        if project.split('/').count() < 2 {
            return None;
        }
        let host = host.to_ascii_lowercase();
        return Some(RepositoryRef {
            host: host.clone(),
            project: project.to_owned(),
            url: format!("https://{host}/{project}.git"),
        });
    }
    let address = declared.strip_prefix("git+").unwrap_or(declared);
    let parsed = Url::parse(address).ok()?;
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed
            .password()
            .is_some_and(|password| !password.is_empty())
    {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = parsed
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let project_segments: Vec<&str> = if host == "github.com" {
        segments.iter().take(2).copied().collect()
    } else {
        let end = segments
            .iter()
            .position(|segment| *segment == "-")
            .unwrap_or(segments.len());
        segments[..end].to_vec()
    };
    if project_segments.len() < 2 {
        return None;
    }
    let project = project_segments
        .join("/")
        .trim_end_matches(".git")
        .to_owned();
    let port = parsed
        .port()
        .map_or_else(String::new, |port| format!(":{port}"));
    Some(RepositoryRef {
        host: host.clone(),
        project: project.clone(),
        url: format!("{}://{host}{port}/{project}.git", parsed.scheme()),
    })
}

/// Parse a manifest `repository` into the repository and README directory.
#[must_use]
pub fn manifest_repository(value: Option<&Value>) -> Option<RepositoryLocation> {
    let (declared, directory) = match value? {
        Value::String(declared) => (declared.as_str(), String::new()),
        Value::Object(object) => {
            let declared = object.get("url")?.as_str()?;
            let directory = object
                .get("directory")
                .and_then(Value::as_str)
                .and_then(normalized_directory)
                .unwrap_or_default();
            (declared, directory)
        }
        _ => return None,
    };
    let repository = repository_of(declared)?;
    Some(RepositoryLocation {
        host: repository.host,
        project: repository.project,
        url: repository.url,
        directory,
    })
}

fn normalized_directory(directory: &str) -> Option<String> {
    let normalized = directory.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in normalized.split('/') {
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
