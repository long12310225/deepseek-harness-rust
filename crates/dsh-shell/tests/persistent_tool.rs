#![cfg(unix)]

//! Persistent `bash` behavior: one shell per owning agent, state carried across
//! calls, command/exit markers, clipping, timeout reset, and validation.

use dsh_shell::{PersistentBashConfig, PersistentBashTool};
use dsh_tools::{Tool, ToolContext, ToolError};
use serde_json::{Value, json};

fn text(output: &dsh_tools::ToolOutput) -> String {
    output
        .content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect()
}

fn context(dir: &std::path::Path) -> ToolContext {
    let mut context = ToolContext::new("call", dir);
    context.session_id = Some("persistent-owner".to_owned());
    context
}

fn tool(config: PersistentBashConfig) -> PersistentBashTool {
    // The `pipe` backend carries the shell's state across per-call `bash -c`
    // processes; it is registered on every platform and needs no terminal.
    PersistentBashTool::new(PersistentBashConfig {
        backend_type: "pipe".to_owned(),
        ..config
    })
    .expect("tool")
}

/// Serializes shell launches: the pinned host's `bash` is the WSL launcher, and
/// concurrent `wsl.exe` starts can fail with a transient RPC error. This is a
/// test-harness concern, not product behavior.
static SHELL_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn run(
    tool: &PersistentBashTool,
    dir: &std::path::Path,
    command: &str,
) -> Result<dsh_tools::ToolOutput, ToolError> {
    let _serial = SHELL_GUARD.lock().await;
    let mut owner = context(dir);
    owner.call_id = "call".to_owned();
    tool.execute(&json!({"command": command}), &owner).await
}

#[tokio::test]
async fn command_output_and_exit_code_are_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool(PersistentBashConfig::default());
    let output = run(&tool, dir.path(), "echo hello").await.expect("run");
    assert_eq!(text(&output), "hello\n[Command finished with exit code 0]");
    assert_eq!(output.value, Value::String(text(&output)));

    let output = run(&tool, dir.path(), "false").await.expect("run");
    assert_eq!(text(&output), "[Command finished with exit code 1]");

    let output = run(&tool, dir.path(), "echo out; echo err >&2")
        .await
        .expect("run");
    let rendered = text(&output);
    assert!(rendered.contains("out"), "{rendered}");
    assert!(rendered.contains("err"), "{rendered}");
}

#[tokio::test]
async fn the_current_directory_persists_across_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sub = dir.path().join("sub");
    std::fs::create_dir_all(&sub).expect("sub dir");
    let tool = tool(PersistentBashConfig::default());

    let first = run(&tool, dir.path(), "pwd").await.expect("run");
    let first_line = text(&first);
    let first_line = first_line.lines().next().unwrap_or_default().to_owned();
    assert!(!first_line.trim().is_empty(), "{first_line}");

    run(&tool, dir.path(), "cd sub").await.expect("run");
    let second = run(&tool, dir.path(), "pwd").await.expect("run");
    let second_text = text(&second);
    let printed = second_text.lines().next().unwrap_or_default();
    assert!(
        printed.trim_end().ends_with("sub"),
        "cwd did not persist: {second_text}"
    );
    // The exit marker still trails the command output.
    assert!(
        second_text.contains("[Command finished with exit code 0]"),
        "{second_text}"
    );
}

#[tokio::test]
async fn exported_environment_persists_across_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool(PersistentBashConfig::default());
    run(&tool, dir.path(), "export DSH_CARRY_VAR=kept")
        .await
        .expect("export");
    let output = run(&tool, dir.path(), "printf '%s' \"$DSH_CARRY_VAR\"")
        .await
        .expect("read");
    let rendered = text(&output);
    assert!(
        rendered.starts_with("kept"),
        "exported state did not persist: {rendered}"
    );
}

#[tokio::test]
async fn a_command_that_ends_the_shell_reports_the_shell_exit_and_resets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool(PersistentBashConfig::default());
    let output = run(&tool, dir.path(), "exit 9").await.expect("run");
    let rendered = text(&output);
    assert!(rendered.contains("[shell exited: code 9]"), "{rendered}");
    assert!(
        rendered.contains("next bash call starts from the workspace"),
        "{rendered}"
    );
    // The next call starts a fresh shell.
    let output = run(&tool, dir.path(), "echo recovered").await.expect("run");
    assert!(text(&output).contains("recovered"), "{}", text(&output));
}

#[tokio::test]
async fn a_timeout_reports_partial_output_and_resets_the_shell() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool(PersistentBashConfig {
        timeout_ms: 1_000,
        ..PersistentBashConfig::default()
    });
    let output = run(&tool, dir.path(), "echo partial; sleep 5")
        .await
        .expect("run");
    let rendered = text(&output);
    assert!(
        rendered.contains("Your command timed out after 1 seconds or experienced an OOM error. Below is partial output:"),
        "{rendered}"
    );
    assert!(rendered.contains("partial"), "{rendered}");
    assert!(
        rendered.contains("[Command timed out or OOM]"),
        "{rendered}"
    );
    assert!(
        rendered.contains("next bash call starts from the workspace"),
        "{rendered}"
    );
    // The shell was reset, so the next call is served by a fresh one.
    let output = run(&tool, dir.path(), "echo after-timeout")
        .await
        .expect("run");
    assert!(
        text(&output).starts_with("after-timeout"),
        "{}",
        text(&output)
    );
}

#[tokio::test]
async fn long_output_is_clipped_with_the_context_notice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool(PersistentBashConfig {
        max_output_chars: 40,
        ..PersistentBashConfig::default()
    });
    let output = run(&tool, dir.path(), "yes abcdefghij | head -n 40")
        .await
        .expect("run");
    let rendered = text(&output);
    assert!(rendered.contains("<response clipped>"), "{rendered}");
    assert!(
        rendered.contains("[Command finished with exit code 0]"),
        "{rendered}"
    );
}

#[tokio::test]
async fn rejects_invalid_calls_and_missing_owners() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool(PersistentBashConfig::default());
    let error = tool
        .execute(&json!({"command": "   "}), &context(dir.path()))
        .await
        .expect_err("blank command");
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(
        error.message,
        "invalid arguments: command must be a non-empty string"
    );

    let anonymous = ToolContext::new("call", dir.path());
    let error = tool
        .execute(&json!({"command": "pwd"}), &anonymous)
        .await
        .expect_err("no owner");
    assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
    assert_eq!(error.message, "bash requires an owning agent session");

    let cancelled = context(dir.path());
    cancelled.signal.cancel();
    let error = tool
        .execute(&json!({"command": "pwd"}), &cancelled)
        .await
        .expect_err("cancelled");
    assert_eq!(error.code, "ABORTED");
}

#[tokio::test]
async fn config_validation_and_schema_match_the_contract() {
    let error = PersistentBashConfig {
        backend_type: " ".to_owned(),
        ..PersistentBashConfig::default()
    }
    .validate()
    .expect_err("backend");
    assert!(error.contains("backendType must be non-empty"));

    let tool = tool(PersistentBashConfig::default());
    assert_eq!(tool.name(), "bash");
    assert!(
        tool.description()
            .starts_with("Run commands in a persistent bash shell.")
    );
    let schema = tool.parameters();
    assert_eq!(schema["required"], json!(["command"]));
    assert_eq!(schema["properties"]["command"]["type"], "string");
    assert_eq!(tool.output_schema(), json!({"type": "string"}));
}

#[tokio::test]
async fn sequential_calls_from_one_owner_keep_one_shell() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool(PersistentBashConfig::default());
    let first = run(&tool, dir.path(), "echo first").await.expect("first");
    let second = run(&tool, dir.path(), "echo second").await.expect("second");
    assert!(text(&first).contains("first"), "{}", text(&first));
    assert!(text(&second).contains("second"), "{}", text(&second));
}
