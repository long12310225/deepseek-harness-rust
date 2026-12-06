#![cfg(unix)]

//! Running the GitLab CLI and bounded concurrency.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use dsh_forge_gitlab::{GlabConfig, GlabError, pool, run_glab};
use tokio_util::sync::CancellationToken;

fn script(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("glab");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("chmod");
    (directory, path)
}

fn build_config(path: &std::path::Path) -> GlabConfig {
    GlabConfig {
        glab_command: path.to_string_lossy().into_owned(),
        timeout_ms: 2_000,
        max_output_bytes: 4_096,
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[tokio::test]
async fn captures_output_with_its_final_newline() {
    let (_directory, path) = script("printf 'out\\n'\nprintf 'err\\n' >&2\nexit 2");
    let output = run_glab(
        &build_config(&path),
        &args(&["mr", "view", "1"]),
        None,
        &CancellationToken::new(),
    )
    .await
    .expect("output");
    assert_eq!(output.exit_code, 2);
    assert_eq!(output.stdout, "out\n");
    assert_eq!(output.stderr, "err\n");
}

#[tokio::test]
async fn sets_non_interactive_variables_and_reads_stdin() {
    let (_directory, path) = script("cat\nprintf '|%s' \"$GLAB_NO_PROMPT\"");
    let output = run_glab(
        &build_config(&path),
        &args(&["api", "projects"]),
        Some(b"input".to_vec()),
        &CancellationToken::new(),
    )
    .await
    .expect("output");
    assert_eq!(output.stdout, "input|1");
}

#[tokio::test]
async fn times_out_bounds_output_and_reports_a_missing_executable() {
    let (_directory, path) = script("sleep 5");
    let mut config = build_config(&path);
    config.timeout_ms = 40;
    assert_eq!(
        run_glab(&config, &args(&["mr"]), None, &CancellationToken::new())
            .await
            .expect_err("timeout"),
        GlabError::Timeout {
            command: "mr".to_owned(),
            millis: 40
        }
    );

    let (_directory, path) = script("printf '012345678901234567890123456789'");
    let mut config = build_config(&path);
    config.max_output_bytes = 10;
    assert_eq!(
        run_glab(&config, &args(&["api"]), None, &CancellationToken::new())
            .await
            .expect_err("limit"),
        GlabError::OutputLimit {
            command: "api".to_owned()
        }
    );

    let config = GlabConfig {
        glab_command: "/definitely/missing/glab".to_owned(),
        timeout_ms: 1_000,
        max_output_bytes: 1_024,
    };
    assert!(matches!(
        run_glab(&config, &args(&["mr"]), None, &CancellationToken::new()).await,
        Err(GlabError::Unavailable(_))
    ));
}

#[tokio::test]
async fn honours_caller_cancellation() {
    let (_directory, path) = script("sleep 5");
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert_eq!(
        run_glab(&build_config(&path), &args(&["mr"]), None, &cancellation)
            .await
            .expect_err("cancelled"),
        GlabError::Cancelled
    );
}

#[tokio::test]
async fn pools_tasks_and_settles_before_the_first_failure() {
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let settled = Arc::new(AtomicUsize::new(0));
    let items: Vec<u64> = (0..8).collect();
    let result: Result<(), &'static str> = pool(items, 2, {
        let running = Arc::clone(&running);
        let peak = Arc::clone(&peak);
        let settled = Arc::clone(&settled);
        move |item| {
            let running = Arc::clone(&running);
            let peak = Arc::clone(&peak);
            let settled = Arc::clone(&settled);
            async move {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                settled.fetch_add(1, Ordering::SeqCst);
                if item == 0 { Err("boom") } else { Ok(()) }
            }
        }
    })
    .await;
    assert_eq!(result, Err("boom"));
    assert_eq!(settled.load(Ordering::SeqCst), 8);
    assert!(peak.load(Ordering::SeqCst) <= 2);
}
