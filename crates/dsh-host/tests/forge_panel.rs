use std::sync::Arc;
use std::time::Duration;

use dsh_host::{ForgePanelRemotes, ForgePanelStreams, LiveSessions};
use dsh_web::{RemoteStreams, SessionSource};
use serde_json::json;

fn git_stdout(cwd: &std::path::Path, args: &[&str]) -> String {
    String::from_utf8(
        std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git")
            .stdout,
    )
    .expect("utf8")
}

fn git(cwd: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

#[tokio::test]
async fn follows_local_git_changes_without_the_sidecar() {
    let root = tempfile::tempdir().expect("repo");
    git(root.path(), &["init", "-q"]);
    std::fs::write(root.path().join("a.txt"), "one\n").expect("write");
    git(root.path(), &["add", "a.txt"]);
    git(
        root.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    std::fs::write(root.path().join("a.txt"), "one\ntwo\n").expect("write");

    let sessions = Arc::new(LiveSessions::new(None, None).expect("sessions"));
    let cwd = root.path().to_string_lossy().into_owned();
    SessionSource::create(
        &*sessions,
        &dsh_web::CreateSessionRequest {
            session_id: Some("forge-session".to_owned()),
            cwd: cwd.clone(),
            agent_preset: None,
        },
    )
    .expect("create");

    let remotes = ForgePanelRemotes::new(Arc::clone(&sessions));
    let diff = remotes
        .invoke_local(
            "localDiff",
            &json!({
                "sessionId": "forge-session",
                "scope": { "kind": "uncommitted" },
            }),
        )
        .await
        .expect("local method")
        .expect("diff");
    let files = diff["files"].as_array().expect("diff files");
    let file = files
        .iter()
        .find(|file| file["path"] == json!("a.txt"))
        .expect("a.txt diff");
    assert_eq!(file["additions"], json!(1));
    assert!(!file["hunks"].as_array().expect("hunks").is_empty());
    let digest = file["digest"].as_str().expect("digest").to_owned();
    let text = remotes
        .invoke_local(
            "localText",
            &json!({
                "sessionId": "forge-session",
                "scope": { "kind": "uncommitted" },
                "path": "a.txt",
            }),
        )
        .await
        .expect("local method")
        .expect("text");
    assert_eq!(text, json!("one\ntwo\n"));

    let bases = remotes
        .invoke_local(
            "worktreeBases",
            &json!({ "sessionId": "forge-session", "query": "" }),
        )
        .await
        .expect("local method")
        .expect("bases");
    let branch = git_stdout(root.path(), &["rev-parse", "--abbrev-ref", "HEAD"])
        .trim()
        .to_owned();
    assert_eq!(bases["current"]["name"], json!(branch));
    assert!(
        bases["local"]
            .as_array()
            .expect("local")
            .iter()
            .any(|row| row["name"] == json!(branch))
    );
    assert!(bases["remotes"].as_array().expect("remotes").is_empty());

    let streams = ForgePanelStreams::new(Arc::clone(&sessions));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let cancellation = streams
        .open(
            "forge-stream",
            "forgePanel",
            "follow",
            &json!({ "sessionId": "forge-session" }),
            sender,
        )
        .expect("open");
    let frame = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
        .await
        .expect("frame timeout")
        .expect("frame");
    cancellation.cancel();
    let state = &frame["value"];
    assert_eq!(state["checkout"]["state"], json!("ready"));
    assert_eq!(state["directory"], json!(cwd));
    let files = state["local"]["files"].as_array().expect("files");
    assert!(
        files.iter().any(|file| file["path"] == json!("a.txt")),
        "changed file missing: {state}"
    );
    let staged = remotes
        .invoke_local(
            "localWrite",
            &json!({
                "sessionId": "forge-session",
                "write": { "kind": "stage", "files": [{ "path": "a.txt", "digest": digest }] },
            }),
        )
        .await
        .expect("local method")
        .expect("stage");
    assert!(staged["undo"].is_string());
    let cached = git_stdout(root.path(), &["diff", "--cached", "--name-only"]);
    assert!(cached.contains("a.txt"), "staged: {cached:?}");
    assert!(!git_stdout(root.path(), &["diff", "--name-only"]).contains("a.txt"));
    let undo = staged["undo"].as_str().expect("undo tree").to_owned();
    remotes
        .invoke_local(
            "localWrite",
            &json!({
                "sessionId": "forge-session",
                "write": { "kind": "reindex", "tree": undo, "paths": ["a.txt"] },
            }),
        )
        .await
        .expect("local method")
        .expect("reindex");
    assert!(!git_stdout(root.path(), &["diff", "--cached", "--name-only"]).contains("a.txt"));
    assert!(git_stdout(root.path(), &["diff", "--name-only"]).contains("a.txt"));

    remotes
        .invoke_local(
            "localWrite",
            &json!({
                "sessionId": "forge-session",
                "write": { "kind": "unstage", "paths": ["a.txt"] },
            }),
        )
        .await
        .expect("local method")
        .expect("unstage");
    assert!(!git_stdout(root.path(), &["diff", "--cached", "--name-only"]).contains("a.txt"));
    assert!(git_stdout(root.path(), &["diff", "--name-only"]).contains("a.txt"));

    remotes
        .invoke_local(
            "localWrite",
            &json!({
                "sessionId": "forge-session",
                "write": { "kind": "restore", "files": [{ "path": "a.txt", "digest": digest }] },
            }),
        )
        .await
        .expect("local method")
        .expect("restore");
    assert!(!git_stdout(root.path(), &["diff", "--name-only"]).contains("a.txt"));
    assert_eq!(
        std::fs::read_to_string(root.path().join("a.txt"))
            .expect("read")
            .replace("\r\n", "\n"),
        "one\n"
    );
}
