#![cfg(unix)]

//! Running the GitHub CLI with limits, stdin, and a scrubbed environment.

use std::os::unix::fs::PermissionsExt;

use dsh_forge_github::{GhConfig, GhError, run_gh};
use tokio_util::sync::CancellationToken;

fn script(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("gh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("chmod");
    (directory, path)
}

fn config(path: &std::path::Path) -> GhConfig {
    GhConfig {
        gh_command: path.to_string_lossy().into_owned(),
        timeout_ms: 2_000,
        max_output_bytes: 4_096,
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[tokio::test]
async fn captures_the_exit_code_and_trims_final_newlines() {
    let (_directory, path) = script("printf 'out\\nline\\n'\nprintf 'err\\n' >&2\nexit 3");
    let output = run_gh(
        &config(&path),
        &args(&["pr", "view", "1"]),
        None,
        &CancellationToken::new(),
    )
    .await
    .expect("output");
    assert_eq!(output.exit_code, 3);
    assert_eq!(output.stdout, "out\nline");
    assert_eq!(output.stderr, "err");
}

#[tokio::test]
async fn writes_stdin_and_sets_the_non_interactive_environment() {
    let (_directory, path) = script("cat\nprintf '|%s' \"$GH_PROMPT_DISABLED\"");
    let output = run_gh(
        &config(&path),
        &args(&["api", "graphql"]),
        Some(b"payload\n".to_vec()),
        &CancellationToken::new(),
    )
    .await
    .expect("output");
    assert_eq!(output.stdout, "payload\n|1");
    assert_eq!(output.exit_code, 0);
}

#[tokio::test]
async fn times_out_and_kills_the_child() {
    let (_directory, path) = script("sleep 5");
    let mut config = config(&path);
    config.timeout_ms = 40;
    let error = run_gh(&config, &args(&["pr"]), None, &CancellationToken::new())
        .await
        .expect_err("timeout");
    assert_eq!(
        error,
        GhError::Timeout {
            command: "pr".to_owned(),
            millis: 40
        }
    );
}

#[tokio::test]
async fn bounds_each_output_stream() {
    let (_directory, path) = script("printf '012345678901234567890123456789'");
    let mut config = config(&path);
    config.max_output_bytes = 10;
    let error = run_gh(&config, &args(&["api"]), None, &CancellationToken::new())
        .await
        .expect_err("limit");
    assert_eq!(
        error,
        GhError::OutputLimit {
            command: "api".to_owned()
        }
    );
}

#[tokio::test]
async fn reports_an_unavailable_executable() {
    let config = GhConfig {
        gh_command: "/definitely/missing/gh".to_owned(),
        timeout_ms: 1_000,
        max_output_bytes: 1_024,
    };
    let error = run_gh(&config, &args(&["pr"]), None, &CancellationToken::new())
        .await
        .expect_err("unavailable");
    assert!(matches!(error, GhError::Unavailable(_)));
}

#[tokio::test]
async fn honours_caller_cancellation() {
    let (_directory, path) = script("sleep 5");
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let error = run_gh(&config(&path), &args(&["pr"]), None, &cancellation)
        .await
        .expect_err("cancelled");
    assert_eq!(error, GhError::Cancelled);
}
