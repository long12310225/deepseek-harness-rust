//! Durable Workspace registry behind the `workspace` Remote namespace.
//!
//! Ports the wire behavior of `packages/workspace/workspace`
//! (`WorkspaceRegistry`/`WorkspaceEntity`) and the command mapping of
//! `packages/api/workspace-controller/src/commands.ts`: canonical-directory
//! identity, default basename title, newest-first registry order, a
//! registry-global archive and pin set, per-Workspace Session membership order,
//! and attach-time cwd validation.
//!
//! Storage deviation (D-109): the oracle keeps a storage-domain KV table; this
//! port keeps one atomic JSON document at `$DSH_HOME/workspaces.json` with the
//! same projected shape. Session activity checks (the oracle's
//! `workspace/session-active` refusal) are not composed yet, so
//! `archiveSession` archives a listed Session directly.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use dsh_web::{WorkspaceBaseline, WorkspaceFailure, WorkspaceSource, WorkspaceView};

/// One persisted registry record.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRecord {
    workspace_id: String,
    path: String,
    title: String,
    #[serde(default)]
    session_ids: Vec<String>,
    created_at: String,
    updated_at: String,
}

/// The persisted registry document.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceState {
    #[serde(default)]
    items: Vec<WorkspaceRecord>,
    #[serde(default)]
    archived_session_ids: Vec<String>,
    #[serde(default)]
    pinned_session_ids: Vec<String>,
}

/// The durable registry behind one Harness home.
pub struct WorkspaceStore {
    path: PathBuf,
    documents: Option<PathBuf>,
    state: Mutex<WorkspaceState>,
    changes: broadcast::Sender<Value>,
}

impl std::fmt::Debug for WorkspaceStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkspaceStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl WorkspaceStore {
    /// Open (loading, when present) the registry at one path.
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read or parsed.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| format!("workspace registry {}: {error}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => WorkspaceState::default(),
            Err(error) => {
                return Err(format!("workspace registry {}: {error}", path.display()));
            }
        };
        let (changes, _) = broadcast::channel(64);
        Ok(Self {
            path,
            documents: default_documents(),
            state: Mutex::new(state),
            changes,
        })
    }

    /// Override the default Workspace directory.
    #[must_use]
    pub fn with_documents(mut self, documents: impl Into<PathBuf>) -> Self {
        self.documents = Some(documents.into());
        self
    }

    /// Open the registry at `$DSH_HOME/workspaces.json`.
    ///
    /// # Errors
    ///
    /// The registry file cannot be loaded.
    pub fn at_home(home: &Path) -> Result<Self, String> {
        Self::open(home.join("workspaces.json"))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WorkspaceState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn persist(&self, state: &WorkspaceState) -> Result<(), WorkspaceFailure> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                WorkspaceFailure::new(
                    "gateway/internal",
                    format!("cannot create {}: {error}", parent.display()),
                    json!({}),
                )
            })?;
        }
        let text = serde_json::to_string_pretty(state).map_err(|error| {
            WorkspaceFailure::new(
                "gateway/internal",
                format!("cannot encode workspace registry: {error}"),
                json!({}),
            )
        })?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, format!("{text}\n")).map_err(|error| {
            WorkspaceFailure::new(
                "gateway/internal",
                format!("cannot write {}: {error}", temporary.display()),
                json!({}),
            )
        })?;
        std::fs::rename(&temporary, &self.path).map_err(|error| {
            WorkspaceFailure::new(
                "gateway/internal",
                format!("cannot replace {}: {error}", self.path.display()),
                json!({}),
            )
        })
    }

    fn publish(&self, value: Value) {
        let _ = self.changes.send(value);
    }

    fn view(record: &WorkspaceRecord) -> WorkspaceView {
        WorkspaceView {
            workspace_id: record.workspace_id.clone(),
            path: crate::paths::strip_windows_verbatim(PathBuf::from(&record.path))
                .to_string_lossy()
                .into_owned(),
            title: record.title.clone(),
            session_ids: record.session_ids.clone(),
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
        }
    }

    fn find(state: &WorkspaceState, workspace_id: &str) -> Option<usize> {
        state
            .items
            .iter()
            .position(|record| record.workspace_id == workspace_id)
    }

    fn not_found(workspace_id: &str) -> WorkspaceFailure {
        WorkspaceFailure::new(
            "workspace/not-found",
            format!("Workspace \"{workspace_id}\" not found"),
            json!({ "workspaceId": workspace_id }),
        )
    }

    fn touch(record: &mut WorkspaceRecord) {
        record.updated_at = iso_now();
    }
}

fn default_documents() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join("Documents"))
}

fn canonical_directory(path: &str) -> Result<String, WorkspaceFailure> {
    let candidate = Path::new(path);
    if !candidate.is_absolute() {
        return Err(WorkspaceFailure::new(
            "workspace/invalid-path",
            format!("cannot create a Workspace at \"{path}\": the path is not fully qualified"),
            json!({ "path": path }),
        ));
    }
    let canonical = std::fs::canonicalize(candidate)
        .map(crate::paths::strip_windows_verbatim)
        .map_err(|error| {
            WorkspaceFailure::new(
                "workspace/invalid-path",
                format!("cannot create a Workspace at \"{path}\": {error}"),
                json!({ "path": path }),
            )
        })?;
    if !canonical.is_dir() {
        return Err(WorkspaceFailure::new(
            "workspace/invalid-path",
            format!(
                "cannot create a Workspace at {}: the path is not a directory",
                canonical.display()
            ),
            json!({ "path": path }),
        ));
    }
    Ok(canonical.to_string_lossy().into_owned())
}

fn default_title(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.to_owned())
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

/// Format epoch milliseconds as an ISO-8601 UTC instant.
#[must_use]
pub fn iso_from_millis(millis: u64) -> String {
    let seconds = millis / 1000;
    let days = (seconds / 86_400) as i64;
    let remainder = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = remainder / 3_600;
    let minute = (remainder % 3_600) / 60;
    let second = remainder % 60;
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        millis % 1000
    )
}

fn iso_now() -> String {
    iso_from_millis(now_millis())
}

/// Convert days since the Unix epoch to a proleptic Gregorian civil date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

impl WorkspaceSource for WorkspaceStore {
    fn baseline(&self) -> WorkspaceBaseline {
        let state = self.lock();
        WorkspaceBaseline {
            items: state.items.iter().map(Self::view).collect(),
            archived_session_ids: state.archived_session_ids.clone(),
            pinned_session_ids: state.pinned_session_ids.clone(),
        }
    }

    fn initialize_default(&self) -> Result<Option<WorkspaceView>, WorkspaceFailure> {
        if std::env::var_os("DSH_DISABLE_DEFAULT_WORKSPACE").is_some() {
            return Ok(None);
        }
        // The desktop's first-use Workspace lives under the user's Documents
        // directory, matching the oracle's `deepseek-harness/default-workspace`.
        // `DSH_DEFAULT_WORKSPACE` pins an absolute path for isolated tests.
        let path = match std::env::var_os("DSH_DEFAULT_WORKSPACE") {
            Some(path) => PathBuf::from(path),
            None => {
                let Some(documents) = &self.documents else {
                    return Ok(None);
                };
                documents.join("deepseek-harness").join("default-workspace")
            }
        };
        let canonical = crate::paths::canonical(&path);
        {
            let state = self.lock();
            if let Some(record) = state.items.iter().find(|record| {
                canonical.as_ref().is_some_and(|canonical| {
                    crate::paths::strip_windows_verbatim(PathBuf::from(&record.path)) == *canonical
                })
            }) {
                return Ok(Some(Self::view(record)));
            }
            if !state.items.is_empty() {
                return Ok(None);
            }
        }
        std::fs::create_dir_all(&path).map_err(|error| {
            WorkspaceFailure::new(
                "gateway/internal",
                format!(
                    "cannot create default Workspace {}: {error}",
                    path.display()
                ),
                json!({}),
            )
        })?;
        let (workspace, _) = self.create(&path.to_string_lossy())?;
        Ok(Some(workspace))
    }

    fn create(&self, path: &str) -> Result<(WorkspaceView, bool), WorkspaceFailure> {
        let canonical = canonical_directory(path)?;
        let mut state = self.lock();
        if let Some(index) = state
            .items
            .iter()
            .position(|record| record.path == canonical)
        {
            return Ok((Self::view(&state.items[index]), false));
        }
        let now = iso_now();
        let record = WorkspaceRecord {
            workspace_id: uuid::Uuid::new_v4().to_string(),
            path: canonical,
            title: default_title(path),
            session_ids: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
        };
        state.items.insert(0, record.clone());
        self.persist(&state)?;
        let view = Self::view(&record);
        drop(state);
        self.publish(json!({ "type": "upsert", "workspace": view.clone() }));
        Ok((view, true))
    }

    fn rename(&self, workspace_id: &str, title: &str) -> Result<WorkspaceView, WorkspaceFailure> {
        let mut state = self.lock();
        let Some(index) = Self::find(&state, workspace_id) else {
            return Err(Self::not_found(workspace_id));
        };
        if state
            .items
            .iter()
            .any(|record| record.workspace_id != workspace_id && record.title == title)
        {
            return Err(WorkspaceFailure::new(
                "workspace/name-conflict",
                format!("Workspace name '{title}' is already in use"),
                json!({ "name": title }),
            ));
        }
        state.items[index].title = title.to_owned();
        Self::touch(&mut state.items[index]);
        let view = Self::view(&state.items[index]);
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "upsert", "workspace": view.clone() }));
        Ok(view)
    }

    fn delete(&self, workspace_id: &str) -> Result<(), WorkspaceFailure> {
        let mut state = self.lock();
        let Some(index) = Self::find(&state, workspace_id) else {
            return Err(Self::not_found(workspace_id));
        };
        state.items.remove(index);
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "remove", "workspaceId": workspace_id }));
        Ok(())
    }

    fn insert_before(
        &self,
        workspace_id: &str,
        before_workspace_id: Option<&str>,
    ) -> Result<Vec<String>, WorkspaceFailure> {
        let mut state = self.lock();
        let Some(index) = Self::find(&state, workspace_id) else {
            return Err(Self::not_found(workspace_id));
        };
        let moved = state.items.remove(index);
        let target = match before_workspace_id {
            Some(anchor) => {
                let Some(anchor_index) = Self::find(&state, anchor) else {
                    let position = index.min(state.items.len());
                    state.items.insert(position, moved);
                    return Err(Self::not_found(anchor));
                };
                anchor_index
            }
            None => state.items.len(),
        };
        state.items.insert(target, moved);
        let order: Vec<String> = state
            .items
            .iter()
            .map(|record| record.workspace_id.clone())
            .collect();
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "order", "workspaceIds": order.clone() }));
        Ok(order)
    }

    fn insert_session_before(
        &self,
        workspace_id: &str,
        session_id: &str,
        before_session_id: Option<&str>,
    ) -> Result<WorkspaceView, WorkspaceFailure> {
        let mut state = self.lock();
        let Some(index) = Self::find(&state, workspace_id) else {
            return Err(Self::not_found(workspace_id));
        };
        let record = &mut state.items[index];
        let move_failure = |message: String| {
            WorkspaceFailure::new(
                "workspace/move-invalid",
                message,
                json!({
                    "workspaceId": workspace_id,
                    "sessionId": session_id,
                    "beforeSessionId": before_session_id,
                }),
            )
        };
        let Some(session_index) = record
            .session_ids
            .iter()
            .position(|candidate| candidate == session_id)
        else {
            return Err(move_failure(format!(
                "cannot move session '{session_id}': the session is not accounted"
            )));
        };
        let moved = record.session_ids.remove(session_index);
        let target = match before_session_id {
            Some(anchor) => {
                let Some(anchor_index) = record
                    .session_ids
                    .iter()
                    .position(|candidate| candidate == anchor)
                else {
                    record.session_ids.insert(session_index, moved);
                    return Err(move_failure(format!(
                        "cannot move before session '{anchor}': the anchor is not accounted"
                    )));
                };
                anchor_index
            }
            None => record.session_ids.len(),
        };
        record.session_ids.insert(target, moved);
        Self::touch(record);
        let view = Self::view(record);
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "upsert", "workspace": view.clone() }));
        Ok(view)
    }

    fn archive_session(
        &self,
        session_id: &str,
        _stop_activity: bool,
    ) -> Result<Vec<String>, WorkspaceFailure> {
        let mut state = self.lock();
        state
            .pinned_session_ids
            .retain(|candidate| candidate != session_id);
        if !state
            .archived_session_ids
            .iter()
            .any(|candidate| candidate == session_id)
        {
            state.archived_session_ids.push(session_id.to_owned());
        }
        let archived = state.archived_session_ids.clone();
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "archived", "archivedSessionIds": archived.clone() }));
        Ok(archived)
    }

    fn unarchive_session(&self, session_id: &str) -> Result<Vec<String>, WorkspaceFailure> {
        let mut state = self.lock();
        state
            .archived_session_ids
            .retain(|candidate| candidate != session_id);
        let archived = state.archived_session_ids.clone();
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "archived", "archivedSessionIds": archived.clone() }));
        Ok(archived)
    }

    fn archive_all_sessions(
        &self,
        workspace_id: &str,
    ) -> Result<Option<Vec<String>>, WorkspaceFailure> {
        let mut state = self.lock();
        let Some(index) = Self::find(&state, workspace_id) else {
            return Ok(None);
        };
        let archived: std::collections::HashSet<String> =
            state.archived_session_ids.iter().cloned().collect();
        let candidates: Vec<String> = state.items[index]
            .session_ids
            .iter()
            .filter(|session_id| !archived.contains(*session_id))
            .cloned()
            .collect();
        if candidates.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let added: std::collections::HashSet<String> = candidates.iter().cloned().collect();
        state
            .pinned_session_ids
            .retain(|session_id| !added.contains(session_id));
        state
            .archived_session_ids
            .extend(candidates.iter().cloned());
        let all_archived = state.archived_session_ids.clone();
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "archived", "archivedSessionIds": all_archived }));
        Ok(Some(candidates))
    }

    fn pin_session(&self, session_id: &str) -> Result<Vec<String>, WorkspaceFailure> {
        let mut state = self.lock();
        if state
            .archived_session_ids
            .iter()
            .any(|candidate| candidate == session_id)
        {
            return Err(WorkspaceFailure::new(
                "gateway/bad-request",
                format!("cannot pin archived session '{session_id}'"),
                json!({}),
            ));
        }
        state
            .pinned_session_ids
            .retain(|candidate| candidate != session_id);
        state.pinned_session_ids.insert(0, session_id.to_owned());
        let pinned = state.pinned_session_ids.clone();
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "pinned", "pinnedSessionIds": pinned.clone() }));
        Ok(pinned)
    }

    fn unpin_session(&self, session_id: &str) -> Result<Vec<String>, WorkspaceFailure> {
        let mut state = self.lock();
        state
            .pinned_session_ids
            .retain(|candidate| candidate != session_id);
        let pinned = state.pinned_session_ids.clone();
        self.persist(&state)?;
        drop(state);
        self.publish(json!({ "type": "pinned", "pinnedSessionIds": pinned.clone() }));
        Ok(pinned)
    }

    fn attach_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        cwd: &str,
    ) -> Result<(), WorkspaceFailure> {
        let canonical = canonical_directory(cwd)?;
        let mut state = self.lock();
        let Some(index) = Self::find(&state, workspace_id) else {
            return Err(Self::not_found(workspace_id));
        };
        let record = &mut state.items[index];
        let record_canonical =
            canonical_directory(&record.path).unwrap_or_else(|_| record.path.clone());
        if canonical != record_canonical {
            return Err(WorkspaceFailure::new(
                "workspace/invalid-path",
                format!(
                    "cannot attach session '{session_id}' to workspace '{}': its cwd resolves to '{}'",
                    record.path, canonical
                ),
                json!({ "path": cwd }),
            ));
        }
        if !record
            .session_ids
            .iter()
            .any(|candidate| candidate == session_id)
        {
            record.session_ids.insert(0, session_id.to_owned());
            Self::touch(record);
            let view = Self::view(record);
            self.persist(&state)?;
            drop(state);
            self.publish(json!({ "type": "upsert", "workspace": view }));
        }
        Ok(())
    }

    fn path_of(&self, workspace_id: &str) -> Option<String> {
        let state = self.lock();
        Self::find(&state, workspace_id).map(|index| state.items[index].path.clone())
    }

    fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.changes.subscribe()
    }
}

/// Compose one registry for a host home.
///
/// # Errors
///
/// The registry file cannot be loaded.
/// Let the sidecar's workspace registry rebuild its memberships when it was
/// initialized before the persisted session headers were available.
///
/// The official `dsh-workspace` bootstrap runs only while `initialized` is
/// false. The sidecar can open it before session persistence finishes loading,
/// leaving every workspace with an empty `sessionIds` list forever. Resetting
/// the flag is safe and idempotent; the next sidecar boot groups sessions by
/// cwd again.
pub fn repair_sidecar_workspace_bootstrap(home: &Path) {
    let path = home.join("storages").join("workspace.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut value) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let initialized = value
        .pointer("/global/initialized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !initialized {
        return;
    }
    let all_empty = value
        .pointer("/tables/workspaces")
        .and_then(Value::as_object)
        .is_none_or(|workspaces| {
            workspaces.values().all(|workspace| {
                workspace
                    .get("sessionIds")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
            })
        });
    if !all_empty {
        return;
    }
    if let Some(global) = value.get_mut("global").and_then(Value::as_object_mut) {
        global.insert("initialized".to_owned(), Value::Bool(false));
    }
    if let Ok(serialized) = serde_json::to_string_pretty(&value) {
        let temporary = path.with_extension("json.tmp");
        if std::fs::write(&temporary, serialized + "\n").is_ok() {
            let _ = std::fs::rename(temporary, path);
        }
    }
}

pub fn workspace_store(home: &Path) -> Result<Arc<WorkspaceStore>, String> {
    WorkspaceStore::at_home(home).map(Arc::new)
}

/// Attach persisted Sessions whose cwd names a registered Workspace.
///
/// The sidecar can create Sessions outside the Rust host's `session/create`
/// path, so those Sessions never receive a workspace membership. The client
/// groups the sidebar by Workspace and otherwise hides them. This startup
/// reconciliation makes the durable history visible by cwd. It is idempotent
/// and returns how many memberships were added.
pub fn attach_sessions_to_workspaces(
    sessions: &dyn dsh_web::SessionSource,
    workspace: &dyn WorkspaceSource,
) -> usize {
    let Ok(summaries) = sessions.list() else {
        return 0;
    };
    let baseline = workspace.baseline();
    let mut attached = 0;
    for summary in summaries {
        let Some(cwd) = summary.cwd.as_deref() else {
            continue;
        };
        for item in &baseline.items {
            if workspace
                .attach_session(&item.workspace_id, &summary.session_id, cwd)
                .is_ok()
            {
                attached += 1;
            }
        }
    }
    attached
}

/// Compose one registry whose default Workspace is an explicit directory.
///
/// # Errors
///
/// The registry file cannot be loaded.
pub fn workspace_store_with_documents(
    home: &Path,
    documents: &Path,
) -> Result<Arc<WorkspaceStore>, String> {
    WorkspaceStore::at_home(home)
        .map(|store| store.with_documents(documents))
        .map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, WorkspaceStore) {
        let home = tempfile::tempdir().expect("home");
        let store = WorkspaceStore::at_home(home.path()).expect("store");
        (home, store)
    }

    #[test]
    fn formats_iso_instants() {
        assert_eq!(iso_from_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso_from_millis(1_700_000_000_123),
            "2023-11-14T22:13:20.123Z"
        );
    }

    #[test]
    fn creates_idempotently_with_the_default_title() {
        let directory = tempfile::tempdir().expect("dir");
        let project = directory.path().join("project");
        std::fs::create_dir(&project).expect("project");
        let (_home, store) = store();
        let path = project.to_string_lossy();
        let (created, was_created) = store.create(&path).expect("create");
        assert!(was_created);
        assert_eq!(created.title, "project");
        assert_eq!(
            created.path,
            crate::paths::canonical(&project)
                .expect("canonical")
                .to_string_lossy()
        );
        let (again, was_created) = store.create(&path).expect("again");
        assert!(!was_created);
        assert_eq!(again.workspace_id, created.workspace_id);
        assert_eq!(store.baseline().items.len(), 1);
    }

    #[test]
    fn initializes_the_default_workspace_under_documents() {
        let directory = tempfile::tempdir().expect("dir");
        let documents = directory.path().join("Documents");
        let home = tempfile::tempdir().expect("home");
        let store = WorkspaceStore::at_home(home.path())
            .expect("store")
            .with_documents(&documents);
        let first = store
            .initialize_default()
            .expect("init")
            .expect("workspace");
        assert_eq!(first.title, "default-workspace");
        assert_eq!(
            first.path,
            crate::paths::canonical(&documents.join("deepseek-harness/default-workspace"))
                .expect("canonical")
                .to_string_lossy()
        );
        let second = store
            .initialize_default()
            .expect("again")
            .expect("workspace");
        assert_eq!(second.workspace_id, first.workspace_id);
        assert_eq!(store.baseline().items.len(), 1);
    }

    #[test]
    fn a_missing_documents_directory_is_created_for_the_default_workspace() {
        let home = tempfile::tempdir().expect("home");
        let store = WorkspaceStore::at_home(home.path())
            .expect("store")
            .with_documents(home.path().join("missing"));
        let first = store
            .initialize_default()
            .expect("init")
            .expect("workspace");
        assert_eq!(first.title, "default-workspace");
    }

    #[test]
    fn rejects_relative_and_missing_directories() {
        let (_home, store) = store();
        assert_eq!(
            store.create("relative").unwrap_err().code,
            "workspace/invalid-path"
        );
        assert_eq!(
            store.create("/definitely/not/here/dsh").unwrap_err().code,
            "workspace/invalid-path"
        );
    }

    #[test]
    fn rename_validates_unknown_and_conflicts() {
        let directory = tempfile::tempdir().expect("dir");
        for name in ["one", "two"] {
            std::fs::create_dir(directory.path().join(name)).expect("dir");
        }
        let (_home, store) = store();
        let (one, _) = store
            .create(&directory.path().join("one").to_string_lossy())
            .expect("one");
        let (two, _) = store
            .create(&directory.path().join("two").to_string_lossy())
            .expect("two");
        assert_eq!(
            store.rename("missing", "x").unwrap_err().code,
            "workspace/not-found"
        );
        assert_eq!(
            store
                .rename(&one.workspace_id, &two.title)
                .unwrap_err()
                .code,
            "workspace/name-conflict"
        );
        let renamed = store.rename(&one.workspace_id, "renamed").expect("rename");
        assert_eq!(renamed.title, "renamed");
    }

    #[test]
    fn order_and_session_order_are_durable() {
        let directory = tempfile::tempdir().expect("dir");
        for name in ["a", "b"] {
            std::fs::create_dir(directory.path().join(name)).expect("dir");
        }
        let (home, store) = store();
        let (a, _) = store
            .create(&directory.path().join("a").to_string_lossy())
            .expect("a");
        let (b, _) = store
            .create(&directory.path().join("b").to_string_lossy())
            .expect("b");
        let order = store
            .insert_before(&a.workspace_id, Some(&b.workspace_id))
            .expect("order");
        assert_eq!(order, vec![a.workspace_id.clone(), b.workspace_id.clone()]);

        let a_path = directory.path().join("a");
        store
            .attach_session(&a.workspace_id, "s-1", &a_path.to_string_lossy())
            .expect("attach 1");
        store
            .attach_session(&a.workspace_id, "s-2", &a_path.to_string_lossy())
            .expect("attach 2");
        let view = store
            .insert_session_before(&a.workspace_id, "s-1", Some("s-2"))
            .expect("session order");
        assert_eq!(view.session_ids, vec!["s-1", "s-2"]);
        assert_eq!(
            store
                .insert_session_before(&a.workspace_id, "s-1", Some("nope"))
                .unwrap_err()
                .code,
            "workspace/move-invalid"
        );

        let reopened = WorkspaceStore::at_home(home.path()).expect("reopen");
        assert_eq!(reopened.baseline().items[0].workspace_id, a.workspace_id);
        assert_eq!(reopened.baseline().items[0].session_ids, vec!["s-1", "s-2"]);
    }

    #[test]
    fn attach_validates_the_cwd_against_the_workspace() {
        let directory = tempfile::tempdir().expect("dir");
        std::fs::create_dir(directory.path().join("a")).expect("a");
        std::fs::create_dir(directory.path().join("b")).expect("b");
        let (_home, store) = store();
        let (a, _) = store
            .create(&directory.path().join("a").to_string_lossy())
            .expect("a");
        let mismatch = store
            .attach_session(
                &a.workspace_id,
                "s-1",
                &directory.path().join("b").to_string_lossy(),
            )
            .unwrap_err();
        assert_eq!(mismatch.code, "workspace/invalid-path");
        store
            .attach_session(
                &a.workspace_id,
                "s-1",
                &directory.path().join("a").to_string_lossy(),
            )
            .expect("attach");
        assert_eq!(store.baseline().items[0].session_ids, vec!["s-1"]);
    }

    #[cfg(unix)]
    #[test]
    fn attaches_sessions_when_the_registered_path_is_a_symlink() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("dir");
        let target = directory.path().join("project");
        std::fs::create_dir(&target).expect("project");
        let link = directory.path().join("project-link");
        symlink(&target, &link).expect("symlink");
        let home = tempfile::tempdir().expect("home");
        let registry = json!({
            "items": [{
                "workspaceId": "ws-link",
                "path": link.to_string_lossy(),
                "title": "project",
                "sessionIds": [],
                "createdAt": "2026-01-01T00:00:00.000Z",
                "updatedAt": "2026-01-01T00:00:00.000Z"
            }],
            "archivedSessionIds": [],
            "pinnedSessionIds": []
        });
        std::fs::write(
            home.path().join("workspaces.json"),
            serde_json::to_string(&registry).expect("json"),
        )
        .expect("write");
        let store = WorkspaceStore::at_home(home.path()).expect("store");
        store
            .attach_session("ws-link", "s-link", &target.to_string_lossy())
            .expect("attach through symlinked workspace path");
        assert_eq!(store.baseline().items[0].session_ids, vec!["s-link"]);
    }

    #[test]
    fn archive_and_pin_sets_are_registry_global() {
        let (_home, store) = store();
        assert_eq!(store.pin_session("s-1").expect("pin"), vec!["s-1"]);
        assert_eq!(store.pin_session("s-2").expect("pin"), vec!["s-2", "s-1"]);
        assert_eq!(
            store.archive_session("s-1", false).expect("archive"),
            vec!["s-1"]
        );
        assert_eq!(store.baseline().pinned_session_ids, vec!["s-2"]);
        assert_eq!(
            store.pin_session("s-1").unwrap_err().code,
            "gateway/bad-request"
        );
        assert!(
            store
                .unarchive_session("s-1")
                .expect("unarchive")
                .is_empty()
        );
        assert!(store.unpin_session("s-2").expect("unpin").is_empty());
    }

    #[tokio::test]
    async fn mutations_publish_increments() {
        let directory = tempfile::tempdir().expect("dir");
        std::fs::create_dir(directory.path().join("a")).expect("a");
        let (_home, store) = store();
        let mut receiver = store.subscribe();
        store
            .create(&directory.path().join("a").to_string_lossy())
            .expect("create");
        let notice = receiver.recv().await.expect("increment");
        assert_eq!(notice["type"], "upsert");
    }
    #[test]
    fn attach_sessions_to_workspaces_reconciles_by_cwd() {
        let directory = tempfile::tempdir().expect("home");
        let path = directory.path().join("project");
        std::fs::create_dir_all(&path).expect("project");
        let sessions = dsh_web::MemorySessions::new();
        let created = dsh_web::SessionSource::create(
            &sessions,
            &dsh_web::CreateSessionRequest {
                session_id: Some("history".to_owned()),
                cwd: path.to_string_lossy().into_owned(),
                agent_preset: None,
            },
        )
        .expect("session");
        let workspace = super::workspace_store(directory.path()).expect("workspace");
        workspace.create(&path.to_string_lossy()).expect("create");
        assert_eq!(
            super::attach_sessions_to_workspaces(&sessions, workspace.as_ref()),
            1
        );
        assert_eq!(
            workspace.baseline().items[0].session_ids,
            vec![created.session_id]
        );
        assert_eq!(
            super::attach_sessions_to_workspaces(&sessions, workspace.as_ref()),
            1,
            "reconciliation stays idempotent"
        );
    }

    #[test]
    fn repairs_an_empty_sidecar_workspace_bootstrap() {
        let directory = tempfile::tempdir().expect("home");
        let storages = directory.path().join("storages");
        std::fs::create_dir_all(&storages).expect("storages");
        let path = storages.join("workspace.json");
        std::fs::write(
            &path,
            r#"{"global":{"initialized":true},"tables":{"workspaces":{"a":{"sessionIds":[]}}}}"#,
        )
        .expect("write");
        super::repair_sidecar_workspace_bootstrap(directory.path());
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        assert_eq!(value["global"]["initialized"], false);
    }
}
