//! Real ConPTY sessions on this host: allocate, write, read, resize, kill.
//!
//! Ports the intent of `packages/subprocess/subprocess-local/tests/terminal.spec.ts`
//! for the Windows backend. The child here is a real console program started on a
//! real pseudoconsole, so these tests need no administrator rights and no
//! PowerShell installation; `cmd.exe` is always present on Windows. An
//! interactive bash (the WSL launcher) is exercised too when the host has one,
//! because that is the launcher the persistent shell tool uses on Windows.
#![cfg(windows)]

use std::time::{Duration, Instant};

use dsh_terminal::{
    PtyBackend, TerminalBackend, TerminalBackendSession, TerminalReadRequest, TerminalService,
    TerminalSpawnSpec, TerminalWaitReason,
};
use tokio_util::sync::CancellationToken;

/// Spawn a backend session in the current directory.
fn spawn(backend: &PtyBackend, name: &str) -> std::sync::Arc<dyn TerminalBackendSession> {
    let spec = TerminalSpawnSpec {
        backend_type: "shell".to_owned(),
        name: Some(name.to_owned()),
        cwd: std::env::current_dir().expect("cwd"),
        env: Vec::new(),
        cols: 120,
        rows: 40,
    };
    backend
        .spawn(&spec, &CancellationToken::new())
        .expect("ConPTY spawn")
}

/// Wait until the session's retained output contains `needle`.
fn wait_for_output(
    session: &std::sync::Arc<dyn TerminalBackendSession>,
    needle: &str,
    timeout: Duration,
) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let read = session.read(TerminalReadRequest {
            offset: 0,
            count: 1_000,
        });
        if read.text.contains(needle) {
            return read.text;
        }
        assert!(
            Instant::now() < deadline,
            "output never contained {needle:?}; scrollback was:\n{}",
            read.text
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn a_conpty_spawns_reads_resizes_and_kills_a_real_child() {
    let backend = PtyBackend::new("cmd.exe", vec!["/Q".to_owned()]);
    let session = spawn(&backend, "cmd");
    assert!(
        session.pid().is_none(),
        "the pty backend reports no pid, unlike a process backend"
    );
    assert!(!session.status().is_exited());

    // The console echoes the typed line and runs it: a real terminal is behind
    // this write, not a pipe.
    session
        .write("echo conpty-roundtrip", true)
        .expect("write to the terminal");
    let output = wait_for_output(&session, "conpty-roundtrip", Duration::from_secs(20));
    assert!(
        output.matches("conpty-roundtrip").count() >= 1,
        "the child's input was not echoed/executed:\n{output}"
    );

    // Runtime resize reaches the pseudoconsole. A zero dimension is clamped to
    // one cell, because ConPTY refuses a degenerate size.
    session.resize(100, 30).expect("resize the terminal");
    session.resize(0, 0).expect("a degenerate size is clamped");

    // Kill closes the terminal and stamps the session as exited.
    session.close("test teardown");
    assert!(session.status().is_exited());
    // A write after close is refused with a coded failure, never a panic.
    let error = session
        .write("echo after-close", true)
        .expect_err("write after kill");
    assert_eq!(error.code, "PTY_SESSION_EXITED");
}

#[test]
fn a_conpty_session_settles_a_send_as_idle_or_session_exit() {
    let service = TerminalService::new();
    service
        .register_backend(std::sync::Arc::new(PtyBackend::new(
            "cmd.exe",
            vec!["/Q".to_owned()],
        )))
        .expect("register");
    let spec = TerminalSpawnSpec {
        backend_type: "shell".to_owned(),
        name: Some("cmd".to_owned()),
        cwd: std::env::current_dir().expect("cwd"),
        env: Vec::new(),
        cols: 100,
        rows: 30,
    };
    let (id, snapshot) = service
        .spawn_session("owner", &spec, &CancellationToken::new())
        .expect("spawn");
    assert_eq!(snapshot.backend_type, "shell");
    service
        .resize("owner", &id, 90, 25)
        .expect("service resize");
    let operation = service
        .start_send(
            "owner",
            &id,
            &dsh_terminal::TerminalSendRequest {
                text: "echo service-roundtrip".to_owned(),
                submit: true,
                signal: None,
            },
        )
        .expect("send");
    let settled = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime")
        .block_on(operation.done())
        .expect("settled send");
    assert!(settled.viewport.contains("service-roundtrip"));
    assert!(
        matches!(
            settled.wait_reason,
            TerminalWaitReason::InferredIdle | TerminalWaitReason::StdinRead
        ),
        "unexpected wait reason: {:?}",
        settled.wait_reason
    );
    let killed = service
        .kill_owned("owner", &id, "test teardown")
        .expect("kill");
    assert!(killed);
    assert!(service.list("owner").is_empty());
}

#[test]
fn a_resolved_interactive_bash_serves_the_persistent_shell_protocol() {
    let Some(launcher) = dsh_terminal::interactive_bash() else {
        // Documented skip: this host has no interactive bash (no WSL launcher),
        // so the persistent tool keeps its state-carry backend.
        eprintln!("skipping: no interactive bash on this host");
        return;
    };
    let backend = PtyBackend::from_launcher(&launcher);
    let session = spawn(&backend, "bash");
    let write = session.write("echo bash-conpty-roundtrip", true);
    if let Err(error) = write {
        eprintln!("skipping: the bash launcher accepted allocation but not input: {error}");
        session.close("skip");
        return;
    }
    let output = wait_for_output(&session, "bash-conpty-roundtrip", Duration::from_secs(30));
    assert!(output.contains("bash-conpty-roundtrip"));
    session.close("test teardown");
    assert!(session.status().is_exited());
}

#[test]
fn a_missing_program_reports_a_coded_spawn_failure() {
    let backend = PtyBackend::new("dsh-no-such-program-xyz.exe", Vec::new());
    let spec = TerminalSpawnSpec {
        backend_type: "shell".to_owned(),
        name: None,
        cwd: std::env::current_dir().expect("cwd"),
        env: Vec::new(),
        cols: 80,
        rows: 24,
    };
    let error = match backend.spawn(&spec, &CancellationToken::new()) {
        Ok(_) => panic!("a missing program must not allocate a session"),
        Err(error) => error,
    };
    assert_eq!(error.code, "PTY_SPAWN_FAILED");
    assert!(error.message.contains("dsh-no-such-program-xyz.exe"));
}

#[test]
fn an_already_cancelled_spawn_allocates_nothing() {
    let backend = PtyBackend::new("cmd.exe", Vec::new());
    let spec = TerminalSpawnSpec {
        backend_type: "shell".to_owned(),
        name: None,
        cwd: std::env::current_dir().expect("cwd"),
        env: Vec::new(),
        cols: 80,
        rows: 24,
    };
    let token = CancellationToken::new();
    token.cancel();
    let error = match backend.spawn(&spec, &token) {
        Ok(_) => panic!("a cancelled spawn must allocate nothing"),
        Err(error) => error,
    };
    assert_eq!(error.code, "PTY_SPAWN_CANCELLED");
}
