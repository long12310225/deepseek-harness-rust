//! Per-Session turn recorder: baseline snapshots, whole-file captures around
//! file-tool edits, the turn-end diff, and the records served until disposal.
//!
//! Ports `recorder.ts` without the Cordis turn/tool subscriptions; the host
//! calls `start`, `capture`, `mark_tool_result`, `stopping`/`end`, and `diff`.

use crate::capture::{Capture, capture_file, same_capture};
use crate::compare::compare_text;
use crate::git::{
    GitError, GitRunner, GitWorkspace, blob_text, diff_trees, gitlink_paths, ignored_paths,
    locate_git_workspace, snapshot_tree, tree_blob,
};
use crate::paths::{
    canonical_path, compare_display, default_temporary_roots, is_inside, is_temporary_path,
    relative_posix,
};
use crate::summary::{
    Snapshot, WorkspaceChangedFile, WorkspaceChangesSummary, WorkspaceFileDiff, changed_file,
    refused_diff, text_diff,
};
use dsh_session::SessionHandle;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Mutex as AsyncMutex;

/// Facts shared by every recorder of one plugin instance.
#[derive(Clone, Debug)]
pub struct RecorderEnvironment {
    /// Git runner, or `None` when git is unavailable and no snapshot is taken.
    pub git: Option<GitRunner>,
    /// Directory receiving each Session's temporary directory.
    pub temp_root: PathBuf,
    /// Maximum files carried by one summary.
    pub max_files: usize,
    /// Inclusive byte cap on a captured copy and on a snapshot read.
    pub max_file_bytes: usize,
    /// Milliseconds a line comparison may run.
    pub diff_timeout_ms: u64,
}

/// A recorder failure.
#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    /// A git command failed.
    #[error("{0}")]
    Git(#[from] GitError),
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug)]
struct Paths {
    cwd: PathBuf,
    home: PathBuf,
    temporary_roots: Vec<PathBuf>,
}

#[derive(Clone)]
struct Repository {
    git: GitRunner,
    workspace: GitWorkspace,
}

#[derive(Clone)]
struct Baseline {
    repository: Arc<Repository>,
    tree: String,
}

#[derive(Clone)]
enum BaselineState {
    None,
    Failed,
    Ready(Baseline),
}

#[derive(Clone)]
enum ContentSource {
    Absent,
    File(PathBuf),
    Snapshot {
        repository: Arc<Repository>,
        tree: String,
        path: String,
    },
}

#[derive(Clone)]
enum FileSources {
    Refusal {
        binary: bool,
    },
    Sides {
        before: ContentSource,
        after: ContentSource,
    },
}

#[derive(Clone)]
struct TurnRecord {
    summary: WorkspaceChangesSummary,
    sources: Vec<FileSources>,
}

#[derive(Clone)]
struct TurnState {
    turn: u64,
    cwd: String,
    paths: Option<Paths>,
    baseline: BaselineState,
    captures: BTreeMap<PathBuf, Capture>,
    last_tool_result_seq: Option<u64>,
    attempted_after: Option<u64>,
    recorded_after: Option<u64>,
}

impl TurnState {
    fn fresh(turn: u64, cwd: String) -> Self {
        Self {
            turn,
            cwd,
            paths: None,
            baseline: BaselineState::None,
            captures: BTreeMap::new(),
            last_tool_result_seq: None,
            attempted_after: None,
            recorded_after: None,
        }
    }
}

struct Listed {
    file: WorkspaceChangedFile,
    sources: FileSources,
}

/// Per-Session turn recorder.
pub struct TurnRecorder {
    session_cwd: Mutex<String>,
    environment: RecorderEnvironment,
    queue: AsyncMutex<()>,
    state: Mutex<TurnState>,
    repositories: Mutex<HashMap<PathBuf, Arc<Repository>>>,
    records: Mutex<BTreeMap<u64, Arc<TurnRecord>>>,
    scratch: Mutex<Option<tempfile::TempDir>>,
    disposed: AtomicBool,
}

impl TurnRecorder {
    /// Build a recorder for one Session's initial working directory.
    #[must_use]
    pub fn new(cwd: impl Into<String>, environment: RecorderEnvironment) -> Self {
        let cwd = cwd.into();
        Self {
            state: Mutex::new(TurnState::fresh(0, cwd.clone())),
            session_cwd: Mutex::new(cwd),
            environment,
            queue: AsyncMutex::new(()),
            repositories: Mutex::new(HashMap::new()),
            records: Mutex::new(BTreeMap::new()),
            scratch: Mutex::new(None),
            disposed: AtomicBool::new(false),
        }
    }

    /// Record a new Session working directory for turns that start afterwards.
    pub fn move_to(&self, cwd: impl Into<String>) {
        *self
            .session_cwd
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = cwd.into();
    }

    /// Whether the recorder was disposed.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.disposed.load(Ordering::SeqCst)
    }

    /// Open a turn and take its baseline snapshot.
    ///
    /// # Errors
    ///
    /// A path, git, or snapshot failure; the turn then records nothing.
    pub async fn start(&self, turn: u64) -> Result<(), RecorderError> {
        let _guard = self.queue.lock().await;
        if self.is_disposed() {
            return Ok(());
        }
        let cwd = self
            .session_cwd
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut state = TurnState::fresh(turn, cwd.clone());
        let canonical = canonical_path(Path::new(&cwd));
        let home = home_directory();
        let paths = Paths {
            cwd: canonical.clone(),
            home,
            temporary_roots: default_temporary_roots(),
        };
        state.paths = Some(paths.clone());
        let result = self.baseline(&paths, &state).await;
        match result {
            Ok(Some(baseline)) => state.baseline = BaselineState::Ready(baseline),
            Ok(None) => state.baseline = BaselineState::None,
            Err(error) => {
                state.baseline = BaselineState::Failed;
                *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
                return Err(error);
            }
        }
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        Ok(())
    }

    /// Capture the path a file tool is about to mutate, before the tool runs.
    ///
    /// # Errors
    ///
    /// A canonicalization or capture failure.
    pub async fn capture(&self, path: PathBuf) -> Result<(), RecorderError> {
        let _guard = self.queue.lock().await;
        if self.is_disposed() {
            return Ok(());
        }
        let paths = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.paths.clone()
        };
        let Some(_paths) = paths else {
            return Ok(());
        };
        let absolute = canonical_path(&path);
        {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.captures.contains_key(&absolute) {
                return Ok(());
            }
        }
        let directory = self.scratch()?.join("captures");
        let capture = capture_file(&absolute, &directory, self.environment.max_file_bytes)?;
        if let Some(capture) = capture {
            self.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .captures
                .insert(absolute, capture);
        }
        Ok(())
    }

    /// Remember the latest `tool/result` sequence of the open turn.
    pub fn mark_tool_result(&self, turn: u64, seq: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.turn == turn {
            state.last_tool_result_seq = Some(seq);
        }
    }

    /// Record the open turn before `turn/end` commits.
    ///
    /// # Errors
    ///
    /// A snapshot, capture, diff, or session-append failure.
    pub async fn stopping(
        &self,
        session: &SessionHandle,
        turn: u64,
    ) -> Result<Option<u64>, RecorderError> {
        let _guard = self.queue.lock().await;
        self.record(session, turn).await
    }

    /// Record after `turn/end` unless a record already covered the last tool result.
    ///
    /// # Errors
    ///
    /// The failures of [`Self::stopping`].
    pub async fn end(
        &self,
        session: &SessionHandle,
        turn: u64,
    ) -> Result<Option<u64>, RecorderError> {
        let _guard = self.queue.lock().await;
        {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.turn != turn
                || state.attempted_after.is_some_and(|attempted| {
                    state
                        .last_tool_result_seq
                        .is_some_and(|latest| attempted >= latest)
                })
            {
                return Ok(None);
            }
        }
        self.record(session, turn).await
    }

    /// The summary announced by one `workspace/changes` event.
    #[must_use]
    pub fn summary(&self, seq: u64) -> Option<WorkspaceChangesSummary> {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&seq)
            .map(|record| record.summary.clone())
    }

    /// Compare one listed file's turn-start and turn-end contents.
    ///
    /// # Errors
    ///
    /// A snapshot read failure while the recorder lives.
    pub async fn diff(
        &self,
        seq: u64,
        index: usize,
    ) -> Result<Option<WorkspaceFileDiff>, RecorderError> {
        let record = self
            .records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&seq)
            .cloned();
        let Some(record) = record else {
            return Ok(None);
        };
        let Some(file) = record.summary.files.get(index) else {
            return Ok(None);
        };
        let Some(sources) = record.sources.get(index) else {
            return Ok(None);
        };
        let (path, display) = (file.path.clone(), file.display.clone());
        let (before_source, after_source) = match sources {
            FileSources::Refusal { binary } => {
                return Ok(Some(refused_diff(path, display, *binary)));
            }
            FileSources::Sides { before, after } => (before, after),
        };
        let before = self.read_side(before_source).await?;
        if self.is_disposed() {
            return Ok(None);
        }
        let after = self.read_side(after_source).await?;
        if self.is_disposed() {
            return Ok(None);
        }
        let (before_text, before_oversized) = match before {
            Side::Absent => (None, false),
            Side::Oversized => (None, true),
            Side::Text(text) => (Some(text), false),
        };
        let (after_text, after_oversized) = match after {
            Side::Absent => (None, false),
            Side::Oversized => (None, true),
            Side::Text(text) => (Some(text), false),
        };
        if before_oversized || after_oversized {
            return Ok(Some(refused_diff(path, display, false)));
        }
        Ok(Some(text_diff(
            path,
            display,
            before_text.as_deref(),
            after_text.as_deref(),
            self.environment.diff_timeout_ms,
        )))
    }

    /// Abort queued work, forget every record, and remove the temporary directory.
    pub async fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        let _guard = self.queue.lock().await;
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.scratch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    async fn record(
        &self,
        session: &SessionHandle,
        turn: u64,
    ) -> Result<Option<u64>, RecorderError> {
        let (paths, baseline, captures, last_seq, recorded_after, cwd) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.turn != turn {
                return Ok(None);
            }
            let Some(paths) = state.paths.clone() else {
                return Ok(None);
            };
            let baseline = state.baseline.clone();
            let captures = state.captures.clone();
            let last_seq = state.last_tool_result_seq;
            let recorded_after = state.recorded_after;
            let cwd = state.cwd.clone();
            state.attempted_after = last_seq;
            (paths, baseline, captures, last_seq, recorded_after, cwd)
        };
        if matches!(baseline, BaselineState::Failed) || last_seq.is_none() {
            return Ok(None);
        }
        let root = match &baseline {
            BaselineState::Ready(baseline) => baseline.repository.workspace.root.clone(),
            _ => paths.cwd.clone(),
        };
        let mut listed: BTreeMap<PathBuf, Listed> = BTreeMap::new();
        let mut snapshot = None;
        if let BaselineState::Ready(baseline) = &baseline {
            let after = snapshot_tree(
                &baseline.repository.git,
                &baseline.repository.workspace,
                None,
            )
            .await?;
            snapshot = Some(Snapshot {
                before: baseline.tree.clone(),
                after: after.clone(),
            });
            for entry in diff_trees(
                &baseline.repository.git,
                &baseline.repository.workspace,
                &baseline.tree,
                &after,
                None,
            )
            .await?
            {
                let absolute = root.join(&entry.path);
                let file = changed_file(
                    &paths.cwd,
                    &root,
                    &absolute,
                    &paths.home,
                    entry.added,
                    entry.deleted,
                    entry.binary,
                    false,
                );
                let sources = if entry.binary {
                    FileSources::Refusal { binary: true }
                } else {
                    FileSources::Sides {
                        before: ContentSource::Snapshot {
                            repository: Arc::clone(&baseline.repository),
                            tree: baseline.tree.clone(),
                            path: entry.old_path.clone().unwrap_or_else(|| entry.path.clone()),
                        },
                        after: ContentSource::Snapshot {
                            repository: Arc::clone(&baseline.repository),
                            tree: after.clone(),
                            path: entry.path.clone(),
                        },
                    }
                };
                listed.insert(absolute, Listed { file, sources });
            }
        }
        let captured: Vec<PathBuf> = captures
            .keys()
            .filter(|absolute| !listed.contains_key(*absolute))
            .cloned()
            .collect();
        let mut in_workspace: Vec<PathBuf> = captured
            .iter()
            .filter(|absolute| is_inside(&root, absolute))
            .cloned()
            .collect();
        if let BaselineState::Ready(baseline) = &baseline
            && !in_workspace.is_empty()
        {
            let gitlinks = gitlink_paths(
                &baseline.repository.git,
                &baseline.repository.workspace,
                None,
            )
            .await?;
            in_workspace.retain(|absolute| {
                !gitlinks
                    .iter()
                    .any(|link| is_inside(&root.join(link), absolute))
            });
        }
        let uncovered_in_workspace: HashSet<String> = match &baseline {
            BaselineState::None => in_workspace
                .iter()
                .map(|absolute| relative_posix(&root, absolute))
                .collect(),
            BaselineState::Ready(baseline) => {
                let workspace_paths: Vec<String> = in_workspace
                    .iter()
                    .map(|absolute| relative_posix(&root, absolute))
                    .collect();
                ignored_paths(
                    &baseline.repository.git,
                    &baseline.repository.workspace,
                    &workspace_paths,
                    None,
                )
                .await?
            }
            BaselineState::Failed => HashSet::new(),
        };
        for absolute in &captured {
            let uncovered = if is_inside(&root, absolute) {
                uncovered_in_workspace.contains(&relative_posix(&root, absolute))
            } else {
                !is_temporary_path(absolute, &paths.temporary_roots)
            };
            if !uncovered {
                continue;
            }
            let before = captures.get(absolute).cloned().unwrap_or(Capture::Absent);
            let after = capture_file(
                absolute,
                &self.scratch()?.join("captures"),
                self.environment.max_file_bytes,
            )?;
            let Some(after) = after else {
                continue;
            };
            if same_capture(&before, &after) {
                continue;
            }
            let listed_entry = self.compared(&paths, &root, absolute, &before, &after)?;
            listed.insert(absolute.clone(), listed_entry);
        }
        if listed.is_empty() && recorded_after.is_none() {
            return Ok(None);
        }
        let mut sorted: Vec<Listed> = listed.into_values().collect();
        sorted.sort_by(|left, right| compare_display(&left.file.display, &right.file.display));
        let total = sorted.len();
        let added: i64 = sorted.iter().map(|entry| entry.file.added).sum();
        let deleted: i64 = sorted.iter().map(|entry| entry.file.deleted).sum();
        let kept: Vec<Listed> = sorted
            .into_iter()
            .take(self.environment.max_files)
            .collect();
        let summary = WorkspaceChangesSummary {
            turn,
            cwd,
            files: kept.iter().map(|entry| entry.file.clone()).collect(),
            total,
            added,
            deleted,
            snapshot,
        };
        let event = session
            .append("workspace/changes", json!({"turn": turn}), None, Vec::new())
            .map_err(|error| RecorderError::Io(std::io::Error::other(error.to_string())))?;
        let seq = event.seq.get();
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                seq,
                Arc::new(TurnRecord {
                    summary,
                    sources: kept.iter().map(|entry| entry.sources.clone()).collect(),
                }),
            );
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_after = Some(seq);
        Ok(Some(seq))
    }

    fn compared(
        &self,
        paths: &Paths,
        root: &Path,
        absolute: &Path,
        before: &Capture,
        after: &Capture,
    ) -> Result<Listed, RecorderError> {
        let list =
            |added: i64, deleted: i64, binary: bool, oversized: bool, sources: FileSources| {
                Listed {
                    file: changed_file(
                        &paths.cwd,
                        root,
                        absolute,
                        &paths.home,
                        added,
                        deleted,
                        binary,
                        oversized,
                    ),
                    sources,
                }
            };
        if matches!(before, Capture::Oversized) || matches!(after, Capture::Oversized) {
            return Ok(list(
                0,
                0,
                false,
                true,
                FileSources::Refusal { binary: false },
            ));
        }
        let binary = |capture: &Capture| matches!(capture, Capture::File { binary: true, .. });
        if binary(before) || binary(after) {
            return Ok(list(
                0,
                0,
                true,
                false,
                FileSources::Refusal { binary: true },
            ));
        }
        let text = |capture: &Capture| -> Result<Option<String>, RecorderError> {
            match capture {
                Capture::Absent => Ok(None),
                Capture::File { file, .. } => Ok(Some(std::fs::read_to_string(file)?)),
                Capture::Oversized => unreachable!(),
            }
        };
        let before_text = text(before)?;
        let after_text = text(after)?;
        let comparison = compare_text(
            before_text.as_deref(),
            after_text.as_deref(),
            self.environment.diff_timeout_ms,
        );
        let sources = FileSources::Sides {
            before: capture_source(before),
            after: capture_source(after),
        };
        Ok(list(
            comparison.added as i64,
            comparison.deleted as i64,
            false,
            false,
            sources,
        ))
    }

    async fn baseline(
        &self,
        paths: &Paths,
        _state: &TurnState,
    ) -> Result<Option<Baseline>, RecorderError> {
        let Some(git) = &self.environment.git else {
            return Ok(None);
        };
        let repository = if let Some(repository) = self
            .repositories
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&paths.cwd)
            .cloned()
        {
            Some(repository)
        } else {
            let scratch = self.scratch()?;
            match locate_git_workspace(git, &paths.cwd, scratch).await? {
                Some(workspace) => {
                    let repository = Arc::new(Repository {
                        git: git.clone(),
                        workspace,
                    });
                    self.repositories
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(paths.cwd.clone(), Arc::clone(&repository));
                    Some(repository)
                }
                None => None,
            }
        };
        let Some(repository) = repository else {
            return Ok(None);
        };
        let tree = snapshot_tree(&repository.git, &repository.workspace, None).await?;
        Ok(Some(Baseline { repository, tree }))
    }

    fn scratch(&self) -> Result<PathBuf, RecorderError> {
        let mut scratch = self.scratch.lock().unwrap_or_else(PoisonError::into_inner);
        if scratch.is_none() {
            std::fs::create_dir_all(&self.environment.temp_root)?;
            *scratch = Some(
                tempfile::Builder::new()
                    .prefix("dsh-workspace-changes-")
                    .tempdir_in(&self.environment.temp_root)?,
            );
        }
        Ok(scratch
            .as_ref()
            .map(|directory| directory.path().to_path_buf())
            .unwrap_or_default())
    }

    async fn read_side(&self, source: &ContentSource) -> Result<Side, RecorderError> {
        match source {
            ContentSource::Absent => Ok(Side::Absent),
            ContentSource::File(path) => Ok(Side::Text(std::fs::read_to_string(path)?)),
            ContentSource::Snapshot {
                repository,
                tree,
                path,
            } => {
                let Some(blob) =
                    tree_blob(&repository.git, &repository.workspace, tree, path, None).await?
                else {
                    return Ok(Side::Absent);
                };
                if blob.size > self.environment.max_file_bytes as u64 {
                    return Ok(Side::Oversized);
                }
                let text = blob_text(
                    &repository.git,
                    &repository.workspace,
                    &blob.oid,
                    self.environment.max_file_bytes,
                    None,
                )
                .await?;
                Ok(Side::Text(text))
            }
        }
    }
}

enum Side {
    Absent,
    Oversized,
    Text(String),
}

fn capture_source(capture: &Capture) -> ContentSource {
    match capture {
        Capture::Absent => ContentSource::Absent,
        Capture::File { file, .. } => ContentSource::File(file.clone()),
        Capture::Oversized => ContentSource::Absent,
    }
}

fn home_directory() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
}
