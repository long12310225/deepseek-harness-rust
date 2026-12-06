#![cfg(unix)]

//! Integration test: the state-carry shell backend keeps one logical shell and
//! carries its working directory and exported environment across commands.

use dsh_terminal::{StateCarryBackend, TerminalBackend, TerminalReadRequest, TerminalSpawnSpec};
use tokio_util::sync::CancellationToken;

async fn send(session: &std::sync::Arc<dyn dsh_terminal::TerminalBackendSession>, text: &str) {
    session.write(text, true).expect("write");
    let operation = dsh_terminal::TerminalSendOperation::new(session.clone(), 0, None);
    operation.done().await.expect("done");
}

#[tokio::test]
async fn state_carry_runs_commands_and_keeps_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let backend = StateCarryBackend::named("pipe");
    let spec = TerminalSpawnSpec::new("pipe", dir.path().to_path_buf());
    let session = backend
        .spawn(&spec, &CancellationToken::new())
        .expect("spawn");

    send(&session, "echo hello").await;
    let read = session.read(TerminalReadRequest {
        offset: 0,
        count: 100,
    });
    eprintln!("after echo: {:?}", read.text);
    assert!(
        read.text.contains("hello"),
        "command output missing: {:?}",
        read.text
    );

    send(&session, "mkdir -p sub && cd sub && pwd").await;
    let read = session.read(TerminalReadRequest {
        offset: 0,
        count: 100,
    });
    eprintln!("after cd: {:?}", read.text);
    assert!(
        read.text.contains("sub"),
        "cd output missing: {:?}",
        read.text
    );
}

/// The persistent tool wraps each command in markers and `eval`; the carried
/// state must survive that wrapper too.
#[tokio::test]
async fn state_carry_keeps_state_through_the_marker_wrapper() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("sub")).expect("sub");
    let backend = StateCarryBackend::named("pipe");
    let spec = TerminalSpawnSpec::new("pipe", dir.path().to_path_buf());
    let session = backend
        .spawn(&spec, &CancellationToken::new())
        .expect("spawn");

    let wrapped = |command: &str| {
        let marker = format!(
            "{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        );
        format!(
            "printf '%s\\n' $'__START_{marker}__'; eval -- $'{command}'; __dsh_persistent_bash_status=$?; printf '%s%s\\n' $'__END_{marker}__:' \"$__dsh_persistent_bash_status\""
        )
    };

    send(&session, &wrapped("cd sub")).await;
    send(&session, &wrapped("pwd")).await;
    let read = session.read(TerminalReadRequest {
        offset: 0,
        count: 100,
    });
    eprintln!("through wrapper: {:?}", read.text);
    assert!(
        read.text.contains("/sub"),
        "cwd state did not survive the wrapper: {:?}",
        read.text
    );

    send(&session, &wrapped("export CARRY=kept")).await;
    send(&session, &wrapped("printf '%s' \"$CARRY\"")).await;
    let read = session.read(TerminalReadRequest {
        offset: 0,
        count: 100,
    });
    eprintln!("exports through wrapper: {:?}", read.text);
    assert!(
        read.text.contains("kept"),
        "exported state did not survive the wrapper: {:?}",
        read.text
    );
}
