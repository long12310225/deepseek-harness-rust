//! Repository files for plugin detail documents through GitHub or GitLab
//! single-file APIs, with a cached partial clone as the fallback.
//!
//! Ports `packages/boot/plugin-market/src/detail-files.ts`.

use crate::files::{
    DetailFailure, DetailFailureReason, DetailFetchError, DetailFetcher, DetailFiles, FoundFile,
    README_NAMES, encode_component, encode_path, join_path,
};
use async_trait::async_trait;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use url::Url;

/// A repository as single-file APIs and Git address it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryRef {
    /// Lower-case host name, without port.
    pub host: String,
    /// Project path below the host, without `.git`.
    pub project: String,
    /// URL Git fetches from.
    pub url: String,
}

/// Which single-file API a host offers anonymously.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileApi {
    GitHub,
    GitLab,
}

/// Settings of repository sources and their clone fallback.
#[derive(Clone)]
pub struct RepositoryFileOptions {
    /// Lower-case hosts serving the GitLab repository files API.
    pub gitlab_hosts: Vec<String>,
    /// Bounded HTTP reads.
    pub fetcher: Arc<dyn DetailFetcher>,
    /// Deadline for one HTTP read.
    pub timeout_ms: u64,
    /// The clone cache's reads.
    pub cache: Arc<dyn RepositoryCache>,
}

/// A cached partial clone and its anonymity check.
#[async_trait]
pub trait RepositoryCache: Send + Sync {
    /// Whether the repository serves anonymous smart HTTP.
    async fn is_public(&self, url: &str) -> Result<bool, DetailFailure>;
    /// Read one file from the clone.
    async fn read(
        &self,
        url: &str,
        commit: Option<&str>,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure>;
    /// Read the README of a directory from the clone.
    async fn readme(
        &self,
        url: &str,
        commit: Option<&str>,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure>;
}

/// Files of one repository at a commit, or at its default branch.
pub struct RepositoryFiles {
    key: String,
    repository: RepositoryRef,
    commit: Option<String>,
    api: Option<FileApi>,
    options: RepositoryFileOptions,
}

/// Build the files of one repository at a commit (or the default branch).
#[must_use]
pub fn repository_files(
    repository: RepositoryRef,
    commit: Option<String>,
    options: RepositoryFileOptions,
) -> RepositoryFiles {
    let api = if repository.host == "github.com" {
        Some(FileApi::GitHub)
    } else if options
        .gitlab_hosts
        .iter()
        .any(|host| host == &repository.host)
    {
        Some(FileApi::GitLab)
    } else {
        None
    };
    let reference = commit.clone().unwrap_or_else(|| "HEAD".to_owned());
    RepositoryFiles {
        key: format!("git:{}#{reference}", repository.url),
        repository,
        commit,
        api,
        options,
    }
}

fn api_url(api: FileApi, repository: &RepositoryRef, reference: &str, path: &str) -> String {
    match api {
        FileApi::GitHub => format!(
            "https://raw.githubusercontent.com/{}/{}/{}",
            repository.project,
            encode_component(reference),
            encode_path(path)
        ),
        FileApi::GitLab => {
            let origin = Url::parse(&repository.url).map_or_else(
                |_| repository.url.clone(),
                |url| {
                    let port = url
                        .port()
                        .map_or_else(String::new, |port| format!(":{port}"));
                    format!(
                        "{}://{}{}",
                        url.scheme(),
                        url.host_str().unwrap_or_default(),
                        port
                    )
                },
            );
            format!(
                "{origin}/api/v4/projects/{}/repository/files/{}/raw?ref={}",
                encode_component(&repository.project),
                encode_component(path),
                encode_component(reference)
            )
        }
    }
}

fn network(message: impl Into<String>) -> DetailFailure {
    DetailFailure::new(DetailFailureReason::Network, message)
}

fn too_large(url: &str, max_bytes: usize) -> DetailFailure {
    DetailFailure::new(
        DetailFailureReason::TooLarge,
        format!("{url} exceeds {max_bytes} bytes"),
    )
}

impl RepositoryFiles {
    fn reference(&self) -> &str {
        self.commit.as_deref().unwrap_or("HEAD")
    }

    async fn api_read(
        &self,
        api: FileApi,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        let url = api_url(api, &self.repository, self.reference(), path);
        let body = self
            .options
            .fetcher
            .get(&url, max_bytes, self.options.timeout_ms, cancellation)
            .await;
        match body {
            Ok(bytes) => Ok(Some(bytes)),
            Err(DetailFetchError::Status(404 | 401 | 403)) => Ok(None),
            Err(DetailFetchError::Status(status)) => Err(network(format!(
                "{}: {} answered HTTP {status}",
                self.repository.url, path
            ))),
            Err(DetailFetchError::Network(message)) => Err(network(message)),
            Err(DetailFetchError::TooLarge) => Err(too_large(&url, max_bytes)),
            Err(DetailFetchError::Cancelled) => Err(network("cancelled")),
        }
    }

    async fn readme_by_api(
        &self,
        api: FileApi,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
        names: &[&str],
    ) -> Result<Option<FoundFile>, DetailFailure> {
        for name in names {
            let path = join_path(dir, name);
            if let Some(bytes) = self.api_read(api, &path, max_bytes, cancellation).await? {
                return Ok(Some(FoundFile { path, bytes }));
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl DetailFiles for RepositoryFiles {
    fn key(&self) -> &str {
        &self.key
    }

    async fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        if let Some(api) = self.api
            && let Some(bytes) = self.api_read(api, path, max_bytes, cancellation).await?
        {
            return Ok(Some(bytes));
        }
        if self.api.is_some() && self.options.cache.is_public(&self.repository.url).await? {
            return Ok(None);
        }
        self.options
            .cache
            .read(
                &self.repository.url,
                self.commit.as_deref(),
                path,
                max_bytes,
                cancellation,
            )
            .await
    }

    async fn readme(
        &self,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        if let Some(api) = self.api {
            if let Some(found) = self
                .readme_by_api(api, dir, max_bytes, cancellation, &README_NAMES[..1])
                .await?
            {
                return Ok(Some(found));
            }
            if self.options.cache.is_public(&self.repository.url).await? {
                return self
                    .readme_by_api(api, dir, max_bytes, cancellation, &README_NAMES[1..])
                    .await;
            }
        }
        self.options
            .cache
            .readme(
                &self.repository.url,
                self.commit.as_deref(),
                dir,
                max_bytes,
                cancellation,
            )
            .await
    }
}
