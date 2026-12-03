use super::*;
use std::path::{Path, PathBuf};

#[test]
fn display_prefers_cwd_then_repository_then_home_then_absolute() {
    let cwd = Path::new("/home/u/proj/pkg");
    let root = Path::new("/home/u/proj");
    let home = Path::new("/home/u");
    assert_eq!(
        display_path_of(Path::new("/home/u/proj/pkg/src/a.ts"), cwd, root, home),
        "src/a.ts"
    );
    assert_eq!(
        display_path_of(Path::new("/home/u/proj/other/b.ts"), cwd, root, home),
        "../other/b.ts"
    );
    assert_eq!(
        display_path_of(Path::new("/home/u/.zshrc"), cwd, root, home),
        "~/.zshrc"
    );
    assert_eq!(
        display_path_of(Path::new("/etc/hosts"), cwd, root, home),
        "/etc/hosts"
    );
    assert_eq!(
        display_path_of(Path::new("/home/u/.zshrc"), cwd, root, Path::new("")),
        "/home/u/.zshrc"
    );
}

#[test]
fn durable_paths_keep_cwd_relatives_and_absolute_elsewhere() {
    let cwd = Path::new("/home/u/proj/pkg");
    assert_eq!(
        durable_path_of(Path::new("/home/u/proj/pkg/a.ts"), cwd),
        "a.ts"
    );
    assert_eq!(
        durable_path_of(Path::new("/home/u/proj/b.ts"), cwd),
        "/home/u/proj/b.ts"
    );
}

#[test]
fn temporary_paths_match_raw_and_canonical_roots_without_prefix_false_positives() {
    let roots = default_temporary_roots();
    assert!(roots.iter().any(|root| root == Path::new("/tmp")));
    assert!(is_temporary_path(Path::new("/tmp/x"), &roots));
    assert!(!is_temporary_path(Path::new("/tmpfoo/x"), &roots));
    assert!(!is_temporary_path(Path::new("/home/u/x"), &roots));
    assert_eq!(
        temporary_roots(&[PathBuf::from("/definitely/missing/root")]),
        vec![PathBuf::from("/definitely/missing/root")]
    );
}

#[test]
fn canonical_path_resolves_missing_files_through_the_nearest_existing_ancestor() {
    let temp = tempfile::tempdir().expect("temp");
    let real = temp.path().join("real");
    std::fs::create_dir_all(real.join("nested")).expect("nested");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, temp.path().join("link")).expect("link");
    #[cfg(unix)]
    {
        let resolved = std::fs::canonicalize(&real).expect("canonical");
        assert_eq!(
            canonical_path(&temp.path().join("link/nested")),
            resolved.join("nested")
        );
        assert_eq!(
            canonical_path(&temp.path().join("link/nested/new.txt")),
            resolved.join("nested/new.txt")
        );
        assert_eq!(
            canonical_path(&temp.path().join("link/missing/deeper/new.txt")),
            resolved.join("missing/deeper/new.txt")
        );
    }
    assert_eq!(
        canonical_path(Path::new("/definitely/missing/root/file")),
        PathBuf::from("/definitely/missing/root/file")
    );
}

#[test]
fn compare_display_orders_parent_and_absolute_paths_first() {
    let mut values = ["src/b", "~/x", "../a", "/etc/h", "src/a"];
    values.sort_by(|left, right| compare_display(left, right));
    assert_eq!(values, ["../a", "/etc/h", "src/a", "src/b", "~/x"]);
    assert_eq!(compare_display("a", "a"), std::cmp::Ordering::Equal);
}

#[test]
fn parses_plain_binary_and_rename_records() {
    let output = [
        "3\t1\tsrc/a.ts",
        "-\t-\timg.png",
        "2\t0\t",
        "old.txt",
        "new.txt",
        "",
    ]
    .join("\0");
    assert_eq!(
        parse_numstat(&output).expect("numstat"),
        vec![
            NumstatEntry {
                path: "src/a.ts".to_owned(),
                old_path: None,
                added: 3,
                deleted: 1,
                binary: false,
            },
            NumstatEntry {
                path: "img.png".to_owned(),
                old_path: None,
                added: 0,
                deleted: 0,
                binary: true,
            },
            NumstatEntry {
                path: "new.txt".to_owned(),
                old_path: Some("old.txt".to_owned()),
                added: 2,
                deleted: 0,
                binary: false,
            },
        ]
    );
}

#[test]
fn empty_output_has_no_records() {
    assert!(parse_numstat("").expect("empty").is_empty());
}

#[test]
fn rejects_unterminated_and_malformed_records() {
    assert_eq!(
        parse_numstat("1\t1\ta.txt").expect_err("unterminated"),
        NumstatError::Unterminated
    );
    assert_eq!(
        parse_numstat("garbage\0").expect_err("record"),
        NumstatError::Record("garbage".to_owned())
    );
    assert_eq!(
        parse_numstat("1\t0\t\0old.txt\0").expect_err("rename"),
        NumstatError::Rename
    );
}

#[test]
fn keeps_tabs_inside_file_names() {
    let output = ["1\t0\ta\tb.txt", "2\t0\t", "old\tx", "new\ty", ""].join("\0");
    assert_eq!(
        parse_numstat(&output).expect("numstat"),
        vec![
            NumstatEntry {
                path: "a\tb.txt".to_owned(),
                old_path: None,
                added: 1,
                deleted: 0,
                binary: false,
            },
            NumstatEntry {
                path: "new\ty".to_owned(),
                old_path: Some("old\tx".to_owned()),
                added: 2,
                deleted: 0,
                binary: false,
            },
        ]
    );
    assert!(parse_numstat("1\ta.txt\0").is_err());
}

#[test]
fn yields_unified_hunks_with_context_and_counts_changed_lines() {
    let before = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"].join("\n");
    let after = ["a", "b", "c", "D", "e", "f", "g", "h", "i", "j", "k"].join("\n");
    let result = compare_text(Some(&before), Some(&after), 100);
    assert!(!result.coarse);
    assert_eq!((result.added, result.deleted), (2, 1));
    assert_eq!(
        result.hunks,
        vec![WorkspaceDiffHunk {
            old_start: 1,
            old_lines: 10,
            new_start: 1,
            new_lines: 11,
            lines: [
                " a", " b", " c", "-d", "+D", " e", " f", " g", " h", " i", " j", "+k"
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        }]
    );
    let far_before = format!("{before}\n{}end", "z\n".repeat(10));
    let far_after = format!("{after}\n{}END", "z\n".repeat(10));
    let far = compare_text(Some(&far_before), Some(&far_after), 100);
    assert_eq!(
        far.hunks
            .iter()
            .map(|hunk| (
                hunk.old_start,
                hunk.old_lines,
                hunk.new_start,
                hunk.new_lines
            ))
            .collect::<Vec<_>>(),
        vec![(1, 13, 1, 14), (18, 4, 19, 4)]
    );
}

#[test]
fn missing_sides_are_empty_and_an_unterminated_last_line_compares_by_content() {
    let created = compare_text(None, Some("x\ny\n"), 100);
    assert_eq!((created.added, created.deleted), (2, 0));
    assert_eq!(
        (
            created.hunks[0].old_start,
            created.hunks[0].old_lines,
            created.hunks[0].new_start,
            created.hunks[0].new_lines
        ),
        (1, 0, 1, 2)
    );
    let removed = compare_text(Some("x\n"), None, 100);
    assert_eq!((removed.added, removed.deleted), (0, 1));
    let appended = compare_text(Some("last"), Some("last\nadded"), 100);
    assert_eq!((appended.added, appended.deleted), (1, 0));
    assert_eq!(
        compare_text(Some("same\n"), Some("same\n"), 100),
        Comparison {
            hunks: Vec::new(),
            coarse: false,
            added: 0,
            deleted: 0,
        }
    );
    assert_eq!(
        compare_text(None, None, 100),
        Comparison {
            hunks: Vec::new(),
            coarse: false,
            added: 0,
            deleted: 0,
        }
    );
}

#[test]
fn degrades_to_whole_file_replacement_once_the_deadline_passes() {
    let before = (0..4000)
        .map(|index| format!("old {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let after = (0..4000)
        .map(|index| format!("new {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let result = compare_text(Some(&before), Some(&after), 1);
    assert!(result.coarse);
    assert_eq!((result.added, result.deleted), (4000, 4000));
    assert_eq!(result.hunks.len(), 1);
    assert_eq!(
        (
            result.hunks[0].old_start,
            result.hunks[0].old_lines,
            result.hunks[0].new_start,
            result.hunks[0].new_lines
        ),
        (1, 4000, 1, 4000)
    );
    assert_eq!(
        result.hunks[0].lines.first().map(String::as_str),
        Some("-old 0")
    );
    assert_eq!(
        result.hunks[0].lines.last().map(String::as_str),
        Some("+new 3999")
    );
    let created = compare_text(None, Some(&format!("{after}\n{before}")), 1);
    assert!(created.coarse);
    assert_eq!(
        (
            created.added,
            created.deleted,
            created.hunks[0].old_start,
            created.hunks[0].old_lines,
            created.hunks[0].new_lines
        ),
        (8000, 0, 1, 0, 8000)
    );
}

#[test]
fn capture_stores_text_once_by_content_and_classifies_sides() {
    let root = tempfile::tempdir().expect("temp");
    let store = root.path().join("captures");
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(root.path().join(name), bytes).expect("write");
    };
    write("a.txt", b"one\ntwo\n");
    write("same.txt", b"one\ntwo\n");
    write("big.txt", &[b'x'; 17]);
    write("bin.dat", &[65, 0, 66]);
    write("edge.txt", &[b'y'; 16]);
    std::fs::create_dir(root.path().join("dir")).expect("dir");

    let a = capture_file(&root.path().join("a.txt"), &store, 16)
        .expect("capture")
        .expect("present");
    let same = capture_file(&root.path().join("same.txt"), &store, 16)
        .expect("capture")
        .expect("present");
    assert_eq!(a, same);
    let Capture::File { file, binary } = &a else {
        panic!("expected a stored copy");
    };
    assert!(!binary);
    assert_eq!(std::fs::read(file).expect("read"), b"one\ntwo\n");
    assert_eq!(std::fs::read_dir(&store).expect("dir").count(), 1);

    assert_eq!(
        capture_file(&root.path().join("big.txt"), &store, 16).expect("capture"),
        Some(Capture::Oversized)
    );
    assert_eq!(
        capture_file(&root.path().join("missing.txt"), &store, 16).expect("capture"),
        Some(Capture::Absent)
    );
    let binary_capture = capture_file(&root.path().join("bin.dat"), &store, 16)
        .expect("capture")
        .expect("present");
    assert!(matches!(binary_capture, Capture::File { binary: true, .. }));
    assert_eq!(
        capture_file(&root.path().join("dir"), &store, 16).expect("capture"),
        None
    );
    assert!(matches!(
        capture_file(&root.path().join("edge.txt"), &store, 16).expect("capture"),
        Some(Capture::File { .. })
    ));
}

#[test]
fn same_capture_only_matches_absent_or_equal_content_copies() {
    let a = Capture::File {
        file: PathBuf::from("/store/a"),
        binary: false,
    };
    let same = Capture::File {
        file: PathBuf::from("/store/a"),
        binary: true,
    };
    assert!(same_capture(&Capture::Absent, &Capture::Absent));
    assert!(!same_capture(&Capture::Absent, &Capture::Oversized));
    assert!(same_capture(&a, &same));
    assert!(!same_capture(
        &a,
        &Capture::File {
            file: PathBuf::from("/store/b"),
            binary: false,
        }
    ));
    assert!(!same_capture(&Capture::Oversized, &Capture::Oversized));
    assert!(!same_capture(&Capture::Oversized, &a));
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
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

fn runner() -> GitRunner {
    GitRunner::new("git", GitLimits::default())
}

async fn repo() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("temp");
    git(temp.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(temp.path().join("a.txt"), "one\ntwo\n").expect("a");
    std::fs::create_dir(temp.path().join("dir")).expect("dir");
    std::fs::write(temp.path().join("dir/inner.txt"), "inner\n").expect("inner");
    std::fs::write(temp.path().join("a[1].txt"), "bracket\n").expect("bracket");
    std::fs::write(temp.path().join("ignored.txt"), "ignored\n").expect("ignored");
    std::fs::write(temp.path().join(".gitignore"), "ignored.txt\n").expect("ignore");
    temp
}

#[tokio::test]
async fn git_runner_reports_timeouts_and_aborts_and_runs_commands() {
    let temp = tempfile::tempdir().expect("temp");
    let slow = GitRunner::new(
        "sh",
        GitLimits {
            timeout_ms: 1,
            output_max_bytes: 1024,
        },
    );
    let timeout = slow
        .run(
            &["-c".to_owned(), "sleep 5".to_owned()],
            &GitRunOptions::new(temp.path()),
        )
        .await
        .expect_err("timeout");
    assert_eq!(timeout.code, "GIT_TIMEOUT");
    assert!(timeout.message.contains("timed out after 1ms"));

    let token = tokio_util::sync::CancellationToken::new();
    token.cancel();
    let aborted = runner()
        .run(
            &["--version".to_owned()],
            &GitRunOptions::new(temp.path()).with_cancellation(token),
        )
        .await
        .expect_err("aborted");
    assert_eq!(aborted.code, "GIT_ABORTED");
    assert!(aborted.message.contains("git --version was aborted"));

    let version = runner()
        .run(&["--version".to_owned()], &GitRunOptions::new(temp.path()))
        .await
        .expect("version");
    assert_eq!(version.exit_code, Some(0));
    assert!(version.stdout.contains("git version"));
}

#[tokio::test]
async fn locates_snapshots_blobs_diffs_links_and_ignores() {
    let repo = repo().await;
    let git = runner();
    let store = tempfile::tempdir().expect("store");
    let workspace = locate_git_workspace(&git, repo.path(), store.path().to_path_buf())
        .await
        .expect("locate")
        .expect("repository");
    assert_eq!(
        workspace.root,
        std::fs::canonicalize(repo.path()).expect("canonical")
    );

    let tree = snapshot_tree(&git, &workspace, None)
        .await
        .expect("snapshot");
    assert!((40..=64).contains(&tree.len()));

    let bracket = tree_blob(&git, &workspace, &tree, "a[1].txt", None)
        .await
        .expect("tree blob")
        .expect("blob");
    assert_eq!(bracket.size, 8);
    assert_eq!(
        blob_text(&git, &workspace, &bracket.oid, 64, None)
            .await
            .expect("blob text"),
        "bracket\n"
    );
    assert!(
        tree_blob(&git, &workspace, &tree, "dir", None)
            .await
            .expect("tree")
            .is_none()
    );
    assert!(
        tree_blob(&git, &workspace, &tree, "missing.txt", None)
            .await
            .expect("missing")
            .is_none()
    );
    assert!(
        gitlink_paths(&git, &workspace, None)
            .await
            .expect("links")
            .is_empty()
    );
    let ignored = ignored_paths(
        &git,
        &workspace,
        &["ignored.txt".to_owned(), "a[1].txt".to_owned()],
        None,
    )
    .await
    .expect("ignored");
    assert!(ignored.contains("ignored.txt"));
    assert!(!ignored.contains("a[1].txt"));

    std::fs::write(repo.path().join("a.txt"), "one\nTWO\n").expect("modify");
    std::fs::write(repo.path().join("new.txt"), "new\n").expect("new");
    let after = snapshot_tree(&git, &workspace, None)
        .await
        .expect("snapshot");
    let diff = diff_trees(&git, &workspace, &tree, &after, None)
        .await
        .expect("diff");
    let mut paths: Vec<&str> = diff.iter().map(|entry| entry.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(paths, vec!["a.txt", "new.txt"]);
}

#[tokio::test]
async fn snapshot_excludes_a_private_store_inside_the_work_tree() {
    let repo = repo().await;
    let git = runner();
    let scratch = repo.path().join(".snapshots");
    let workspace = locate_git_workspace(&git, repo.path(), scratch.clone())
        .await
        .expect("locate")
        .expect("repository");
    let before = snapshot_tree(&git, &workspace, None).await.expect("before");
    std::fs::write(scratch.join("loose-object"), "x").expect("loose");
    let after = snapshot_tree(&git, &workspace, None).await.expect("after");
    assert!(
        diff_trees(&git, &workspace, &before, &after, None)
            .await
            .expect("diff")
            .is_empty()
    );
}

#[tokio::test]
async fn locate_reports_outside_and_broken_repositories() {
    let temp = tempfile::tempdir().expect("temp");
    let git = runner();
    let store = tempfile::tempdir().expect("store");
    assert!(
        locate_git_workspace(&git, temp.path(), store.path().to_path_buf())
            .await
            .expect("locate")
            .is_none()
    );

    let repo = repo().await;
    let config = repo.path().join(".git/config");
    let original = std::fs::read_to_string(&config).expect("config");
    std::fs::write(
        &config,
        original.replace(
            "repositoryformatversion = 0",
            "repositoryformatversion = 99",
        ),
    )
    .expect("bad config");
    let error = locate_git_workspace(&git, repo.path(), store.path().to_path_buf())
        .await
        .expect_err("broken");
    assert_eq!(error.code, "GIT_FAILED");
    assert!(error.message.contains("git rev-parse failed"));
}

#[test]
fn summaries_sort_by_display_cap_files_and_sum_every_file() {
    let file = |display: &str, added: i64, deleted: i64| WorkspaceChangedFile {
        path: display.to_owned(),
        display: display.to_owned(),
        added,
        deleted,
        binary: false,
        oversized: false,
    };
    let summary = summary_of(
        7,
        "/ws".to_owned(),
        vec![file("src/b", 2, 0), file("../a", 1, 1), file("~/x", 3, 0)],
        2,
        Some(Snapshot {
            before: "a".repeat(40),
            after: "b".repeat(40),
        }),
    );
    assert_eq!(summary.total, 3);
    assert_eq!((summary.added, summary.deleted), (6, 1));
    assert_eq!(
        summary
            .files
            .iter()
            .map(|file| file.display.as_str())
            .collect::<Vec<_>>(),
        vec!["../a", "src/b"]
    );
    assert_eq!(summary.turn, 7);
    assert_eq!(summary.cwd, "/ws");
    assert!(summary.snapshot.is_some());
}

#[test]
fn changed_files_use_durable_and_display_paths_and_optional_flags() {
    let cwd = Path::new("/home/u/proj/pkg");
    let root = Path::new("/home/u/proj");
    let home = Path::new("/home/u");
    let file = changed_file(
        cwd,
        root,
        Path::new("/home/u/proj/other/b.ts"),
        home,
        4,
        0,
        true,
        false,
    );
    assert_eq!(file.path, "/home/u/proj/other/b.ts");
    assert_eq!(file.display, "../other/b.ts");
    assert!(file.binary);
    assert!(!file.oversized);
    let value = serde_json::to_value(&file).expect("json");
    assert_eq!(value["binary"], serde_json::json!(true));
    assert!(value.get("oversized").is_none());
}

#[test]
fn comparisons_shape_text_binary_and_oversized_results() {
    let text = text_diff(
        "a.ts".to_owned(),
        "a.ts".to_owned(),
        Some("one\ntwo\n"),
        Some("one\nTWO\n"),
        100,
    );
    let value = serde_json::to_value(&text).expect("json");
    assert_eq!(value["kind"], serde_json::json!("text"));
    assert_eq!(value["before"], serde_json::json!(true));
    assert_eq!(value["after"], serde_json::json!(true));
    assert_eq!(value["coarse"], serde_json::json!(false));
    assert_eq!(value["hunks"][0]["oldStart"], serde_json::json!(1));

    let created = text_diff("new".to_owned(), "new".to_owned(), None, Some("x\n"), 100);
    match created {
        WorkspaceFileDiff::Text { before, after, .. } => {
            assert!(!before);
            assert!(after);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        serde_json::to_value(refused_diff("b".to_owned(), "b".to_owned(), true)).expect("json")["kind"],
        serde_json::json!("binary")
    );
    assert_eq!(
        serde_json::to_value(refused_diff("o".to_owned(), "o".to_owned(), false)).expect("json")["kind"],
        serde_json::json!("oversized")
    );
}

fn session_at(cwd: &Path) -> dsh_session::SessionHandle {
    let mut header = dsh_session::SessionHeader::new(dsh_types::SessionId::new("recorder"), 0);
    header.cwd = Some(cwd.to_string_lossy().into_owned());
    dsh_session::SessionHandle::new(dsh_session::SessionStore::new(header))
}

fn recorder_env(temp_root: &Path) -> RecorderEnvironment {
    RecorderEnvironment {
        git: Some(GitRunner::new("git", GitLimits::default())),
        temp_root: temp_root.to_path_buf(),
        max_files: 10,
        max_file_bytes: 1024,
        diff_timeout_ms: 100,
    }
}

#[tokio::test]
async fn records_captured_files_outside_a_repository() {
    let workspace = tempfile::tempdir().expect("workspace");
    let store = tempfile::tempdir().expect("store");
    let a = workspace.path().join("a.txt");
    std::fs::write(&a, "one\n").expect("write");
    let session = session_at(workspace.path());
    let recorder = TurnRecorder::new(
        workspace.path().to_string_lossy().into_owned(),
        recorder_env(store.path()),
    );
    recorder.start(1).await.expect("start");
    recorder.capture(a.clone()).await.expect("capture");
    std::fs::write(&a, "two\n").expect("modify");
    recorder.mark_tool_result(1, 9);
    let seq = recorder
        .stopping(&session, 1)
        .await
        .expect("stopping")
        .expect("recorded");
    let summary = recorder.summary(seq).expect("summary");
    assert_eq!(summary.turn, 1);
    assert_eq!(summary.total, 1);
    assert_eq!((summary.added, summary.deleted), (1, 1));
    assert_eq!(summary.files[0].path, "a.txt");
    assert_eq!(summary.files[0].display, "a.txt");
    let diff = recorder.diff(seq, 0).await.expect("diff").expect("text");
    match diff {
        WorkspaceFileDiff::Text {
            before,
            after,
            hunks,
            ..
        } => {
            assert!(before);
            assert!(after);
            assert_eq!(hunks.len(), 1);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(recorder.end(&session, 1).await.expect("end").is_none());
    recorder.dispose().await;
    assert!(recorder.summary(seq).is_none());
}

#[tokio::test]
async fn records_snapshot_diffs_and_ignored_captures() {
    let repo = repo().await;
    let store = tempfile::tempdir().expect("store");
    let session = session_at(repo.path());
    let recorder = TurnRecorder::new(
        repo.path().to_string_lossy().into_owned(),
        recorder_env(store.path()),
    );
    recorder.start(1).await.expect("start");
    std::fs::write(repo.path().join("a.txt"), "one\nTWO\n").expect("modify");
    recorder
        .capture(repo.path().join("ignored.txt"))
        .await
        .expect("capture");
    std::fs::write(repo.path().join("ignored.txt"), "changed\n").expect("ignored");
    recorder.mark_tool_result(1, 9);
    let seq = recorder
        .stopping(&session, 1)
        .await
        .expect("stopping")
        .expect("recorded");
    let summary = recorder.summary(seq).expect("summary");
    let mut displays: Vec<&str> = summary
        .files
        .iter()
        .map(|file| file.display.as_str())
        .collect();
    displays.sort_unstable();
    assert_eq!(displays, vec!["a.txt", "ignored.txt"]);
    assert!(summary.snapshot.is_some());
    let index = summary
        .files
        .iter()
        .position(|file| file.display == "a.txt")
        .expect("a");
    let diff = recorder
        .diff(seq, index)
        .await
        .expect("diff")
        .expect("text");
    assert!(matches!(diff, WorkspaceFileDiff::Text { .. }));
    recorder.dispose().await;
}

#[tokio::test]
async fn caps_files_and_totals_every_change() {
    let repo = repo().await;
    let store = tempfile::tempdir().expect("store");
    let session = session_at(repo.path());
    let mut env = recorder_env(store.path());
    env.max_files = 2;
    let recorder = TurnRecorder::new(repo.path().to_string_lossy().into_owned(), env);
    recorder.start(1).await.expect("start");
    for name in ["b.txt", "c.txt", "d.txt"] {
        std::fs::write(repo.path().join(name), "x\n").expect("write");
    }
    recorder.mark_tool_result(1, 3);
    let seq = recorder
        .stopping(&session, 1)
        .await
        .expect("stopping")
        .expect("recorded");
    let summary = recorder.summary(seq).expect("summary");
    assert_eq!(summary.total, 3);
    assert_eq!(summary.files.len(), 2);
}

#[tokio::test]
async fn empty_turns_record_nothing() {
    let workspace = tempfile::tempdir().expect("workspace");
    let store = tempfile::tempdir().expect("store");
    let session = session_at(workspace.path());
    let recorder = TurnRecorder::new(
        workspace.path().to_string_lossy().into_owned(),
        recorder_env(store.path()),
    );
    recorder.start(1).await.expect("start");
    assert!(
        recorder
            .stopping(&session, 1)
            .await
            .expect("stopping")
            .is_none()
    );
    recorder.mark_tool_result(1, 4);
    assert!(
        recorder
            .stopping(&session, 1)
            .await
            .expect("stopping")
            .is_none()
    );
    assert!(recorder.end(&session, 1).await.expect("end").is_none());
}
