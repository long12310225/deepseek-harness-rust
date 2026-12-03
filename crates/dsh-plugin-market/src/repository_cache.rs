//! Cached bare partial clones for Git market indexes and plugin detail
//! documents.
//!
//! Ports `packages/boot/plugin-market/src/repository-cache.ts`. Each repository
//! is a bare repository fetched with depth 1 and without file contents; Git
//! downloads a blob only when it is read. No working tree is created, so no
//! checkout filter, hook, LFS download, or symbolic link takes effect. A read
//! that fails (except for a file over its own limit) deletes the repository.
//!
//! Deviations are documented in `HANDOFF.md`: the per-repository lock is
//! process-local instead of a cross-process file lock, and a local Git command
//! failure is reported as a [`DetailFailure`] because the port's cache seam has
//! no separate internal-error branch.

use async_trait::async_trait;
use dsh_plugin_detail::{
    DetailFailure, DetailFailureReason, FoundFile, RepositoryCache, readme_name,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use url::Url;

/// A Git command ran out of its byte budget.
const STDERR_TAIL_BYTES: u64 = 1024 * 1024;
/// Prefix of staging directories an initialization in progress owns.
const STAGING_PREFIX: &str = ".init-";
/// Milliseconds a killed Git child gets to settle after termination.
const KILL_GRACE_MS: u64 = 2_000;

/// Limits, location, and transports of the clone cache.
#[derive(Clone, Debug)]
pub struct GitRepositoryCacheOptions {
    /// Directory holding bare repositories keyed by repository URL and policy.
    pub dir: PathBuf,
    /// Largest amount one command adds to a repository.
    pub max_repository_bytes: u64,
    /// Largest total size; least recently used repositories are deleted.
    pub max_cache_bytes: u64,
    /// Deadline of one Git command and of one anonymous accessibility check.
    pub timeout_ms: u64,
    /// How long a detail repository's default-branch commit and anonymous
    /// accessibility are reused.
    pub ttl_ms: u64,
    /// Transports allowed for detail reads; index reads allow HTTPS and SSH.
    pub transports: Vec<String>,
    /// Interval between size checks of a repository while Git fetches.
    pub size_poll_ms: u64,
    /// Disposal of the owning service.
    pub lifetime: CancellationToken,
    /// Git executable; `git` from `PATH` by default.
    pub git_executable: PathBuf,
    /// Extra environment entries for every Git command, after the default
    /// scrub; a caller uses this to pin Git configuration in tests.
    pub env: BTreeMap<String, String>,
}

impl GitRepositoryCacheOptions {
    /// Options for one cache directory with the oracle's default limits.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            max_repository_bytes: 64 * 1024 * 1024,
            max_cache_bytes: 512 * 1024 * 1024,
            timeout_ms: 30_000,
            ttl_ms: 60_000,
            transports: vec!["https".to_owned(), "ssh".to_owned()],
            size_poll_ms: 50,
            lifetime: CancellationToken::new(),
            git_executable: PathBuf::from("git"),
            env: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Detail,
    Index,
}

impl Policy {
    fn cache_key(self, url: &str) -> String {
        match self {
            Self::Detail => url.to_owned(),
            Self::Index => format!("index\0{url}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GitRef {
    Head,
    Branch(String),
    Commit(String),
}

struct GitResult {
    stdout: Vec<u8>,
    failed: bool,
    overflowed: bool,
    diagnostic: String,
}

enum Stop {
    Cancelled,
    TimedOut,
    Exited(std::io::Result<std::process::ExitStatus>),
}

#[derive(Debug, thiserror::Error)]
enum OperationError {
    #[error(transparent)]
    Detail(#[from] DetailFailure),
    #[error(transparent)]
    FileTooLarge(DetailFailure),
}

impl OperationError {
    fn into_detail(self) -> DetailFailure {
        match self {
            Self::Detail(failure) | Self::FileTooLarge(failure) => failure,
        }
    }

    fn keeps_repository(&self) -> bool {
        matches!(self, Self::FileTooLarge(_))
    }
}

/// Bare partial clones of index and detail repositories under one size budget.
pub struct GitRepositoryCache {
    options: GitRepositoryCacheOptions,
    locks: Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>,
    heads: Mutex<HashMap<String, (String, Instant)>>,
    visibility: Mutex<HashMap<String, (bool, Instant)>>,
    checks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    git_starts: AtomicBool,
    staging: AtomicU64,
    client: reqwest::Client,
}

impl std::fmt::Debug for GitRepositoryCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GitRepositoryCache")
            .field("dir", &self.options.dir)
            .finish_non_exhaustive()
    }
}

impl GitRepositoryCache {
    /// Build a cache and its redirect-refusing HTTP client.
    ///
    /// # Errors
    ///
    /// The HTTP client could not be constructed.
    pub fn new(options: GitRepositoryCacheOptions) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            options,
            locks: Mutex::new(HashMap::new()),
            heads: Mutex::new(HashMap::new()),
            visibility: Mutex::new(HashMap::new()),
            checks: Mutex::new(HashMap::new()),
            git_starts: AtomicBool::new(false),
            staging: AtomicU64::new(0),
            client,
        })
    }

    /// Wait for queued operations to settle. Operations run inline under their
    /// repository lock, so this is the identity.
    pub async fn settled(&self) {}

    /// Read an index file from a clone isolated from detail reads. A branch or
    /// remote HEAD is fetched on every call; a 40-character lower-case commit
    /// id is preserved.
    ///
    /// # Errors
    ///
    /// A [`DetailFailure`] when Git cannot fetch the commit, the repository
    /// grows past its limit, or the file exceeds `max_bytes`.
    pub async fn read_index(
        &self,
        url: &str,
        reference: Option<&str>,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        let target = match reference {
            None => GitRef::Head,
            Some(value) if is_commit_id(value) => GitRef::Commit(value.to_owned()),
            Some(value) => GitRef::Branch(value.to_owned()),
        };
        self.read_file(url, Policy::Index, target, path, max_bytes, cancellation)
            .await
    }

    fn lock_for(&self, dir: &Path) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(
            locks
                .entry(dir.to_path_buf())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn directory(&self, url: &str, policy: Policy) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(policy.cache_key(url).as_bytes());
        let digest = hasher.finalize();
        let name = digest
            .iter()
            .take(12)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        self.options.dir.join(name)
    }

    async fn read_file(
        &self,
        url: &str,
        policy: Policy,
        target: GitRef,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        let dir = self.directory(url, policy);
        let lock_dir = dir.clone();
        let token = merge_tokens(cancellation, Some(&self.options.lifetime));
        let inner = token.clone();
        self.locked(&lock_dir, token, || async move {
            let repository = CachedRepository { dir, url, policy };
            let commit = self.commit(&repository, &target, &inner).await?;
            let files = self.files(&repository, &commit, Some(path), &inner).await?;
            let Some(blob) = files.get(path) else {
                return Ok(None);
            };
            let bytes = self
                .blob(&repository, blob, path, max_bytes, &inner)
                .await?;
            Ok(Some(bytes))
        })
        .await
    }

    async fn locked<T, F, Fut>(
        &self,
        dir: &Path,
        token: CancellationToken,
        operation: F,
    ) -> Result<T, DetailFailure>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, OperationError>>,
    {
        let lock = self.lock_for(dir);
        let guard = tokio::select! {
            biased;
            () = token.cancelled() => {
                return Err(network("cancelled"));
            }
            guard = lock.lock() => guard,
        };
        let result = operation().await;
        drop(guard);
        if let Err(error) = &result
            && !error.keeps_repository()
        {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
        result.map_err(OperationError::into_detail)
    }

    async fn commit(
        &self,
        repository: &CachedRepository<'_>,
        target: &GitRef,
        token: &CancellationToken,
    ) -> Result<String, OperationError> {
        tokio::fs::create_dir_all(&self.options.dir)
            .await
            .map_err(local_io)?;
        if !self.git_starts.load(Ordering::SeqCst) {
            let result = self
                .run_git(
                    &self.options.dir,
                    &[String::from("--version")],
                    token,
                    None,
                    1024,
                    Policy::Detail,
                )
                .await;
            match result {
                Ok(result) if !result.failed => {
                    self.git_starts.store(true, Ordering::SeqCst);
                }
                Ok(result) => {
                    return Err(DetailFailure::new(
                        DetailFailureReason::GitUnavailable,
                        format!("git --version: {}", result.diagnostic),
                    )
                    .into());
                }
                Err(message) => {
                    return Err(DetailFailure::new(
                        DetailFailureReason::GitUnavailable,
                        format!("git --version: {message}"),
                    )
                    .into());
                }
            }
        }
        self.ensure_repository(repository, token).await?;
        touch_dir(&repository.dir);
        let detail_head = repository.policy == Policy::Detail && matches!(target, GitRef::Head);
        let cached_head = if detail_head {
            self.heads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(repository.url)
                .filter(|(_, expires)| *expires > Instant::now())
                .map(|(value, _)| value.clone())
        } else {
            None
        };
        let known = match target {
            GitRef::Commit(id) => Some(id.clone()),
            _ => cached_head,
        };
        if let Some(known) = known {
            let result = self
                .run_git(
                    &repository.dir,
                    &strings(&[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/dsh/{known}"),
                    ]),
                    token,
                    None,
                    self.options.max_repository_bytes,
                    repository.policy,
                )
                .await
                .map_err(local_error)?;
            if !result.failed {
                return Ok(known);
            }
        }
        let fetch_target = match target {
            GitRef::Branch(name) => format!("refs/heads/{name}"),
            GitRef::Commit(id) => id.clone(),
            GitRef::Head => String::from("HEAD"),
        };
        self.fetch(repository, &fetch_target, token).await?;
        let fetched = if let GitRef::Commit(id) = target {
            id.clone()
        } else {
            self.run(
                repository,
                &strings(&["rev-parse", "FETCH_HEAD"]),
                token,
                self.options.max_repository_bytes,
            )
            .await?
            .stdout
            .into_iter()
            .map(char::from)
            .collect::<String>()
            .trim()
            .to_owned()
        };
        self.run(
            repository,
            &strings(&["update-ref", &format!("refs/dsh/{fetched}"), &fetched]),
            token,
            self.options.max_repository_bytes,
        )
        .await?;
        if detail_head {
            self.heads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    repository.url.to_owned(),
                    (
                        fetched.clone(),
                        Instant::now() + Duration::from_millis(self.options.ttl_ms),
                    ),
                );
        }
        Ok(fetched)
    }

    async fn ensure_repository(
        &self,
        repository: &CachedRepository<'_>,
        token: &CancellationToken,
    ) -> Result<(), OperationError> {
        if tokio::fs::metadata(&repository.dir).await.is_ok() {
            return Ok(());
        }
        tokio::fs::create_dir_all(&self.options.dir)
            .await
            .map_err(local_io)?;
        let staging = self.staging_path();
        tokio::fs::create_dir_all(&staging)
            .await
            .map_err(local_io)?;
        let initialize = async {
            self.run_git(
                &staging,
                &strings(&["init", "--quiet", "--bare", "--template="]),
                token,
                None,
                self.options.max_repository_bytes,
                repository.policy,
            )
            .await
            .map_err(local_error)?;
            for (key, value) in [
                ("remote.origin.url", repository.url),
                ("remote.origin.promisor", "true"),
                ("remote.origin.partialclonefilter", "blob:none"),
            ] {
                self.run_at(
                    &staging,
                    &strings(&["config", key, value]),
                    token,
                    repository.policy,
                )
                .await?;
            }
            Ok::<(), DetailFailure>(())
        }
        .await;
        if let Err(error) = initialize {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(error.into());
        }
        match tokio::fs::rename(&staging, &repository.dir).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                Ok(())
            }
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                Err(local_io(error).into())
            }
        }
    }

    fn staging_path(&self) -> PathBuf {
        let counter = self.staging.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        self.options.dir.join(format!(
            "{STAGING_PREFIX}{}-{counter}-{nanos}",
            std::process::id()
        ))
    }

    async fn fetch(
        &self,
        repository: &CachedRepository<'_>,
        target: &str,
        token: &CancellationToken,
    ) -> Result<(), OperationError> {
        let args = strings(&[
            "fetch",
            "--quiet",
            "--depth",
            "1",
            "--filter=blob:none",
            "--no-tags",
            "--",
            "origin",
            target,
        ]);
        let remote = self
            .run(
                repository,
                &strings(&["config", "remote.origin.url"]),
                token,
                64 * 1024,
            )
            .await?
            .stdout;
        let remote = String::from_utf8_lossy(&remote).trim().to_owned();
        let first = self
            .watched(
                repository,
                &remote,
                &args,
                token,
                &format!("{remote}: git fetch"),
                None,
            )
            .await;
        match first {
            Ok(_) => {}
            Err(error)
                if repository.policy == Policy::Detail
                    && error.reason == DetailFailureReason::Denied =>
            {
                let Some(ssh) = ssh_url_of(&remote) else {
                    return Err(error.into());
                };
                self.run(
                    repository,
                    &strings(&["config", "remote.origin.url", &ssh]),
                    token,
                    64 * 1024,
                )
                .await?;
                match self
                    .watched(
                        repository,
                        &ssh,
                        &args,
                        token,
                        &format!("{ssh}: git fetch"),
                        None,
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(ssh_error) => {
                        if ssh_error.reason != DetailFailureReason::TooLarge {
                            let reason = if ssh_error.reason == DetailFailureReason::Network {
                                DetailFailureReason::Network
                            } else {
                                DetailFailureReason::Denied
                            };
                            return Err(DetailFailure::new(
                                reason,
                                format!("{}\n{}", error.message, ssh_error.message),
                            )
                            .into());
                        }
                        return Err(ssh_error.into());
                    }
                }
            }
            Err(error) => return Err(error.into()),
        }
        self.evict(&repository.dir).await;
        Ok(())
    }

    async fn watched(
        &self,
        repository: &CachedRepository<'_>,
        url: &str,
        args: &[String],
        token: &CancellationToken,
        label: &str,
        max_bytes: Option<usize>,
    ) -> Result<GitResult, DetailFailure> {
        let limit = self.options.max_repository_bytes;
        let before = dir_size(&repository.dir);
        let oversized = Arc::new(AtomicBool::new(false));
        let stop = CancellationToken::new();
        let poller = {
            let dir = repository.dir.clone();
            let oversized = Arc::clone(&oversized);
            let stop = stop.clone();
            let interval = Duration::from_millis(self.options.size_poll_ms.max(1));
            Some(tokio::spawn(async move {
                let mut ticker = tokio::time::interval(interval);
                loop {
                    ticker.tick().await;
                    if dir_size(&dir).saturating_sub(before) > limit {
                        oversized.store(true, Ordering::SeqCst);
                        stop.cancel();
                        break;
                    }
                }
            }))
        };
        let merged = merge_tokens(Some(token), Some(&stop));
        let result = self
            .run_git(
                &repository.dir,
                args,
                &merged,
                None,
                max_bytes.map_or(limit, |bytes| bytes as u64),
                repository.policy,
            )
            .await;
        if let Some(poller) = poller {
            poller.abort();
        }
        let result = result.map_err(|message| network(format!("{label}: {message}")))?;
        if oversized.load(Ordering::SeqCst)
            || (!result.failed && dir_size(&repository.dir).saturating_sub(before) > limit)
        {
            return Err(DetailFailure::new(
                DetailFailureReason::TooLarge,
                format!("{url}: one fetch adds more than {limit} bytes"),
            ));
        }
        if result.failed && !result.overflowed {
            return Err(remote_failure_of(&result, label));
        }
        Ok(result)
    }

    async fn evict(&self, kept: &Path) {
        let now = std::time::SystemTime::now();
        let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
        let Ok(mut reader) = tokio::fs::read_dir(&self.options.dir).await else {
            return;
        };
        while let Ok(Some(entry)) = reader.next_entry().await {
            let path = entry.path();
            let Ok(metadata) = entry.metadata().await else {
                continue;
            };
            let used = metadata
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(STAGING_PREFIX)
            {
                if now.duration_since(used).unwrap_or_default()
                    > Duration::from_millis(self.options.timeout_ms)
                {
                    let _ = tokio::fs::remove_dir_all(&path).await;
                }
                continue;
            }
            if !metadata.is_dir() {
                continue;
            }
            let size = dir_size(&path);
            entries.push((path, size, used));
        }
        let mut total: u64 = entries.iter().map(|(_, size, _)| *size).sum();
        entries.sort_by(|left, right| {
            let left_kept = left.0 == kept;
            let right_kept = right.0 == kept;
            left_kept
                .cmp(&right_kept)
                .then_with(|| left.2.cmp(&right.2))
        });
        for (path, size, _) in entries {
            if total <= self.options.max_cache_bytes {
                break;
            }
            let lock = self.lock_for(&path);
            let Ok(guard) = lock.try_lock() else {
                continue;
            };
            if tokio::fs::remove_dir_all(&path).await.is_ok() {
                total = total.saturating_sub(size);
            }
            drop(guard);
        }
    }

    async fn files(
        &self,
        repository: &CachedRepository<'_>,
        commit: &str,
        path: Option<&str>,
        token: &CancellationToken,
    ) -> Result<HashMap<String, String>, OperationError> {
        let mut args = strings(&["ls-tree", "-z", commit]);
        if let Some(path) = path {
            args.push(String::from("--"));
            args.push(path.to_owned());
        }
        let listing = self
            .run(repository, &args, token, self.options.max_repository_bytes)
            .await?
            .stdout;
        let mut files = HashMap::new();
        for entry in listing.split(|byte| *byte == 0) {
            let text = String::from_utf8_lossy(entry);
            let Some((meta, name)) = text.split_once('\t') else {
                continue;
            };
            let fields: Vec<&str> = meta.split(' ').collect();
            let [mode, kind, hash] = fields.as_slice() else {
                continue;
            };
            if (*mode == "100644" || *mode == "100755") && *kind == "blob" && is_hash(hash) {
                files.insert(name.to_owned(), (*hash).to_owned());
            }
        }
        Ok(files)
    }

    async fn blob(
        &self,
        repository: &CachedRepository<'_>,
        blob: &str,
        path: &str,
        max_bytes: usize,
        token: &CancellationToken,
    ) -> Result<Vec<u8>, OperationError> {
        let result = self
            .watched(
                repository,
                repository.url,
                &strings(&["cat-file", "blob", blob]),
                token,
                &format!("git cat-file {path}"),
                Some(max_bytes),
            )
            .await?;
        if result.overflowed {
            return Err(OperationError::FileTooLarge(DetailFailure::new(
                DetailFailureReason::TooLarge,
                format!("{path} exceeds {max_bytes} bytes"),
            )));
        }
        if result.failed {
            return Err(OperationError::Detail(remote_failure_of(
                &result,
                &format!("git cat-file {path}"),
            )));
        }
        self.evict(&repository.dir).await;
        Ok(result.stdout)
    }

    async fn run(
        &self,
        repository: &CachedRepository<'_>,
        args: &[String],
        token: &CancellationToken,
        max_bytes: u64,
    ) -> Result<GitResult, OperationError> {
        let result = self
            .run_git(
                &repository.dir,
                args,
                token,
                None,
                max_bytes,
                repository.policy,
            )
            .await
            .map_err(local_error)?;
        if result.failed || result.overflowed {
            return Err(local_error(format!(
                "git {}: {}",
                args.first().map_or("", String::as_str),
                result.diagnostic
            ))
            .into());
        }
        Ok(result)
    }

    async fn run_at(
        &self,
        dir: &Path,
        args: &[String],
        token: &CancellationToken,
        policy: Policy,
    ) -> Result<(), DetailFailure> {
        let result = self
            .run_git(
                dir,
                args,
                token,
                None,
                self.options.max_repository_bytes,
                policy,
            )
            .await
            .map_err(local_error)?;
        if result.failed {
            return Err(local_error(format!(
                "git {}: {}",
                args.first().map_or("", String::as_str),
                result.diagnostic
            )));
        }
        Ok(())
    }

    async fn run_git(
        &self,
        dir: &Path,
        args: &[String],
        token: &CancellationToken,
        stop: Option<&CancellationToken>,
        stdout_cap: u64,
        policy: Policy,
    ) -> Result<GitResult, String> {
        let mut command = Command::new(&self.options.git_executable);
        for setting in self.safety_settings(policy) {
            command.arg("-c").arg(setting);
        }
        command.args(args);
        command.current_dir(dir);
        command.stdin(std::process::Stdio::null());
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::piped());
        command.kill_on_drop(true);
        command.env_clear();
        for (key, value) in git_environment(policy, &self.options.env) {
            command.env(key, value);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }
        let mut child = command.spawn().map_err(|error| {
            format!(
                "{} failed to start: {error}",
                self.options.git_executable.display()
            )
        })?;
        let pid = child.id();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "git stdout was not captured".to_owned())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "git stderr was not captured".to_owned())?;
        let stdout_task = tokio::spawn(read_capped(stdout, stdout_cap));
        let stderr_task = tokio::spawn(read_capped(stderr, STDERR_TAIL_BYTES));
        let deadline = Duration::from_millis(self.options.timeout_ms);
        let operation = async {
            tokio::select! {
                biased;
                () = token.cancelled() => Stop::Cancelled,
                () = async {
                    match stop {
                        Some(stop) => stop.cancelled().await,
                        None => std::future::pending().await,
                    }
                } => Stop::Cancelled,
                () = tokio::time::sleep(deadline) => Stop::TimedOut,
                status = child.wait() => Stop::Exited(status),
            }
        };
        let stop_reason = operation.await;
        let (status, timed_out) = match stop_reason {
            Stop::Exited(Ok(status)) => (Some(status), false),
            Stop::Exited(Err(error)) => {
                if let Some(pid) = pid {
                    let _ = kill_tree(pid);
                }
                return Err(format!("git wait failed: {error}"));
            }
            Stop::Cancelled | Stop::TimedOut => {
                if let Some(pid) = pid {
                    let _ = kill_tree(pid);
                }
                let status =
                    tokio::time::timeout(Duration::from_millis(KILL_GRACE_MS), child.wait())
                        .await
                        .ok()
                        .and_then(Result::ok);
                (status, matches!(stop_reason, Stop::TimedOut))
            }
        };
        let (stdout, overflowed) = stdout_task.await.unwrap_or_default();
        let (stderr, _) = stderr_task.await.unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr).trim().to_owned();
        let failed = status.is_none_or(|status| !status.success());
        let diagnostic = if timed_out {
            format!("timed out after {}ms", self.options.timeout_ms)
        } else if let Some(status) = status {
            let summary = status.code().map_or_else(
                || String::from("Command was terminated"),
                |code| format!("Command failed with exit code {code}"),
            );
            if stderr.is_empty() {
                summary
            } else {
                format!("{summary}\n{stderr}")
            }
        } else {
            stderr
        };
        Ok(GitResult {
            stdout,
            failed,
            overflowed,
            diagnostic,
        })
    }

    fn safety_settings(&self, policy: Policy) -> Vec<String> {
        let mut settings = vec![
            "core.askPass=".to_owned(),
            "core.hooksPath=/dev/null".to_owned(),
            "core.fsmonitor=false".to_owned(),
            "submodule.recurse=false".to_owned(),
            "gc.auto=0".to_owned(),
            "maintenance.auto=false".to_owned(),
            "protocol.allow=never".to_owned(),
        ];
        for transport in &self.options.transports {
            settings.push(format!("protocol.{transport}.allow=always"));
        }
        if policy == Policy::Index {
            settings.push("http.followRedirects=false".to_owned());
        }
        settings
    }
}

struct CachedRepository<'a> {
    dir: PathBuf,
    url: &'a str,
    policy: Policy,
}

#[async_trait]
impl RepositoryCache for GitRepositoryCache {
    async fn is_public(&self, url: &str) -> Result<bool, DetailFailure> {
        if let Some((value, expires)) = self
            .visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .filter(|(_, expires)| *expires > Instant::now())
            .map(|(value, expires)| (*value, *expires))
        {
            let _ = expires;
            return Ok(value);
        }
        let lock = {
            let mut checks = self.checks.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(
                checks
                    .entry(url.to_owned())
                    .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
            )
        };
        let _guard = lock.lock().await;
        if let Some((value, _)) = self
            .visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .filter(|(_, expires)| *expires > Instant::now())
        {
            return Ok(*value);
        }
        let public = self.check_public(url).await?;
        self.visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                url.to_owned(),
                (
                    public,
                    Instant::now() + Duration::from_millis(self.options.ttl_ms),
                ),
            );
        Ok(public)
    }

    async fn read(
        &self,
        url: &str,
        commit: Option<&str>,
        path: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        let target = commit.map_or(GitRef::Head, |id| GitRef::Commit(id.to_owned()));
        self.read_file(url, Policy::Detail, target, path, max_bytes, cancellation)
            .await
    }

    async fn readme(
        &self,
        url: &str,
        commit: Option<&str>,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        let directory = self.directory(url, Policy::Detail);
        let lock_dir = directory.clone();
        let token = merge_tokens(cancellation, Some(&self.options.lifetime));
        let inner = token.clone();
        self.locked(&lock_dir, token, || async move {
            let repository = CachedRepository {
                dir: directory,
                url,
                policy: Policy::Detail,
            };
            let target = commit.map_or(GitRef::Head, |id| GitRef::Commit(id.to_owned()));
            let commit = self.commit(&repository, &target, &inner).await?;
            let prefix = if dir.is_empty() {
                String::new()
            } else {
                format!("{dir}/")
            };
            let path_filter = if dir.is_empty() {
                None
            } else {
                Some(prefix.as_str())
            };
            let files = self
                .files(&repository, &commit, path_filter, &inner)
                .await?;
            let names: Vec<String> = files
                .keys()
                .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
                .collect();
            let Some(name) = readme_name(&names) else {
                return Ok(None);
            };
            let path = format!("{prefix}{name}");
            let Some(blob) = files.get(&path) else {
                return Ok(None);
            };
            let bytes = self
                .blob(&repository, blob, &path, max_bytes, &inner)
                .await?;
            Ok(Some(FoundFile { path, bytes }))
        })
        .await
    }
}

impl GitRepositoryCache {
    async fn check_public(&self, url: &str) -> Result<bool, DetailFailure> {
        let endpoint = format!("{url}/info/refs?service=git-upload-pack");
        let request = self.client.get(&endpoint);
        let operation_endpoint = endpoint.clone();
        let timeout = Duration::from_millis(self.options.timeout_ms);
        let operation = async move {
            let response = request.send().await.map_err(|error| {
                network(format!("Could not reach {operation_endpoint}: {error}"))
            })?;
            let status = response.status();
            if status.is_success() {
                Ok(true)
            } else if status.as_u16() == 401
                || status.as_u16() == 403
                || status.as_u16() == 404
                || (300..=399).contains(&status.as_u16())
            {
                Ok(false)
            } else {
                Err(network(format!(
                    "{operation_endpoint} answered HTTP {}",
                    status.as_u16()
                )))
            }
        };
        tokio::select! {
            biased;
            () = self.options.lifetime.cancelled() => Err(network("cancelled")),
            result = tokio::time::timeout(timeout, operation) => match result {
                Ok(result) => result,
                Err(_) => Err(network(format!(
                    "Could not reach {endpoint}: timed out after {}ms",
                    self.options.timeout_ms
                ))),
            },
        }
    }
}

fn network(message: impl Into<String>) -> DetailFailure {
    DetailFailure::new(DetailFailureReason::Network, message)
}

fn local_error(message: impl Into<String>) -> DetailFailure {
    DetailFailure::new(DetailFailureReason::Invalid, message)
}

fn local_io(error: std::io::Error) -> DetailFailure {
    local_error(error.to_string())
}

fn remote_failure_of(result: &GitResult, label: &str) -> DetailFailure {
    DetailFailure::new(
        if is_network_failure(&result.diagnostic) {
            DetailFailureReason::Network
        } else {
            DetailFailureReason::Denied
        },
        format!("{label}: {}", result.diagnostic),
    )
}

fn is_network_failure(diagnostic: &str) -> bool {
    let lower = diagnostic.to_ascii_lowercase();
    [
        "could not resolve host",
        "failed to connect",
        "connection refused",
        "connection reset",
        "timed out",
        "network is unreachable",
        "ssl",
        "tls",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn is_hash(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_commit_id(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn ssh_url_of(value: &str) -> Option<String> {
    if !value.starts_with("https://") && !value.starts_with("http://") {
        return None;
    }
    let url = Url::parse(value).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
        return None;
    }
    Some(format!("ssh://git@{}{}", url.host_str()?, url.path()))
}

fn git_environment(policy: Policy, extra: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let mut env = dsh_subprocess::scrubbed_parent_env();
    env.retain(|name, _| {
        !name.starts_with("GIT_") || name == "GIT_SSH" || name == "GIT_SSH_COMMAND"
    });
    if !env.contains_key("GIT_SSH") && !env.contains_key("GIT_SSH_COMMAND") {
        env.insert(
            "GIT_SSH_COMMAND".to_owned(),
            "ssh -o BatchMode=yes".to_owned(),
        );
    }
    for (key, value) in [
        ("LC_ALL", "C"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ASKPASS", ""),
        ("SSH_ASKPASS", ""),
        ("SSH_ASKPASS_REQUIRE", "never"),
        ("GCM_INTERACTIVE", "never"),
        ("GIT_LFS_SKIP_SMUDGE", "1"),
        ("GIT_LITERAL_PATHSPECS", "1"),
    ] {
        env.insert(key.to_owned(), value.to_owned());
    }
    if policy == Policy::Index {
        env.insert("GIT_ALLOW_PROTOCOL".to_owned(), "https:ssh".to_owned());
    }
    for (key, value) in extra {
        env.insert(key.clone(), value.clone());
    }
    env.into_iter().collect()
}

fn merge_tokens(
    first: Option<&CancellationToken>,
    second: Option<&CancellationToken>,
) -> CancellationToken {
    let merged = CancellationToken::new();
    for token in [first, second].into_iter().flatten() {
        if token.is_cancelled() {
            merged.cancel();
            continue;
        }
        let merged = merged.clone();
        let token = token.clone();
        tokio::spawn(async move {
            token.cancelled().await;
            merged.cancel();
        });
    }
    merged
}

async fn read_capped<R>(reader: R, cap: u64) -> (Vec<u8>, bool)
where
    R: AsyncRead + Unpin,
{
    let mut reader = reader.take(cap.saturating_add(1));
    let mut bytes = Vec::new();
    if reader.read_to_end(&mut bytes).await.is_err() {
        return (bytes, false);
    }
    let overflowed = bytes.len() as u64 > cap;
    if overflowed {
        bytes.truncate(cap as usize);
    }
    (bytes, overflowed)
}

fn dir_size(path: &Path) -> u64 {
    fn walk(path: &Path, total: &mut u64) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                walk(&entry.path(), total);
            } else if metadata.is_file() {
                *total = total.saturating_add(metadata.len());
            }
        }
    }
    let mut total = 0;
    walk(path, &mut total);
    total
}

fn touch_dir(path: &Path) {
    let marker = path.join(".dsh-use");
    if std::fs::write(&marker, b"").is_ok() {
        let _ = std::fs::remove_file(marker);
    }
}

fn kill_tree(pid: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        killpg(Pid::from_raw(pid as i32), Signal::SIGKILL)
            .map_err(|error| std::io::Error::other(error.to_string()))
    }
    #[cfg(windows)]
    {
        std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|_| ())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::MarketFetcher;
    use axum::http::{StatusCode, Uri};
    use std::sync::atomic::AtomicUsize;

    fn git(cwd: &Path, args: &[&str], home: &Path) -> String {
        let output = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn repository(root: &Path, name: &str, files: &[(&str, &[u8])]) -> (String, String) {
        let dir = root.join("sources").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        git(&dir, &["init", "--quiet", "--initial-branch=main"], &home);
        git(&dir, &["config", "uploadpack.allowFilter", "true"], &home);
        git(
            &dir,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
            &home,
        );
        for (path, contents) in files {
            let target = dir.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(target, contents).unwrap();
        }
        git(&dir, &["add", "-A"], &home);
        git(&dir, &["commit", "--quiet", "-m", "init"], &home);
        let commit = git(&dir, &["rev-parse", "HEAD"], &home);
        let url = Url::from_file_path(&dir).unwrap().to_string();
        (url, commit)
    }

    fn options(root: &Path) -> GitRepositoryCacheOptions {
        let mut options = GitRepositoryCacheOptions::new(root.join("cache"));
        options.max_repository_bytes = 10 * 1024 * 1024;
        options.max_cache_bytes = 100 * 1024 * 1024;
        options.timeout_ms = 30_000;
        options.ttl_ms = 60_000;
        options.transports = vec!["file".to_owned(), "ssh".to_owned()];
        options.size_poll_ms = 1;
        options
            .env
            .insert("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned());
        options
            .env
            .insert("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned());
        options
            .env
            .insert("HOME".to_owned(), root.join("home").display().to_string());
        options.env.insert(
            "XDG_CONFIG_HOME".to_owned(),
            root.join("home").display().to_string(),
        );
        options
    }

    fn cache_entries(cache: &GitRepositoryCache) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&cache.options.dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[tokio::test]
    async fn reads_files_at_pinned_commits_and_the_default_branch() {
        let root = tempfile::tempdir().unwrap();
        let (url, commit) = repository(
            root.path(),
            "a",
            &[
                ("packages/p/README.md", b"# P"),
                ("packages/p/img/a.png", b"png"),
                ("big.bin", &[b'x'; 4096]),
            ],
        );
        let source = root.path().join("sources/a");
        let home = root.path().join("home");
        let repositories = GitRepositoryCache::new(options(root.path())).unwrap();
        let token = CancellationToken::new();
        assert_eq!(
            repositories
                .read(
                    &url,
                    Some(&commit),
                    "packages/p/img/a.png",
                    100,
                    Some(&token)
                )
                .await
                .unwrap(),
            Some(b"png".to_vec())
        );
        assert_eq!(
            repositories
                .read(
                    &url,
                    Some(&commit),
                    "packages/p/missing.png",
                    100,
                    Some(&token)
                )
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            repositories
                .read(&url, Some(&commit), "packages/p", 100, Some(&token))
                .await
                .unwrap(),
            None
        );
        let error = repositories
            .read(&url, Some(&commit), "big.bin", 100, Some(&token))
            .await
            .unwrap_err();
        assert_eq!(error.reason, DetailFailureReason::TooLarge);
        assert_eq!(cache_entries(&repositories).len(), 1);

        std::fs::write(source.join("packages/p/README.md"), "# P2").unwrap();
        git(&source, &["commit", "--quiet", "-am", "second"], &home);
        assert_eq!(
            repositories
                .readme(&url, None, "packages/p", 100, Some(&token))
                .await
                .unwrap()
                .unwrap()
                .bytes,
            b"# P2"
        );
        std::fs::write(source.join("packages/p/README.md"), "# P3").unwrap();
        git(&source, &["commit", "--quiet", "-am", "third"], &home);
        assert_eq!(
            repositories
                .readme(&url, None, "packages/p", 100, Some(&token))
                .await
                .unwrap()
                .unwrap()
                .bytes,
            b"# P2"
        );
        assert_eq!(
            repositories
                .readme(&url, Some(&commit), "packages/p", 100, Some(&token))
                .await
                .unwrap()
                .unwrap()
                .bytes,
            b"# P"
        );
        assert!(
            repositories
                .readme(&url, Some(&commit), "packages/p/img", 100, Some(&token))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn picks_readme_by_name_order_in_any_letter_case() {
        let root = tempfile::tempdir().unwrap();
        let (url, commit) = repository(
            root.path(),
            "b",
            &[
                ("readme.markdown", b"second"),
                ("Readme.md", b"first"),
                ("docs/readme", b"plain"),
            ],
        );
        let repositories = GitRepositoryCache::new(options(root.path())).unwrap();
        let token = CancellationToken::new();
        assert_eq!(
            repositories
                .readme(&url, Some(&commit), "", 100, Some(&token))
                .await
                .unwrap()
                .unwrap()
                .path,
            "Readme.md"
        );
        assert_eq!(
            repositories
                .readme(&url, Some(&commit), "docs", 100, Some(&token))
                .await
                .unwrap()
                .unwrap()
                .path,
            "docs/readme"
        );
    }

    #[tokio::test]
    async fn refreshes_movable_index_refs_and_preserves_pinned_commits() {
        let root = tempfile::tempdir().unwrap();
        let (url, commit) = repository(root.path(), "index", &[("index.json", b"first")]);
        let source = root.path().join("sources/index");
        let home = root.path().join("home");
        git(&source, &["branch", "release/market"], &home);
        let mut settings = options(root.path());
        settings
            .env
            .insert("GIT_ALLOW_PROTOCOL".to_owned(), "file".to_owned());
        let repositories = GitRepositoryCache::new(settings).unwrap();
        let token = CancellationToken::new();
        let read = async |reference: Option<&str>| {
            repositories
                .read_index(&url, reference, "index.json", 100, Some(&token))
                .await
                .unwrap()
                .unwrap()
        };
        assert_eq!(read(None).await, b"first");
        assert_eq!(read(Some("release/market")).await, b"first");
        std::fs::write(source.join("index.json"), "second").unwrap();
        git(&source, &["commit", "--quiet", "-am", "second"], &home);
        assert_eq!(read(None).await, b"second");
        assert_eq!(read(Some("release/market")).await, b"first");
        git(
            &source,
            &["branch", "--force", "release/market", "HEAD"],
            &home,
        );
        assert_eq!(read(Some("release/market")).await, b"second");
        assert_eq!(read(Some(&commit)).await, b"first");
    }

    #[tokio::test]
    async fn asks_the_smart_http_endpoint_whether_a_repository_is_public() {
        let calls = Arc::new(AtomicUsize::new(0));
        let app = {
            let calls = Arc::clone(&calls);
            axum::Router::new().fallback(move |uri: Uri| {
                let calls = Arc::clone(&calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let path = uri.path();
                    if path.starts_with("/public.git") {
                        (StatusCode::OK, "refs")
                    } else if path.starts_with("/private.git") {
                        (StatusCode::UNAUTHORIZED, "")
                    } else if path.starts_with("/moved.git") {
                        (StatusCode::FOUND, "")
                    } else if path.starts_with("/broken.git") {
                        (StatusCode::INTERNAL_SERVER_ERROR, "")
                    } else {
                        (StatusCode::NOT_FOUND, "")
                    }
                }
            })
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = format!("http://{address}");
        let root = tempfile::tempdir().unwrap();
        let repositories = GitRepositoryCache::new(options(root.path())).unwrap();
        let public = format!("{base}/public.git");
        let (first, second) = tokio::join!(
            repositories.is_public(&public),
            repositories.is_public(&public)
        );
        assert!(first.unwrap());
        assert!(second.unwrap());
        assert!(repositories.is_public(&public).await.unwrap());
        assert!(
            !repositories
                .is_public(&format!("{base}/private.git"))
                .await
                .unwrap()
        );
        assert!(
            !repositories
                .is_public(&format!("{base}/moved.git"))
                .await
                .unwrap()
        );
        let broken = repositories
            .is_public(&format!("{base}/broken.git"))
            .await
            .unwrap_err();
        assert_eq!(broken.reason, DetailFailureReason::Network);
        assert!(broken.message.contains("HTTP 500"));
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn reads_git_index_bodies_through_the_mounted_cache() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let (_, _) = repository(
            root.path(),
            "git-index",
            &[("index.json", b"{\"format\":1}")],
        );
        let source = root.path().join("sources/git-index");
        let config = home.join("config");
        std::fs::write(
            &config,
            format!(
                "[url \"{}\"]\n\tinsteadOf = https://git.example/team/plugins.git\n",
                Url::from_file_path(&source).unwrap()
            ),
        )
        .unwrap();
        let mut settings = options(root.path());
        settings
            .env
            .insert("GIT_ALLOW_PROTOCOL".to_owned(), "file".to_owned());
        settings
            .env
            .insert("GIT_CONFIG_GLOBAL".to_owned(), config.display().to_string());
        let cache = Arc::new(GitRepositoryCache::new(settings).unwrap());
        let fetcher = crate::HttpMarketFetcher::new()
            .unwrap()
            .with_git_cache(Arc::clone(&cache));
        let token = CancellationToken::new();
        let body = fetcher
            .fetch(
                "git+https://git.example/team/plugins.git",
                15_000,
                1024,
                Some(&token),
            )
            .await
            .unwrap();
        assert_eq!(body, b"{\"format\":1}");
        let missing = fetcher
            .fetch(
                "git+https://git.example/team/plugins.git?path=missing.json",
                15_000,
                1024,
                Some(&token),
            )
            .await
            .unwrap_err();
        assert_eq!(missing, "No regular index file at missing.json");
    }

    #[tokio::test]
    async fn reports_a_missing_git_as_unavailable() {
        let root = tempfile::tempdir().unwrap();
        let (url, commit) = repository(root.path(), "missing-git", &[("README.md", b"x")]);
        let mut settings = options(root.path());
        settings.git_executable = PathBuf::from("/nonexistent/git-for-tests");
        let repositories = GitRepositoryCache::new(settings).unwrap();
        let token = CancellationToken::new();
        let error = repositories
            .read(&url, Some(&commit), "README.md", 100, Some(&token))
            .await
            .unwrap_err();
        assert_eq!(error.reason, DetailFailureReason::GitUnavailable);
        assert!(error.message.contains("git --version"));
    }
}
