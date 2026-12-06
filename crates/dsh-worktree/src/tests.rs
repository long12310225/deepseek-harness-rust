use super::*;
use dsh_agent::{Agent, AgentId};
use dsh_session::{SessionHandle, SessionHeader, SessionStore};
use dsh_types::SessionId;
use dsh_working_directory::WorkingDirectoryService;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tempfile::TempDir;

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_PARAMETERS", "")
        .env("GIT_CONFIG_COUNT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

fn git_status(cwd: &Path) -> std::process::Output {
    Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null", "status", "--porcelain"])
        .current_dir(cwd)
        .output()
        .expect("git status")
}

fn simplify(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp");
        let root = simplify(std::fs::canonicalize(temp.path()).expect("canonical"));
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "core.autocrlf", "false"]);
        git(&root, &["config", "user.name", "Worktree fixture"]);
        git(&root, &["config", "user.email", "worktree@example.invalid"]);
        git(&root, &["config", "commit.gpgSign", "false"]);
        std::fs::write(root.join("tracked.txt"), "initial\n").expect("write");
        git(&root, &["add", "tracked.txt"]);
        git(&root, &["commit", "-m", "initial"]);
        Self { _temp: temp, root }
    }
}

fn agent_at(id: &str, cwd: &Path) -> Agent {
    let mut header = SessionHeader::new(SessionId::new(id), 0);
    header.cwd = Some(cwd.to_string_lossy().into_owned());
    Agent::new(
        AgentId::new("agent"),
        SessionHandle::new(SessionStore::new(header)),
    )
}

fn service(root: &Path) -> WorktreeService {
    service_with(root, WorktreeConfig::default())
}

fn service_with(root: &Path, config: WorktreeConfig) -> WorktreeService {
    let working_directory =
        Arc::new(WorkingDirectoryService::new(root).expect("working directory"));
    WorktreeService::new(config, working_directory).expect("worktree service")
}

fn created_record(agent: &Agent) -> CreatedWorktree {
    let event = agent
        .session
        .snapshot()
        .events
        .into_iter()
        .find(|event| event.event_type == CREATED_RECORD)
        .expect("created record");
    assert!(event.ignorable);
    serde_json::from_value(event.data).expect("created payload")
}

#[tokio::test]
async fn create_pins_head_preserves_source_edits_enters_the_branch_and_ignores_the_pool() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let base_commit = git(root, &["rev-parse", "HEAD"]);
    std::fs::write(root.join("tracked.txt"), "unstaged\n").expect("edit");
    let before = git_status(root).stdout;
    let agent = agent_at("session", root);
    let service = service(root);

    let created = service
        .create(&agent, CreateWorktreeRequest::default())
        .await
        .expect("create");

    assert_eq!(
        created.path,
        root.join(".agents/worktrees").join(&created.branch)
    );
    assert_eq!(created.base_commit, base_commit);
    assert_eq!(created.repository_root, *root);
    assert_eq!(
        git(&created.path, &["symbolic-ref", "--short", "HEAD"]),
        created.branch
    );
    assert_eq!(
        std::fs::read_to_string(created.path.join("tracked.txt")).expect("checkout"),
        "initial\n"
    );
    assert_eq!(
        String::from_utf8(git_status(root).stdout).expect("utf8"),
        String::from_utf8(before).expect("utf8")
    );
    assert_eq!(
        std::fs::read_to_string(root.join(".agents/worktrees/.gitignore")).expect("ignore"),
        "*\n"
    );
    assert_eq!(
        git(root, &["check-ignore", ".agents/worktrees/.gitignore"]),
        ".agents/worktrees/.gitignore"
    );
    assert_eq!(
        service.working_directory().get(&agent.session),
        created.path
    );

    let exited = service.exit(&agent, None).await.expect("exit");
    assert_eq!(exited, ExitedWorktree::Created(created_record(&agent)));
    assert_eq!(service.working_directory().get(&agent.session), *root);
    assert_eq!(
        git(root, &["rev-parse", created.branch.as_str()]),
        base_commit
    );
}

#[tokio::test]
async fn nested_worktrees_exit_to_the_checkout_they_were_created_in() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session", root);
    let service = service(root);

    let outer = service
        .create(
            &agent,
            CreateWorktreeRequest {
                name: Some("outer".to_owned()),
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect("outer");
    let inner = service
        .create(
            &agent,
            CreateWorktreeRequest {
                name: Some("inner".to_owned()),
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect("inner");

    assert_eq!(inner.repository_root, outer.path);
    assert_eq!(
        service.exit(&agent, None).await.expect("inner exit"),
        ExitedWorktree::Created(created_record_at(&agent, &inner))
    );
    assert_eq!(service.working_directory().get(&agent.session), outer.path);
    assert_eq!(
        service.exit(&agent, None).await.expect("outer exit"),
        ExitedWorktree::Created(created_record_at(&agent, &outer))
    );
    assert_eq!(service.working_directory().get(&agent.session), *root);
    let error = service.exit(&agent, None).await.expect_err("third exit");
    assert_eq!(error.code(), "WORKTREE_NOT_ENTERED");
    assert!(inner.path.exists());
}

fn created_record_at(agent: &Agent, expected: &CreatedWorktree) -> CreatedWorktree {
    let events = agent.session.snapshot().events;
    events
        .into_iter()
        .filter(|event| event.event_type == CREATED_RECORD)
        .map(|event| serde_json::from_value::<CreatedWorktree>(event.data).expect("payload"))
        .find(|record| record.path == expected.path)
        .expect("record")
}

#[tokio::test]
async fn enter_records_an_existing_worktree_and_exits_to_the_source_checkout() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let path = root.join(".agents/worktrees/other");
    std::fs::create_dir_all(path.parent().expect("pool")).expect("pool");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "other",
            path.to_str().expect("utf8"),
        ],
    );
    std::fs::write(path.join("local.txt"), "kept\n").expect("local");
    let before = git(root, &["worktree", "list", "--porcelain"]);
    let agent = agent_at("session", root);
    let service = service(root);

    let entered = service
        .enter(
            &agent,
            EnterWorktreeRequest {
                name: "other".to_owned(),
            },
            None,
        )
        .await
        .expect("enter");

    assert_eq!(entered.path, path);
    assert_eq!(entered.branch.as_deref(), Some("other"));
    assert_eq!(entered.repository_root, *root);
    assert_eq!(service.working_directory().get(&agent.session), path);
    assert_eq!(git(root, &["worktree", "list", "--porcelain"]), before);
    assert_eq!(
        std::fs::read_to_string(path.join("local.txt")).expect("local"),
        "kept\n"
    );
    let record = agent
        .session
        .snapshot()
        .events
        .into_iter()
        .find(|event| event.event_type == ENTERED_RECORD)
        .expect("entered record");
    assert!(record.ignorable);

    assert_eq!(
        service.exit(&agent, None).await.expect("exit"),
        ExitedWorktree::Entered(entered)
    );
    let error = service.exit(&agent, None).await.expect_err("again");
    assert_eq!(error.code(), "WORKTREE_NOT_ENTERED");
}

#[tokio::test]
async fn enter_refuses_names_outside_the_pool_and_unregistered_directories() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session", root);
    let service = service(root);
    std::fs::create_dir_all(root.join(".agents/worktrees/unregistered")).expect("dir");

    for name in ["../elsewhere", "a//b", "unregistered"] {
        let error = service
            .enter(
                &agent,
                EnterWorktreeRequest {
                    name: name.to_owned(),
                },
                None,
            )
            .await
            .expect_err("refused");
        assert!(
            matches!(
                error.code(),
                "WORKTREE_INVALID_ARGUMENT" | "WORKTREE_NOT_FOUND"
            ),
            "{name}: {error}"
        );
    }
    assert_eq!(service.working_directory().get(&agent.session), *root);
}

#[cfg(unix)]
#[tokio::test]
async fn enter_refuses_a_link_that_leaves_the_pool() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let outside = root.join("outside");
    std::fs::create_dir(&outside).expect("outside");
    let pool = root.join(".agents/worktrees");
    std::fs::create_dir_all(&pool).expect("pool");
    std::os::unix::fs::symlink(&outside, pool.join("leaving")).expect("symlink");
    let agent = agent_at("session", root);
    let service = service(root);

    let error = service
        .enter(
            &agent,
            EnterWorktreeRequest {
                name: "leaving".to_owned(),
            },
            None,
        )
        .await
        .expect_err("outside");
    assert_eq!(error.code(), "WORKTREE_NOT_FOUND");
}

#[tokio::test]
async fn create_rejects_an_existing_branch_or_path() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session", root);
    let service = service(root);
    git(root, &["branch", "taken"]);
    let branch = service
        .create(
            &agent,
            CreateWorktreeRequest {
                name: Some("taken".to_owned()),
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect_err("branch");
    assert_eq!(branch.code(), "WORKTREE_ALREADY_EXISTS");
    assert!(
        branch
            .message()
            .contains("worktree branch already exists: taken")
    );

    std::fs::create_dir_all(root.join(".agents/worktrees/existing")).expect("path");
    let path = service
        .create(
            &agent,
            CreateWorktreeRequest {
                name: Some("existing".to_owned()),
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect_err("path");
    assert_eq!(path.code(), "WORKTREE_ALREADY_EXISTS");
    assert!(path.message().contains("worktree path already exists"));
}

#[tokio::test]
async fn restore_recreates_the_recorded_checkout_and_reports_a_lost_branch() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session", root);
    let service = service(root);
    let created = service
        .create(
            &agent,
            CreateWorktreeRequest {
                name: Some("topic".to_owned()),
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect("create");
    service.exit(&agent, None).await.expect("exit");
    let request = RestoreWorktreeRequest {
        path: created.path.clone(),
        branch: created.branch.clone(),
        base_commit: created.base_commit.clone(),
        repository_root: created.repository_root.clone(),
    };
    git(
        root,
        &[
            "worktree",
            "remove",
            "--",
            created.path.to_str().expect("utf8"),
        ],
    );

    let restored = service
        .restore(&agent, request.clone())
        .await
        .expect("restore");
    assert_eq!(
        restored,
        RestoredWorktree {
            path: created.path.clone(),
            branch_recreated: false,
        }
    );
    assert_eq!(
        std::fs::read_to_string(created.path.join("tracked.txt")).expect("checkout"),
        "initial\n"
    );

    git(
        root,
        &[
            "worktree",
            "remove",
            "--",
            created.path.to_str().expect("utf8"),
        ],
    );
    git(root, &["branch", "-D", "topic"]);
    let restored = service
        .restore(&agent, request)
        .await
        .expect("restore again");
    assert!(restored.branch_recreated);
    assert_eq!(git(root, &["rev-parse", "topic"]), created.base_commit);
}

#[tokio::test]
async fn create_honors_the_configured_location_and_name_prefix() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("plain-session", root);
    let service = service_with(
        root,
        WorktreeConfig {
            directory: "checkouts".to_owned(),
            name_prefix: "task-".to_owned(),
            ..WorktreeConfig::default()
        },
    );

    let created = service
        .create(&agent, CreateWorktreeRequest::default())
        .await
        .expect("create");

    assert!(created.branch.starts_with("task-"));
    assert_eq!(created.branch.len(), "task-".len() + 8);
    assert_eq!(created.path, root.join("checkouts").join(&created.branch));
    assert_eq!(
        std::fs::read_to_string(root.join("checkouts/.gitignore")).expect("ignore"),
        "*\n"
    );
}

#[tokio::test]
async fn names_use_the_uuid_prefix_of_the_session_id() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session-6b1f02c4-1234-5678-9abc-def012345678", root);
    let service = service(root);

    let created = service
        .create(&agent, CreateWorktreeRequest::default())
        .await
        .expect("create");

    assert!(
        created.branch.starts_with("dsh-6b1f02c4-"),
        "{}",
        created.branch
    );
    assert_eq!(created.branch.len(), "dsh-6b1f02c4-".len() + 4);
}

#[tokio::test]
async fn create_reports_the_prepare_then_checkout_phase() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session", root);
    let service = service(root);
    let phases = std::sync::Mutex::new(Vec::new());
    let record = |phase: CreateWorktreePhase| {
        phases
            .lock()
            .expect("phases")
            .push((phase, phase.as_str().to_owned()));
    };

    service
        .create_with_phase(
            &agent,
            CreateWorktreeRequest::default(),
            None,
            Some(&record),
        )
        .await
        .expect("create");

    let phases = phases.into_inner().expect("phases");
    assert_eq!(
        phases,
        vec![
            (CreateWorktreePhase::Prepare, "prepare".to_owned()),
            (CreateWorktreePhase::Checkout, "checkout".to_owned()),
        ]
    );
}

#[tokio::test]
async fn create_rejects_invalid_names_and_fetch_requests() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session", root);
    let service = service(root);

    let name = service
        .create(
            &agent,
            CreateWorktreeRequest {
                name: Some("../escape".to_owned()),
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect_err("name");
    assert_eq!(name.code(), "WORKTREE_INVALID_ARGUMENT");

    let empty = service
        .create(
            &agent,
            CreateWorktreeRequest {
                from: Some(String::new()),
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect_err("from");
    assert_eq!(empty.code(), "WORKTREE_INVALID_ARGUMENT");

    let fetch = service
        .create(
            &agent,
            CreateWorktreeRequest {
                from: Some("HEAD".to_owned()),
                fetch: true,
                ..CreateWorktreeRequest::default()
            },
        )
        .await
        .expect_err("fetch");
    assert_eq!(fetch.code(), "WORKTREE_INVALID_ARGUMENT");
    assert!(fetch.message().contains("remote-tracking branch"));
}

#[tokio::test]
async fn disposal_rejects_later_operations() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let agent = agent_at("session", root);
    let service = service(root);
    service.dispose();

    let error = service
        .create(&agent, CreateWorktreeRequest::default())
        .await
        .expect_err("disposed");
    assert_eq!(error.code(), "WORKTREE_UNAVAILABLE");
}
