//! Managed-range termination: the grace ladder and the process-tree sweep.
//!
//! Ports the tree half of `packages/subprocess/subprocess-local` — the
//! detached-PGID owner and its `taskkill` fallback — where the oracle proves
//! that `terminate()` reaches descendants the direct child left behind.
//!
//! Every test reads a grandchild's pid from a file and then proves that pid
//! gone, so a passing test means the tree died rather than only the direct
//! child. The exit facts asserted here are what `dsh-shell` renders as
//! `[killed by signal: SIGTERM]`, `[killed by signal: SIGKILL]`, or
//! `[exit code: 1]`, and what the job vocabulary calls `signal: SIGTERM` or
//! `killed before exit`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dsh_subprocess::{CaptureConfig, SubprocessSpawnSpec, spawn};

/// A directory whose files carry descendant pids between processes.
struct Scratch {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("scratch dir");
        let path = dir.path().to_path_buf();
        Self { _dir: dir, path }
    }

    fn pid_file(&self, name: &str) -> PathBuf {
        self.path.join(format!("{name}.pid"))
    }
}

/// A `bash -c` spec with the whole output kept in memory.
#[cfg(unix)]
fn bash_spec(dir: &Path, command: &str, grace_ms: u64) -> SubprocessSpawnSpec {
    let mut spec = SubprocessSpawnSpec::new(
        vec!["bash".to_owned(), "-c".to_owned(), command.to_owned()],
        dir.to_path_buf(),
    );
    spec.grace_ms = grace_ms;
    spec.stdout = CaptureConfig::new(64_000, 0, None);
    spec.stderr = CaptureConfig::new(64_000, 0, None);
    spec
}

/// A PowerShell child; this host has no native `bash`, and PowerShell is the
/// only shell that can both start a grandchild and report its pid.
#[cfg(windows)]
fn powershell_spec(dir: &Path, script: &str, grace_ms: u64) -> SubprocessSpawnSpec {
    let mut spec = SubprocessSpawnSpec::new(
        vec![
            "powershell.exe".to_owned(),
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            script.to_owned(),
        ],
        dir.to_path_buf(),
    );
    spec.grace_ms = grace_ms;
    spec.stdout = CaptureConfig::new(64_000, 0, None);
    spec.stderr = CaptureConfig::new(64_000, 0, None);
    spec
}

/// A child that starts one grandchild, publishes its pid, and waits for it.
///
/// `ping` stands in for `sleep`: it exists on every Windows host and does not
/// need a console.
#[cfg(windows)]
fn spawner_script(pid_file: &Path) -> String {
    format!(
        "$target = Start-Process -FilePath \"$env:SystemRoot\\System32\\cmd.exe\" \
         -ArgumentList '/c','ping -n 60 127.0.0.1' -PassThru -WindowStyle Hidden; \
         Set-Content -LiteralPath '{}' -Value $target.Id; \
         Wait-Process -Id $target.Id",
        pid_file.display()
    )
}

/// Read the descendant pid the child published, waiting for the file to appear.
async fn wait_for_pid_file(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
            && pid > 0
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "descendant pid file {path:?} never appeared"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait until the child's captured stdout contains `expected`.
#[cfg(unix)]
async fn wait_for_stdout(handle: &dsh_subprocess::SubprocessHandle, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if handle.observed.stdout.read_from(0).text.contains(expected) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "stdout never contained {expected:?}: {:?}",
            handle.observed.stdout.read_from(0).text
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether the pid still names a running process.
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    use nix::sys::signal::{Signal, kill};
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if kill(nix::unistd::Pid::from_raw(pid), None::<Signal>).is_err() {
        return false;
    }
    // A zombie answers signal 0 but never runs again; on Linux the state column
    // is the only proof, exactly as the oracle's `waitGone` treats it.
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            let after_comm = stat.rfind(')').and_then(|close| stat.get(close + 1..));
            let state = after_comm
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|state| state.chars().next());
            if matches!(state, Some('Z' | 'X' | 'x')) {
                return false;
            }
        }
    }
    true
}

/// Whether the pid still names a running process, per the Windows process table.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    let Ok(output) = std::process::Command::new("tasklist")
        .args(["/FI", filter.as_str(), "/NH"])
        .output()
    else {
        // An unusable process table cannot prove liveness; the test's own
        // deadline then reports the failure.
        return false;
    };
    String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        line.split_whitespace()
            .any(|token| token.parse::<u32>().is_ok_and(|value| value == pid))
    })
}

/// Prove the pid stops running within the test's patience.
async fn wait_gone(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while process_alive(pid) {
        assert!(
            Instant::now() < deadline,
            "descendant {pid} survived the managed-range sweep"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn terminate_kills_the_whole_process_group() {
    let scratch = Scratch::new();
    let pid_file = scratch.pid_file("grandchild");
    let handle = spawn(bash_spec(
        &scratch.path,
        &format!("sleep 60 & echo $! > '{}'; wait", pid_file.display()),
        3_000,
    ))
    .expect("spawn");
    let grandchild = wait_for_pid_file(&pid_file).await;
    assert!(process_alive(grandchild), "the grandchild must be running");

    assert!(handle.terminate());
    let outcome = handle.done().await;
    // `dsh-shell` renders this as `[killed by signal: SIGTERM]` and the job
    // vocabulary as `signal: SIGTERM`.
    assert_eq!(outcome.signal.as_deref(), Some("SIGTERM"));
    assert_eq!(outcome.exit_code, None);
    handle.wait_for_exit().await;
    wait_gone(grandchild).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn grace_escalation_force_kills_a_child_that_ignores_sigterm() {
    let scratch = Scratch::new();
    let grace = Duration::from_millis(200);
    // The trapping shell survives SIGTERM and respawns its sleep, so only the
    // forced tier ends the range.
    let handle = spawn(bash_spec(
        &scratch.path,
        "trap '' TERM; echo ready; while :; do sleep 60 & wait $!; done",
        u64::try_from(grace.as_millis()).expect("grace fits"),
    ))
    .expect("spawn");
    wait_for_stdout(&handle, "ready").await;

    let started = Instant::now();
    assert!(handle.terminate());
    let outcome = handle.done().await;
    let elapsed = started.elapsed();
    // `dsh-shell` renders this as `[killed by signal: SIGKILL]`.
    assert_eq!(
        outcome.signal.as_deref(),
        Some("SIGKILL"),
        "escalation took {elapsed:?}"
    );
    assert_eq!(outcome.exit_code, None);
    assert!(
        elapsed >= grace,
        "the forced tier must wait out the grace period, took {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "escalation stalled for {elapsed:?}"
    );
    handle.wait_for_exit().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn terminate_after_settlement_still_sweeps_a_group_survivor() {
    let scratch = Scratch::new();
    let pid_file = scratch.pid_file("survivor");
    // The leader leaves a SIGTERM-trapping helper with its stdio detached from
    // the collected pipes and exits: the helper keeps the process group alive
    // after the direct child's outcome was already published.
    let command = format!(
        "bash -c 'trap \"\" TERM; echo $$ > {pid}; sleep 60' >/dev/null 2>&1 & disown; exit 0",
        pid = pid_file.display(),
    );
    let handle = spawn(bash_spec(&scratch.path, &command, 300)).expect("spawn");
    let helper = wait_for_pid_file(&pid_file).await;

    let outcome = handle.done().await;
    assert_eq!(outcome.exit_code, Some(0));
    assert_eq!(outcome.signal, None);
    assert!(
        process_alive(helper),
        "the helper must outlive the direct child"
    );

    // A bounded wait proves the range is still owned rather than quiescent.
    let bounded = tokio::time::timeout(Duration::from_millis(100), handle.wait_for_exit()).await;
    assert!(bounded.is_err(), "the helper keeps the range alive");

    // The escalation covers the whole range, so a request that arrives after
    // settlement still reaches the survivor.
    assert!(handle.terminate());
    handle.wait_for_exit().await;
    wait_gone(helper).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn host_exit_termination_force_kills_without_the_grace_wait() {
    let scratch = Scratch::new();
    let handle = spawn(bash_spec(
        &scratch.path,
        "trap '' TERM; echo ready; sleep 60",
        // Far longer than this test tolerates: the synchronous host-exit sweep
        // must not run the ladder.
        60_000,
    ))
    .expect("spawn");
    wait_for_stdout(&handle, "ready").await;

    let started = Instant::now();
    handle.terminate_for_host_exit();
    let outcome = tokio::time::timeout(Duration::from_secs(10), handle.done())
        .await
        .expect("the host-exit sweep settles the child");
    assert_eq!(outcome.signal.as_deref(), Some("SIGKILL"));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the host-exit sweep must not wait out the grace period, took {:?}",
        started.elapsed()
    );
    handle.wait_for_exit().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn terminate_kills_the_whole_windows_process_tree() {
    let scratch = Scratch::new();
    let pid_file = scratch.pid_file("grandchild");
    let handle = spawn(powershell_spec(
        &scratch.path,
        &spawner_script(&pid_file),
        3_000,
    ))
    .expect("spawn");
    let grandchild = wait_for_pid_file(&pid_file).await;
    assert!(process_alive(grandchild), "the grandchild must be running");

    assert!(handle.terminate());
    let outcome = handle.done().await;
    // Windows force-terminates the tree through `taskkill`, which reports no
    // signal. `dsh-shell` therefore renders `[exit code: 1]` rather than a
    // `[killed by signal: …]` marker, and the job vocabulary records
    // `killed before exit`.
    assert_eq!(outcome.signal, None);
    assert_eq!(outcome.exit_code, Some(1));
    handle.wait_for_exit().await;
    wait_gone(grandchild).await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn windows_has_no_graceful_tier_and_force_terminates_at_once() {
    let scratch = Scratch::new();
    let pid_file = scratch.pid_file("grace");
    let handle = spawn(powershell_spec(
        &scratch.path,
        &spawner_script(&pid_file),
        // Windows must not wait this out: the tree owner force-terminates.
        60_000,
    ))
    .expect("spawn");
    let grandchild = wait_for_pid_file(&pid_file).await;

    let started = Instant::now();
    assert!(handle.terminate());
    let outcome = handle.done().await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "Windows termination must not wait out the grace period, took {:?}",
        started.elapsed()
    );
    assert_eq!(outcome.signal, None);
    assert_eq!(outcome.exit_code, Some(1));
    handle.wait_for_exit().await;
    wait_gone(grandchild).await;
}
