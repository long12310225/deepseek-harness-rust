//! The connector CLI process executor over shell scripts.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsh_cli_account::{
    CliAccountError, CliCommandExecutor, CliLineSink, CliRunOptions, ProcessExecutor,
    ProcessExecutorOptions,
};
use tokio_util::sync::CancellationToken;

fn script(directory: &Path, body: &str) -> PathBuf {
    let path = directory.join("fixture-cli");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("mode");
    path
}

fn executor(path: &Path, timeout_ms: u64) -> ProcessExecutor {
    ProcessExecutor::new(ProcessExecutorOptions {
        program: "fixture".to_owned(),
        executable: path.to_path_buf(),
        command_timeout_ms: timeout_ms,
    })
}

async fn run(
    executor: &ProcessExecutor,
    options: CliRunOptions,
) -> Result<dsh_cli_account::CliCommandResult, CliAccountError> {
    executor
        .run(&["run".to_owned()], &CancellationToken::new(), options)
        .await
}

#[tokio::test]
async fn runs_a_command_and_reports_its_output_and_exit_code() {
    let directory = tempfile::tempdir().expect("temp");
    let path = script(
        directory.path(),
        "printf 'one\\ntwo\\n'\nprintf 'err\\n' >&2\nexit 7",
    );
    let result = run(&executor(&path, 5_000), CliRunOptions::default())
        .await
        .expect("run");
    assert_eq!(result.exit_code, Some(7));
    assert_eq!(result.stdout, "one\ntwo\n");
    assert_eq!(result.stderr, "err\n");
}

#[tokio::test]
async fn streams_lines_at_carriage_returns_and_at_exit() {
    let directory = tempfile::tempdir().expect("temp");
    let path = script(directory.path(), "printf 'one\\rtwo\\nthree'");
    let lines = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&lines);
    let sink: CliLineSink = Arc::new(move |_stream, line| {
        seen.lock().unwrap().push(line.to_owned());
    });
    run(
        &executor(&path, 5_000),
        CliRunOptions {
            awaits_user: false,
            on_line: Some(sink),
        },
    )
    .await
    .expect("run");
    assert_eq!(
        *lines.lock().unwrap(),
        vec!["one".to_owned(), "two".to_owned(), "three".to_owned()]
    );
}

#[tokio::test]
async fn keeps_only_the_stderr_tail() {
    let directory = tempfile::tempdir().expect("temp");
    let path = script(
        directory.path(),
        "head -c 5000 /dev/zero | tr '\\0' 'x' >&2\nprintf END >&2",
    );
    let result = run(&executor(&path, 5_000), CliRunOptions::default())
        .await
        .expect("run");
    assert!(result.stderr.len() <= 4096, "{}", result.stderr.len());
    assert!(result.stderr.ends_with("END"), "{}", result.stderr);
    assert_eq!(result.exit_code, Some(0));
}

#[tokio::test]
async fn rejects_stdout_above_the_cap() {
    let directory = tempfile::tempdir().expect("temp");
    let path = script(directory.path(), "head -c 1100000 /dev/zero | tr '\\0' 'x'");
    let error = run(&executor(&path, 5_000), CliRunOptions::default())
        .await
        .expect_err("overflow");
    assert_eq!(error.code, "CLI_ACCOUNT_OUTPUT");
    assert!(error.message.contains("output exceeded"));
}

#[tokio::test]
async fn times_out_a_command() {
    let directory = tempfile::tempdir().expect("temp");
    let path = script(directory.path(), "sleep 5");
    let started = std::time::Instant::now();
    let error = run(&executor(&path, 50), CliRunOptions::default())
        .await
        .expect_err("timeout");
    assert_eq!(error.code, "CLI_ACCOUNT_TIMEOUT");
    assert!(error.message.contains("timed out after 50ms"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn cancels_a_command_and_refuses_later_work_after_dispose() {
    let directory = tempfile::tempdir().expect("temp");
    let path = script(directory.path(), "sleep 5");
    let executor = Arc::new(executor(&path, 5_000));

    let token = CancellationToken::new();
    let running = {
        let executor = Arc::clone(&executor);
        let token = token.clone();
        let args = vec!["run".to_owned()];
        tokio::spawn(async move { executor.run(&args, &token, CliRunOptions::default()).await })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    token.cancel();
    let error = running.await.expect("task").expect_err("cancelled");
    assert_eq!(error.code, "CLI_ACCOUNT_CANCELLED");

    let running = {
        let executor = Arc::clone(&executor);
        let args = vec!["run".to_owned()];
        tokio::spawn(async move {
            executor
                .run(&args, &CancellationToken::new(), CliRunOptions::default())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    executor.dispose().await;
    let error = running.await.expect("task").expect_err("disposed");
    assert_eq!(error.code, "CLI_ACCOUNT_CANCELLED");
    let args = vec!["run".to_owned()];
    let error = executor
        .run(&args, &CancellationToken::new(), CliRunOptions::default())
        .await
        .expect_err("disposed");
    assert_eq!(error.code, "CLI_ACCOUNT_CANCELLED");
}

#[tokio::test]
async fn reports_a_signal_exit() {
    let directory = tempfile::tempdir().expect("temp");
    let path = script(directory.path(), "kill -TERM $$");
    let error = run(&executor(&path, 5_000), CliRunOptions::default())
        .await
        .expect_err("signal");
    assert_eq!(error.code, "CLI_ACCOUNT_OUTPUT");
    assert!(error.message.contains("exited with 15"), "{error}");
}

#[test]
fn names_a_command_for_diagnostics() {
    let executor = executor(Path::new("/bin/true"), 5_000);
    assert_eq!(
        executor.command_line(&["status".to_owned(), "--json".to_owned()]),
        "fixture status --json"
    );
}
