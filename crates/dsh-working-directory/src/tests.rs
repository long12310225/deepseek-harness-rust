use super::*;
use dsh_agent::{Agent, AgentId};
use dsh_session::{SessionHandle, SessionHeader, SessionStore};
use dsh_types::SessionId;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct RecordingSink {
    notices: Mutex<Vec<String>>,
}

impl NoticeSink for RecordingSink {
    fn notice(&self, _session: &SessionHandle, text: String) {
        self.notices.lock().expect("notices").push(text);
    }
}

impl RecordingSink {
    fn taken(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.lock().expect("notices"))
    }
}

fn session_at(id: &str, cwd: Option<&Path>) -> SessionHandle {
    let mut header = SessionHeader::new(SessionId::new(id), 0);
    header.cwd = cwd.map(|path| path.to_string_lossy().into_owned());
    SessionHandle::new(SessionStore::new(header))
}

fn seeded_from(id: &str, cwd: &Path, events: &[dsh_session::SessionEvent]) -> SessionHandle {
    let mut header = SessionHeader::new(SessionId::new(id), 0);
    header.cwd = Some(cwd.to_string_lossy().into_owned());
    let mut store = SessionStore::new(header);
    for event in events {
        store
            .append(
                event.event_type.clone(),
                event.data.clone(),
                None,
                Vec::new(),
            )
            .expect("seed append");
    }
    SessionHandle::new(store)
}

fn agent(session: SessionHandle) -> Agent {
    Agent::new(AgentId::new("agent"), session)
}

fn canonical(path: &Path) -> PathBuf {
    simplify(std::fs::canonicalize(path).expect("canonical fixture"))
}

fn quote(path: &Path) -> String {
    serde_json::to_string(&path.to_string_lossy()).expect("quote")
}

fn changes(session: &SessionHandle) -> Vec<serde_json::Value> {
    session
        .snapshot()
        .events
        .into_iter()
        .filter(|event| event.event_type == WORKSPACE_ROOT_CHANGE)
        .map(|event| event.data)
        .collect()
}

#[tokio::test]
async fn set_moves_the_session_logs_the_change_and_keeps_the_header() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let child = root.join("child");
    std::fs::create_dir(&child).expect("child");
    let session = session_at("owner", Some(&root));
    let agent = agent(session.clone());
    let sink = Arc::new(RecordingSink::default());
    let service = WorkingDirectoryService::new(&root)
        .expect("service")
        .with_notice_sink(sink.clone());

    let moved = service.set(&agent, "child", None).await.expect("set");

    assert_eq!(moved, child);
    assert_eq!(service.get(&session), child);
    assert_eq!(
        session.header().cwd.as_deref(),
        Some(root.to_string_lossy().as_ref())
    );
    assert_eq!(
        changes(&session),
        vec![json!({"cwd": child.to_string_lossy()})]
    );
    assert_eq!(
        sink.taken(),
        vec![format!(
            "The working directory changed from {} to {}.",
            quote(&root),
            quote(&child)
        )]
    );
}

#[tokio::test]
async fn sessions_keep_independent_directories() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let child = root.join("child");
    std::fs::create_dir(&child).expect("child");
    let owner = session_at("owner", Some(&root));
    let sibling = session_at("sibling", Some(&root));
    let service = WorkingDirectoryService::new(&root).expect("service");

    service
        .set(&agent(owner.clone()), "child", None)
        .await
        .expect("set");

    assert_eq!(service.get(&owner), child);
    assert_eq!(service.get(&sibling), root);
}

#[tokio::test]
async fn get_folds_workspace_root_change_events() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let child = root.join("child");
    std::fs::create_dir(&child).expect("child");
    let owner = session_at("owner", Some(&root));
    let service = WorkingDirectoryService::new(&root).expect("service");
    service
        .set(&agent(owner.clone()), "child", None)
        .await
        .expect("set");

    let restored = seeded_from("restored", &root, &owner.snapshot().events);

    assert_eq!(service.get(&restored), child);
}

#[tokio::test]
async fn ensure_records_the_configured_fallback_for_a_session_without_origin() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let session = session_at("no-origin", None);
    let service = WorkingDirectoryService::new(&root).expect("service");

    let directory = service
        .ensure(&agent(session.clone()), None)
        .await
        .expect("ensure");

    assert_eq!(directory, root);
    assert_eq!(service.get(&session), root);
    assert_eq!(
        changes(&session),
        vec![json!({"cwd": root.to_string_lossy()})]
    );
}

#[tokio::test]
async fn ensure_restores_the_original_project_and_injects_the_recovery() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let temporary = root.join("temporary");
    std::fs::create_dir(&temporary).expect("temporary");
    let session = session_at("owner", Some(&root));
    let sink = Arc::new(RecordingSink::default());
    let service = WorkingDirectoryService::new(&root)
        .expect("service")
        .with_notice_sink(sink.clone());
    service
        .set(&agent(session.clone()), "temporary", None)
        .await
        .expect("set");
    sink.taken();
    std::fs::remove_dir(&temporary).expect("remove");

    let directory = service
        .ensure(&agent(session.clone()), None)
        .await
        .expect("ensure");

    assert_eq!(directory, root);
    assert_eq!(service.get(&session), root);
    assert_eq!(
        sink.taken(),
        vec![format!(
            "The working directory {} is unavailable. The working directory is now {}.",
            quote(&temporary),
            quote(&root)
        )]
    );
}

#[tokio::test]
async fn ensure_reports_a_missing_original_project() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let origin = root.join("origin");
    std::fs::create_dir(&origin).expect("origin");
    let session = session_at("removed-origin", Some(&origin));
    let service = WorkingDirectoryService::new(&root).expect("service");
    std::fs::remove_dir(&origin).expect("remove");

    let error = service
        .ensure(&agent(session.clone()), None)
        .await
        .expect_err("unavailable");

    assert_eq!(error.code(), "WORKING_DIRECTORY_UNAVAILABLE");
    assert!(error.message().contains("is also unavailable"));
    assert!(changes(&session).is_empty());
}

#[tokio::test]
async fn set_rejects_files_empty_paths_and_cancelled_changes() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    std::fs::write(root.join("file"), "").expect("file");
    let session = session_at("owner", Some(&root));
    let agent = agent(session.clone());
    let service = WorkingDirectoryService::new(&root).expect("service");

    let file = service.set(&agent, "file", None).await.expect_err("file");
    assert_eq!(file.code(), "WORKING_DIRECTORY_NOT_FOUND");
    let empty = service.set(&agent, "", None).await.expect_err("empty");
    assert_eq!(empty.code(), "WORKING_DIRECTORY_INVALID");
    let cancelled = tokio_util::sync::CancellationToken::new();
    cancelled.cancel();
    let error = service
        .set(&agent, "file", Some(&cancelled))
        .await
        .expect_err("cancelled");
    assert_eq!(error, WorkingDirectoryError::Cancelled);

    assert_eq!(service.get(&session), root);
    assert!(changes(&session).is_empty());
}

#[tokio::test]
async fn unchanged_reads_and_changes_are_free_of_notices() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let session = session_at("owner", Some(&root));
    let sink = Arc::new(RecordingSink::default());
    let service = WorkingDirectoryService::new(&root)
        .expect("service")
        .with_notice_sink(sink.clone());
    let agent = agent(session.clone());

    service.ensure(&agent, None).await.expect("ensure");
    service
        .set(&agent, &root.to_string_lossy(), None)
        .await
        .expect("set");

    assert!(changes(&session).is_empty());
    assert!(sink.taken().is_empty());
}

#[tokio::test]
async fn concurrent_relative_changes_serialize() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    std::fs::create_dir_all(root.join("a/b")).expect("tree");
    let session = session_at("owner", Some(&root));
    let agent = agent(session.clone());
    let service = WorkingDirectoryService::new(&root).expect("service");

    let (first, second) = tokio::join!(
        service.set(&agent, "a", None),
        service.set(&agent, "b", None)
    );

    assert_eq!(first.expect("first"), root.join("a"));
    assert_eq!(second.expect("second"), root.join("a/b"));
    assert_eq!(service.get(&session), root.join("a/b"));
}

#[tokio::test]
async fn a_relative_default_is_rejected() {
    let error = match WorkingDirectoryService::new("relative/project") {
        Ok(_) => panic!("relative default accepted"),
        Err(error) => error,
    };
    assert!(
        error
            .message()
            .contains("defaultDirectory must be absolute")
    );
}

#[tokio::test]
async fn ensure_recovers_a_session_without_origin_to_the_default() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let temporary = root.join("temporary");
    std::fs::create_dir(&temporary).expect("temporary");
    let session = session_at("no-origin", None);
    let sink = Arc::new(RecordingSink::default());
    let service = WorkingDirectoryService::new(&root)
        .expect("service")
        .with_notice_sink(sink.clone());
    let agent = agent(session.clone());
    service.set(&agent, "temporary", None).await.expect("set");
    sink.taken();
    std::fs::remove_dir(&temporary).expect("remove");

    let directory = service.ensure(&agent, None).await.expect("ensure");

    assert_eq!(directory, root);
    assert!(session.header().cwd.is_none());
    assert_eq!(
        sink.taken(),
        vec![format!(
            "The working directory {} is unavailable. The working directory is now {}.",
            quote(&temporary),
            quote(&root)
        )]
    );
}

#[tokio::test]
async fn context_text_quotes_the_directory() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path()).join("{{project}}");
    std::fs::create_dir(&root).expect("root");
    let session = session_at("owner", Some(&root));
    let service = WorkingDirectoryService::new(&root).expect("service");

    assert_eq!(
        service.context_text(&session),
        format!("Current working directory: {}.", quote(&root))
    );
}

#[tokio::test]
async fn disposal_rejects_later_operations() {
    let temp = tempfile::tempdir().expect("temp");
    let root = canonical(temp.path());
    let session = session_at("owner", Some(&root));
    let agent = agent(session);
    let service = WorkingDirectoryService::new(&root).expect("service");
    service.dispose();

    let ensure = service.ensure(&agent, None).await.expect_err("disposed");
    let set = service
        .set(&agent, &root.to_string_lossy(), None)
        .await
        .expect_err("disposed");
    assert_eq!(
        ensure,
        WorkingDirectoryError::Unavailable("working-directory service disposed".to_owned())
    );
    assert_eq!(set.code(), "WORKING_DIRECTORY_UNAVAILABLE");
}

fn simplify(path: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return std::path::PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return std::path::PathBuf::from(rest);
        }
    }
    path
}
