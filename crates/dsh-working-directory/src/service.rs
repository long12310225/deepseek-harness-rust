//! One owner for each Session's directory and its model-visible changes.
//!
//! Ports `packages/session/working-directory/src/index.ts`. A Session works in
//! one directory; relative paths resolve from it, and it is the workspace root
//! that the write boundary, file views, and discovery follow. Only host
//! operations move it, through [`WorkingDirectoryService::set`] or the recovery
//! of [`WorkingDirectoryService::ensure`]. The legacy
//! `working-directory/change` event does not move it.
//!
//! The oracle registers a `workingDirectory` session projection whose state is
//! `header.cwd` before any event and the last `workspace-root/change` payload
//! after. This port folds the same state from the shared session log on demand,
//! so it observes events a fork inherited without a separate cache.

use crate::error::WorkingDirectoryError;
use dsh_agent::Agent;
use dsh_session::SessionHandle;
use dsh_types::SessionId;
use serde_json::json;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

/// Event type of a host move of the Session's directory.
pub const WORKSPACE_ROOT_CHANGE: &str = "workspace-root/change";

/// Receives the model-visible transition notice the oracle injects into the
/// agent inbox.
///
/// The port's agent loop has no general inbox yet, so the service stays
/// observable through this seam: a host that owns an inbox installs a sink,
/// and one that does not still commits the durable event.
pub trait NoticeSink: Send + Sync {
    /// Queue one committed transition notice.
    fn notice(&self, session: &SessionHandle, text: String);
}

/// Deployment default for Sessions without an original project directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkingDirectoryConfig {
    /// Absolute execution-world fallback directory.
    pub default_directory: PathBuf,
}

/// One owner for each Session's directory and its durable changes.
pub struct WorkingDirectoryService {
    config: WorkingDirectoryConfig,
    lifetime: CancellationToken,
    locks: Mutex<HashMap<SessionId, Arc<AsyncMutex<()>>>>,
    notice_sink: Option<Arc<dyn NoticeSink>>,
}

impl WorkingDirectoryService {
    /// Build the service; the deployment default must be absolute.
    ///
    /// # Errors
    ///
    /// `WORKING_DIRECTORY_INVALID` when the default is relative, matching the
    /// oracle's `defaultDirectory must be absolute` refusal.
    pub fn new(default_directory: impl Into<PathBuf>) -> Result<Self, WorkingDirectoryError> {
        let default_directory = default_directory.into();
        if !default_directory.is_absolute() {
            return Err(WorkingDirectoryError::invalid(
                "working-directory: defaultDirectory must be absolute",
            ));
        }
        Ok(Self {
            config: WorkingDirectoryConfig { default_directory },
            lifetime: CancellationToken::new(),
            locks: Mutex::new(HashMap::new()),
            notice_sink: None,
        })
    }

    /// Install the inbox seam that receives transition notices.
    #[must_use]
    pub fn with_notice_sink(mut self, sink: Arc<dyn NoticeSink>) -> Self {
        self.notice_sink = Some(sink);
        self
    }

    /// The deployment fallback for Sessions without a recorded directory.
    #[must_use]
    pub fn default_directory(&self) -> &Path {
        &self.config.default_directory
    }

    /// Stop the service and reject every later operation.
    pub fn dispose(&self) {
        self.lifetime.cancel();
    }

    /// Whether the service was disposed.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.lifetime.is_cancelled()
    }

    /// Read the committed directory without filesystem I/O.
    ///
    /// This is where relative paths resolve: the directory of the last host
    /// move, the original project before any, or the deployment default when
    /// none is recorded.
    #[must_use]
    pub fn get(&self, session: &SessionHandle) -> PathBuf {
        self.projected_directory(session)
            .unwrap_or_else(|| self.config.default_directory.clone())
    }

    /// The model-visible context line describing the current directory.
    #[must_use]
    pub fn context_text(&self, session: &SessionHandle) -> String {
        format!(
            "Current working directory: {}.",
            quote_path(&self.get(session))
        )
    }

    /// Validate the current directory and restore the original project when it
    /// disappeared; recovery is committed before it fulfills.
    ///
    /// # Errors
    ///
    /// `WORKING_DIRECTORY_UNAVAILABLE` when the original project is also
    /// unavailable or the service is disposed.
    pub async fn ensure(
        &self,
        agent: &Agent,
        signal: Option<&CancellationToken>,
    ) -> Result<PathBuf, WorkingDirectoryError> {
        let _guard = self.acquire(&agent.session.header().id, signal).await?;
        let current = self.get(&agent.session);
        if self.canonical_directory(&current, signal).await?.is_ok() {
            if self.projected_directory(&agent.session).is_none() {
                self.append_change(&agent.session, &current, signal)?;
            }
            return Ok(current);
        }
        let original = agent
            .session
            .header()
            .cwd
            .filter(|value| !value.is_empty() && Path::new(value).is_absolute())
            .map_or_else(|| self.config.default_directory.clone(), PathBuf::from);
        let restored = match self.canonical_directory(&original, signal).await? {
            Ok(directory) => directory,
            Err(_) => {
                return Err(WorkingDirectoryError::unavailable(format!(
                    "working-directory: directory does not exist: {}; the current working directory {} is also unavailable",
                    quote_path(&original),
                    quote_path(&current),
                )));
            }
        };
        self.commit(&agent.session, &restored, true, signal)?;
        Ok(restored)
    }

    /// Move one Session's directory to `path`, relative to its current
    /// directory when it is not absolute.
    ///
    /// # Errors
    ///
    /// `WORKING_DIRECTORY_INVALID` for an empty path,
    /// `WORKING_DIRECTORY_NOT_FOUND` when the path is not an existing
    /// directory, or cancellation before the durable change.
    pub async fn set(
        &self,
        agent: &Agent,
        path: &str,
        signal: Option<&CancellationToken>,
    ) -> Result<PathBuf, WorkingDirectoryError> {
        let _guard = self.acquire(&agent.session.header().id, signal).await?;
        if path.is_empty() {
            return Err(WorkingDirectoryError::invalid(
                "working-directory: path must not be empty",
            ));
        }
        let current = self.get(&agent.session);
        let target = resolve_against(&current, path);
        let directory = match self.canonical_directory(&target, signal).await? {
            Ok(directory) => directory,
            Err(_) => {
                return Err(WorkingDirectoryError::not_found(format!(
                    "working-directory: directory does not exist: {}",
                    quote(path),
                )));
            }
        };
        self.commit(&agent.session, &directory, false, signal)?;
        Ok(directory)
    }

    /// Append the committed change, then queue the notice; a notice failure
    /// never reverts the change.
    fn commit(
        &self,
        session: &SessionHandle,
        directory: &Path,
        recovered: bool,
        signal: Option<&CancellationToken>,
    ) -> Result<(), WorkingDirectoryError> {
        check_signal(self.lifetime.is_cancelled(), signal)?;
        let previous = self.get(session);
        if previous == directory {
            return Ok(());
        }
        self.append_change(session, directory, signal)?;
        if let Some(sink) = &self.notice_sink {
            sink.notice(session, transition_notice(&previous, directory, recovered));
        }
        Ok(())
    }

    fn append_change(
        &self,
        session: &SessionHandle,
        directory: &Path,
        signal: Option<&CancellationToken>,
    ) -> Result<(), WorkingDirectoryError> {
        check_signal(self.lifetime.is_cancelled(), signal)?;
        session
            .append(
                WORKSPACE_ROOT_CHANGE,
                json!({"cwd": directory.to_string_lossy()}),
                None,
                Vec::new(),
            )
            .map(|_| ())
            .map_err(|error| {
                WorkingDirectoryError::unavailable(format!(
                    "working-directory: cannot record the directory change: {error}"
                ))
            })
    }

    /// The projection the oracle registers: `header.cwd` before any event, and
    /// the last valid `workspace-root/change` payload after.
    fn projected_directory(&self, session: &SessionHandle) -> Option<PathBuf> {
        let artifact = session.snapshot();
        let mut directory = artifact.header.cwd.as_deref().and_then(usable_directory);
        for event in artifact.events {
            if event.event_type == WORKSPACE_ROOT_CHANGE
                && let Some(value) = event.data.get("cwd").and_then(serde_json::Value::as_str)
                && let Some(path) = usable_directory(value)
            {
                directory = Some(path);
            }
        }
        directory
    }

    fn lock_for(&self, id: &SessionId) -> Arc<AsyncMutex<()>> {
        let Ok(mut locks) = self.locks.lock() else {
            return Arc::new(AsyncMutex::new(()));
        };
        locks
            .entry(id.clone())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Serialize operations per Session, as the oracle's pending chain does.
    async fn acquire(
        &self,
        id: &SessionId,
        signal: Option<&CancellationToken>,
    ) -> Result<OwnedMutexGuard<()>, WorkingDirectoryError> {
        let lock = self.lock_for(id);
        tokio::select! {
            biased;
            error = self.watch(signal) => Err(error),
            guard = lock.lock_owned() => Ok(guard),
        }
    }

    /// Run one filesystem step under the service lifetime and the caller's
    /// cancellation.
    async fn guarded<T>(
        &self,
        signal: Option<&CancellationToken>,
        future: impl Future<Output = T>,
    ) -> Result<T, WorkingDirectoryError> {
        tokio::select! {
            biased;
            error = self.watch(signal) => Err(error),
            value = future => Ok(value),
        }
    }

    /// Canonical existing directory, or the platform's error for a missing
    /// path or a non-directory.
    async fn canonical_directory(
        &self,
        path: &Path,
        signal: Option<&CancellationToken>,
    ) -> Result<std::io::Result<PathBuf>, WorkingDirectoryError> {
        let resolved = self.guarded(signal, tokio::fs::canonicalize(path)).await?;
        let Ok(resolved) = resolved else {
            return Ok(Err(std::io::Error::from(std::io::ErrorKind::NotFound)));
        };
        let resolved = simplify_windows(resolved);
        let metadata = self.guarded(signal, tokio::fs::metadata(&resolved)).await?;
        match metadata {
            Ok(metadata) if metadata.is_dir() => Ok(Ok(resolved)),
            Ok(_) => Ok(Err(std::io::Error::from(std::io::ErrorKind::NotADirectory))),
            Err(error) => Ok(Err(error)),
        }
    }

    /// Resolve when either the service is disposed or the caller cancels.
    async fn watch(&self, signal: Option<&CancellationToken>) -> WorkingDirectoryError {
        match signal {
            Some(caller) => {
                tokio::select! {
                    () = self.lifetime.cancelled() => WorkingDirectoryError::disposed(),
                    () = caller.cancelled() => WorkingDirectoryError::Cancelled,
                }
            }
            None => {
                self.lifetime.cancelled().await;
                WorkingDirectoryError::disposed()
            }
        }
    }
}

/// Absolute paths stay as given; relative paths resolve from `cwd`.
fn resolve_against(cwd: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn usable_directory(value: &str) -> Option<PathBuf> {
    if value.is_empty() || !Path::new(value).is_absolute() {
        return None;
    }
    Some(PathBuf::from(value))
}

fn check_signal(
    disposed: bool,
    signal: Option<&CancellationToken>,
) -> Result<(), WorkingDirectoryError> {
    if disposed {
        return Err(WorkingDirectoryError::disposed());
    }
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(WorkingDirectoryError::Cancelled);
    }
    Ok(())
}

/// The oracle's transition notice text, queued only after a committed change.
#[must_use]
pub fn transition_notice(previous: &Path, directory: &Path, recovered: bool) -> String {
    if recovered {
        format!(
            "The working directory {} is unavailable. The working directory is now {}.",
            quote_path(previous),
            quote_path(directory),
        )
    } else {
        format!(
            "The working directory changed from {} to {}.",
            quote_path(previous),
            quote_path(directory),
        )
    }
}

/// `JSON.stringify`-equivalent quoting for a path in a model-visible message.
fn quote_path(path: &Path) -> String {
    quote(&path.to_string_lossy())
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

#[cfg(windows)]
fn simplify_windows(path: std::path::PathBuf) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return std::path::PathBuf::from(rest);
    }
    path
}

#[cfg(not(windows))]
fn simplify_windows(path: std::path::PathBuf) -> std::path::PathBuf {
    path
}
