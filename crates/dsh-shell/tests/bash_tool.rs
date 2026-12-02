//! Model-facing `bash` behavior pinned against the oracle's expectations:
//! foreground success/failure/timeout, background start, promotion on timeout,
//! job reads and kills, workdir resolution, and argument validation.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dsh_jobs::{JobKillTool, JobOutputTool, JobRegistry, JobStatus};
use dsh_shell::{BashTool, ShellConfig};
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
    context.session_id = Some("session-a".to_owned());
    context
}

fn tool() -> BashTool {
    BashTool::new(ShellConfig {
        spill_dir: Some(std::env::temp_dir().join("dsh-shell-spill")),
        ..ShellConfig::default()
    })
    .expect("tool")
}

fn tool_with_jobs(registry: &Arc<JobRegistry>) -> BashTool {
    tool().with_jobs(registry.clone())
}

/// Serializes process-spawning calls: the pinned host's `bash` is the WSL
/// launcher, and many concurrent WSL launches starve each other badly enough
/// to break timing-sensitive assertions. The serialization is a test-harness
/// concern, not product behavior.
static BASH_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn run(
    tool: &BashTool,
    dir: &std::path::Path,
    args: Value,
) -> Result<dsh_tools::ToolOutput, ToolError> {
    let _serial = BASH_GUARD.lock().await;
    tool.execute(&args, &context(dir)).await
}

#[tokio::test]
async fn returns_stdout_for_a_successful_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "echo hello", "description": "test command"}),
    )
    .await
    .expect("bash success");
    assert_eq!(output.value["kind"], "foreground");
    assert_eq!(output.value["exitCode"], 0);
    assert_eq!(output.value["signal"], Value::Null);
    assert_eq!(output.value["timedOut"], false);
    assert_eq!(output.value["aborted"], false);
    assert_eq!(output.value["stdout"]["text"], "hello\n");
    assert_eq!(output.value["stdout"]["truncated"], false);
    assert_eq!(output.value["stderr"]["text"], "");
    assert_eq!(output.value["cwd"], dir.path().to_string_lossy().as_ref());
    assert_eq!(text(&output), "hello\n");
}

#[tokio::test]
async fn reports_no_output_for_silent_commands() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "true", "description": "test command"}),
    )
    .await
    .expect("bash success");
    assert_eq!(text(&output), "(no output)");
}

#[tokio::test]
async fn marks_stderr_sections() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "echo out; echo err >&2", "description": "test command"}),
    )
    .await
    .expect("bash success");
    assert_eq!(text(&output), "out\n[stderr]\nerr\n");
}

#[tokio::test]
async fn reports_non_zero_exits_without_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "echo failing; exit 3", "description": "test command"}),
    )
    .await
    .expect("bash success");
    assert_eq!(output.value["exitCode"], 3);
    assert_eq!(text(&output), "failing\n[exit code: 3]");
}

#[tokio::test]
async fn reports_timeout_kills_with_the_timeout_marker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "sleep 30", "description": "test command", "timeoutMs": 150}),
    )
    .await
    .expect("bash finish");
    assert_eq!(output.value["timedOut"], true);
    assert_eq!(output.value["aborted"], false);
    let rendered = text(&output);
    assert!(rendered.contains("[timed out after 150ms]"), "{rendered}");
    // A killed process never looks like a clean exit.
    assert!(!rendered.ends_with("[exit code: 0]"));
    #[cfg(unix)]
    assert!(
        rendered.contains("[killed by signal: SIGTERM]"),
        "{rendered}"
    );
}

#[tokio::test]
async fn keeps_a_timed_out_command_as_a_job_when_promotion_is_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = tool_with_jobs(&registry);
    let output = run(
        &tool,
        dir.path(),
        json!({
            "command": "printf 'early-output\\n'; sleep 30",
            "description": "test command",
            "timeoutMs": 10_000,
        }),
    )
    .await
    .expect("bash promoted");
    assert_eq!(output.value["kind"], "promoted");
    let job_id = output.value["jobId"].as_str().expect("job id").to_owned();
    assert!(job_id.starts_with("bash-"), "{job_id}");
    assert_eq!(job_id.len(), "bash-".len() + 16);
    assert_eq!(output.value["timeoutMs"], 10_000);
    let rendered = text(&output);
    assert!(rendered.contains("early-output"), "{rendered}");
    assert!(
        rendered.ends_with(&format!(
            "[still running after 10000ms; moved to background job {job_id}]"
        )),
        "{rendered}"
    );
    // The job is still listed and running. The hand-over was one consuming
    // read, so the next read repeats nothing.
    let view = registry.get(&job_id, Some("session-a")).expect("job");
    assert!(matches!(
        view.status,
        JobStatus::Running | JobStatus::Stopping
    ));
    assert_eq!(view.kind, "bash");
    let read = registry.read(&job_id, Some("session-a")).expect("read");
    let remaining: String = read
        .chunks
        .iter()
        .map(|chunk| chunk.text.as_str())
        .collect();
    assert!(!remaining.contains("early-output"), "{remaining}");
    let _ = registry.kill(&job_id, Some("session-a"), Some("test cleanup"));
}

#[tokio::test]
async fn keeps_the_plain_timeout_kill_when_promotion_is_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = BashTool::new(ShellConfig {
        promote_on_timeout: false,
        ..ShellConfig::default()
    })
    .expect("tool")
    .with_jobs(registry.clone());
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "sleep 30", "description": "test command", "timeoutMs": 150}),
    )
    .await
    .expect("bash finish");
    assert_eq!(output.value["kind"], "foreground");
    assert_eq!(output.value["timedOut"], true);
    assert!(text(&output).contains("[timed out after 150ms]"));
    assert!(registry.list(Some("session-a")).is_empty());
    // The schema still advertises run_in_background, without promotion prose.
    let parameters = serde_json::to_string(&tool.parameters()).expect("schema");
    assert!(parameters.contains("run_in_background"));
    assert!(!parameters.contains("moves to the background"));
}

#[tokio::test]
async fn a_background_start_acks_with_the_job_id_and_the_job_reads_its_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = tool_with_jobs(&registry);
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "echo bg-ok", "description": "test command", "run_in_background": true}),
    )
    .await
    .expect("background start");
    assert_eq!(output.value["kind"], "background");
    let job_id = output.value["jobId"].as_str().expect("job id").to_owned();
    assert_eq!(output.value["cwd"], dir.path().to_string_lossy().as_ref());
    assert_eq!(text(&output), format!("started background job {job_id}"));

    // The real job_output tool reads through the same registry. Reads are
    // consuming, so every read is accumulated: the output lands in whichever
    // read catches it.
    let reader = JobOutputTool::new(registry.clone());
    let mut accumulated = String::new();
    let mut last = String::new();
    for _ in 0..600 {
        let output = reader
            .execute(&json!({"job_id": job_id}), &context(dir.path()))
            .await
            .expect("job output");
        last = text(&output);
        accumulated.push_str(&last);
        if last.contains("[status: completed") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(accumulated.contains("bg-ok"), "{accumulated}");
    assert!(last.contains("[status: completed, exit code: 0]"), "{last}");
}

#[tokio::test]
async fn a_running_background_job_is_killable_through_the_real_tool() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = tool_with_jobs(&registry);
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "sleep 30", "description": "test command", "run_in_background": true}),
    )
    .await
    .expect("background start");
    let job_id = output.value["jobId"].as_str().expect("job id").to_owned();

    let killer = JobKillTool::new(registry.clone());
    let killed = killer
        .execute(&json!({"job_id": job_id}), &context(dir.path()))
        .await
        .expect("kill");
    assert_eq!(
        text(&killed),
        format!("requested cancellation of job {job_id}")
    );
    assert_eq!(killed.value["outcome"], "cancellation-requested");

    let reader = JobOutputTool::new(registry.clone());
    let final_read = reader
        .execute(
            &json!({"job_id": job_id, "wait": true}),
            &context(dir.path()),
        )
        .await
        .expect("wait");
    let rendered = text(&final_read);
    assert!(rendered.contains("[status: killed"), "{rendered}");
    assert!(
        rendered.contains("signal: SIGTERM") || rendered.contains("killed before exit"),
        "{rendered}"
    );
    assert!(!rendered.contains("test cleanup"));
}

#[tokio::test]
async fn a_background_job_is_fenced_to_its_owning_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = tool_with_jobs(&registry);
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "sleep 30", "description": "test command", "run_in_background": true}),
    )
    .await
    .expect("background start");
    let job_id = output.value["jobId"].as_str().expect("job id").to_owned();

    let mut other = ToolContext::new("call", dir.path());
    other.session_id = Some("session-b".to_owned());
    let error = JobOutputTool::new(registry.clone())
        .execute(&json!({"job_id": job_id}), &other)
        .await
        .expect_err("fenced");
    assert_eq!(error.code, "JOB_FOREIGN_SESSION");
    assert_eq!(
        error.message,
        format!("job {job_id} belongs to another session")
    );

    let _ = registry.kill(&job_id, Some("session-a"), Some("test cleanup"));
    let _ = registry
        .wait(&job_id, 30_000, Some("session-a"), None)
        .await;
}

#[tokio::test]
async fn resolves_relative_and_absolute_workdirs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sub = dir.path().join("sub");
    std::fs::create_dir_all(&sub).expect("sub dir");
    let tool = tool();
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "pwd", "description": "print dir", "workdir": "sub"}),
    )
    .await
    .expect("bash success");
    let printed = output.value["stdout"]["text"]
        .as_str()
        .expect("stdout")
        .trim();
    assert!(printed.ends_with("sub"), "{printed}");
    assert_eq!(output.value["cwd"], sub.to_string_lossy().as_ref());

    let absolute = run(
        &tool,
        dir.path(),
        json!({
            "command": "pwd",
            "description": "print dir",
            "workdir": dir.path().to_string_lossy(),
        }),
    )
    .await
    .expect("bash success");
    let printed = absolute.value["stdout"]["text"]
        .as_str()
        .expect("stdout")
        .trim();
    let expected = dir.path().to_string_lossy();
    assert!(
        printed.ends_with(expected.rsplit(['/', '\\']).next().expect("name")),
        "{printed} vs {expected}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn injects_the_managed_dsh_environment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = std::env::temp_dir().join("dsh-shell-env-home");
    let tool = BashTool::new(ShellConfig {
        dsh_home: Some(home.clone()),
        node_executable: Some("/bin/harness".to_owned()),
        ..ShellConfig::default()
    })
    .expect("tool");
    let output = run(
        &tool,
        dir.path(),
        json!({
            "command": "printf '%s|%s|%s|%s' \"$DSH_HOME\" \"$DSH_SHELL\" \"$DSH_SESSION_ID\" \"$DSH_NODE_EXECUTABLE\"",
            "description": "inspect env",
        }),
    )
    .await
    .expect("bash success");
    let printed = output.value["stdout"]["text"].as_str().expect("stdout");
    let expected = format!("{}|1|session-a|/bin/harness", home.to_string_lossy());
    assert_eq!(printed.trim_end(), expected);
}

#[tokio::test]
async fn rejects_value_invalid_arguments() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let cases = [
        (
            json!({"command": "  ", "description": "d"}),
            "invalid arguments: invalid command: expected a non-empty string",
        ),
        (
            json!({"command": "x", "description": "   "}),
            "invalid arguments: invalid description: expected a non-empty string",
        ),
        (
            json!({"command": "x", "description": "d", "timeoutMs": -1}),
            "invalid arguments: invalid timeoutMs: expected a positive number, got -1",
        ),
        (
            json!({"command": "x", "description": "d", "sandbox_permissions": "workspace-write", "justification": "why"}),
            "invalid arguments: sandbox_permissions and justification are not available in this composition (no sandboxing executor to escalate)",
        ),
    ];
    for (arguments, expected) in cases {
        let error = run(&tool, dir.path(), arguments)
            .await
            .expect_err("invalid");
        assert_eq!(error.code, "INVALID_ARGUMENTS", "{expected}");
        assert_eq!(error.message, expected);
    }
}

#[tokio::test]
async fn rejects_run_in_background_when_the_deployment_disables_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = BashTool::new(ShellConfig {
        enable_run_in_background: false,
        ..ShellConfig::default()
    })
    .expect("tool");
    let error = run(
        &tool,
        dir.path(),
        json!({"command": "echo hi", "description": "d", "run_in_background": true}),
    )
    .await
    .expect_err("disabled");
    assert_eq!(
        error.message,
        "invalid arguments: run_in_background is disabled for this deployment (enableRunInBackground: false)"
    );
    // The schema never advertises what the deployment disabled.
    let schema = tool.parameters();
    assert!(
        !schema["properties"]
            .as_object()
            .expect("properties")
            .contains_key("run_in_background")
    );
}

#[tokio::test]
async fn background_start_fails_loud_without_a_job_runtime() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let error = run(
        &tool,
        dir.path(),
        json!({"command": "sleep 1", "description": "d", "run_in_background": true}),
    )
    .await
    .expect_err("unavailable");
    assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
    assert_eq!(
        error.message,
        "background jobs unavailable: load @deepseek-ai/dsh-jobs and @deepseek-ai/dsh-tool-jobs"
    );
}

#[tokio::test]
async fn a_cancelled_foreground_call_reports_the_structured_abort() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let context = context(dir.path());
    context.signal.cancel();
    let error = tool
        .execute(
            &json!({"command": "sleep 30", "description": "d"}),
            &context,
        )
        .await
        .expect_err("aborted");
    assert_eq!(error.code, "ABORTED");
    assert_eq!(error.message, "tool call aborted");
}

#[tokio::test]
async fn a_registered_foreground_call_cancelled_mid_wait_kills_its_job_and_reports_abort() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = tool_with_jobs(&registry);
    let context = context(dir.path());
    let signal = context.signal.clone();
    let dir_path = dir.path().to_path_buf();
    let task = tokio::spawn(async move {
        let tool = tool;
        tool.execute(
            &json!({"command": "sleep 30", "description": "d"}),
            &context,
        )
        .await
        .map_err(|error| error.code)
    });
    // Let the job register, then cancel the call.
    for _ in 0..100 {
        if !registry.list(Some("session-a")).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !registry.list(Some("session-a")).is_empty(),
        "job never registered"
    );
    signal.cancel();
    let outcome = task.await.expect("join");
    assert_eq!(outcome, Err("ABORTED".to_owned()));
    // The aborted call takes its record with it.
    for _ in 0..100 {
        if registry.list(Some("session-a")).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(registry.list(Some("session-a")).is_empty());
    let _ = dir_path;
}

#[tokio::test]
async fn schema_and_description_pin_the_model_facing_contract() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = tool_with_jobs(&registry);
    let description = tool.description().to_owned();
    assert!(description.contains("Provide `description` before `command` in the arguments."));
    assert!(
        description
            .contains("Managed `$DSH_*` variables expose current harness environment facts.")
    );
    let schema = tool.parameters();
    let keys: Vec<&String> = schema["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .collect();
    assert_eq!(
        keys,
        vec![
            "description",
            "command",
            "timeoutMs",
            "workdir",
            "run_in_background"
        ]
    );
    assert_eq!(schema["required"], json!(["description", "command"]));
    assert!(
        schema["properties"]["run_in_background"]["description"]
            .as_str()
            .expect("description")
            .contains("job_output")
    );
    assert!(
        schema["properties"]["timeoutMs"]["description"]
            .as_str()
            .expect("description")
            .contains("moves to the background as a job instead of being killed")
    );
    let _ = dir;
}

#[tokio::test]
async fn truncation_reports_the_spill_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let spill = std::env::temp_dir().join(format!("dsh-shell-spill-{}", std::process::id()));
    let tool = BashTool::new(ShellConfig {
        max_output_bytes: 64,
        spill_dir: Some(spill),
        ..ShellConfig::default()
    })
    .expect("tool");
    let output = run(
        &tool,
        dir.path(),
        json!({
            // No `$` constructs: the pinned host's `bash.exe` is the WSL
            // launcher, which re-interprets `$` in the command line before the
            // distro's bash sees it (documented host limitation).
            "command": "yes line-xxxx | head -n 200",
            "description": "many lines",
        }),
    )
    .await
    .expect("bash success");
    let rendered = text(&output);
    assert!(
        rendered.contains("[output truncated; full output: "),
        "{rendered}"
    );
    assert_eq!(output.value["stdout"]["truncated"], true);
}

#[tokio::test]
async fn spawn_failure_is_reported_with_a_coded_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool();
    let missing = dir.path().join("missing-workdir");
    let error = run(
        &tool,
        &missing,
        json!({"command": "true", "description": "d"}),
    )
    .await
    .expect_err("spawn failure");
    assert_eq!(error.code, "SUBPROCESS_SPAWN_NOT_FOUND");
    assert!(
        error.message.starts_with(
            "cannot start \"bash\": the program or the working directory does not exist"
        ),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn job_status_line_reports_the_terminal_outcome() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(JobRegistry::new());
    let tool = tool_with_jobs(&registry);
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "exit 7", "description": "fail", "run_in_background": true}),
    )
    .await
    .expect("background");
    let job_id = output.value["jobId"].as_str().expect("id").to_owned();
    let view = registry
        .wait(&job_id, 30_000, Some("session-a"), None)
        .await
        .expect("settle");
    assert_eq!(view.status, JobStatus::Completed);
    assert_eq!(view.detail.as_deref(), Some("exit code: 7"));
    assert_eq!(view.exit_code, Some(7));
    let _ = dir;
}

#[tokio::test]
async fn a_job_registration_refusal_falls_back_to_the_deadline_kill() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = Arc::new(
        JobRegistry::with_config(dsh_jobs::JobRegistryConfig {
            max_concurrent_jobs_per_owner: 1,
            ..dsh_jobs::JobRegistryConfig::default()
        })
        .expect("config"),
    );
    // Saturate the owner's budget with a running job.
    let blocker = run(
        &tool_with_jobs(&registry),
        dir.path(),
        json!({"command": "sleep 30", "description": "blocker", "run_in_background": true}),
    )
    .await
    .expect("blocker start");
    let blocker_id = blocker.value["jobId"].as_str().expect("id").to_owned();

    let tool = tool_with_jobs(&registry);
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "sleep 30", "description": "fallback", "timeoutMs": 150}),
    )
    .await
    .expect("fallback");
    assert_eq!(output.value["kind"], "foreground");
    let rendered = text(&output);
    assert!(rendered.contains("[timed out after 150ms]"), "{rendered}");
    assert!(!rendered.contains("moved to background job"), "{rendered}");
    assert_eq!(registry.list(Some("session-a")).len(), 1);
    let _ = registry.kill(&blocker_id, Some("session-a"), Some("test cleanup"));
    let _ = registry
        .wait(&blocker_id, 30_000, Some("session-a"), None)
        .await;
}

#[tokio::test]
async fn the_tool_registers_with_a_supported_schema() {
    let mut registry = dsh_tools::ToolRegistry::new();
    let jobs = Arc::new(JobRegistry::new());
    dsh_shell::register_tools_with_jobs(&mut registry, ShellConfig::default(), Some(jobs.clone()))
        .expect("register bash");
    let names = registry.names();
    assert_eq!(names, vec!["bash"]);
    let schema = registry.get("bash").expect("tool").parameters();
    dsh_tools::assert_supported_json_schema(&schema).expect("supported");
    // The output schema is validated against the declared oneOf branches.
    let output_schema = registry.get("bash").expect("tool").output_schema();
    dsh_tools::assert_supported_json_schema(&output_schema).expect("supported output");
}

// Keep PathBuf in scope for the helper signatures above.
#[allow(dead_code)]
fn _unused(path: PathBuf) -> PathBuf {
    path
}

/// A sandbox provider that passes the caller's argv through and reports one
/// fixed dialect — the consumer's contract, without a real runner.
#[derive(Debug)]
struct PassthroughSandbox {
    enforcement: dsh_sandbox::SandboxEnforcement,
    denial_signatures: Vec<String>,
    runner_failure_rules: Vec<dsh_sandbox::RunnerFailureRule>,
}

impl dsh_sandbox::SandboxProvider for PassthroughSandbox {
    fn confine(
        &self,
        argv: &[String],
        _policy: &dsh_sandbox::SandboxPolicy,
    ) -> Result<dsh_sandbox::ConfinedArgv, dsh_sandbox::SandboxError> {
        Ok(dsh_sandbox::ConfinedArgv {
            argv: argv.to_vec(),
            enforcement: self.enforcement,
            denial_signatures: self.denial_signatures.clone(),
            runner_failure_rules: self.runner_failure_rules.clone(),
        })
    }
}

fn confined_tool(
    dir: &std::path::Path,
    mode: dsh_sandbox::SandboxMode,
    provider: PassthroughSandbox,
) -> BashTool {
    tool()
        .with_sandbox_provider(Arc::new(provider))
        .with_sandbox_policy(Arc::new(dsh_shell::FixedSandboxPolicy(
            dsh_sandbox::SandboxExecutionPolicy::new(mode, dir),
        )))
}

#[tokio::test]
async fn a_denied_file_operation_reports_the_sandbox_marker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = confined_tool(
        dir.path(),
        dsh_sandbox::SandboxMode::ReadOnly,
        PassthroughSandbox {
            enforcement: dsh_sandbox::SandboxEnforcement::Full,
            denial_signatures: vec!["permission denied".to_owned()],
            runner_failure_rules: Vec::new(),
        },
    );
    let output = run(
        &tool,
        dir.path(),
        json!({
            "command": "printf 'x: Permission denied\\n' >&2; exit 1",
            "description": "denied write",
        }),
    )
    .await
    .expect("the command ran, so this is a policy denial, not an error");
    assert_eq!(output.value["sandbox"]["mode"], "read-only");
    assert_eq!(output.value["sandbox"]["denied"], true);
    assert_eq!(output.value["sandbox"]["enforcement"], "full");
    let rendered = text(&output);
    assert!(
        rendered.contains("[sandbox: file access denied under read-only mode]"),
        "{rendered}"
    );
}

#[tokio::test]
async fn a_failed_sandbox_runner_refuses_with_sandbox_unavailable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = confined_tool(
        dir.path(),
        dsh_sandbox::SandboxMode::WorkspaceWrite,
        PassthroughSandbox {
            enforcement: dsh_sandbox::SandboxEnforcement::Full,
            denial_signatures: vec!["permission denied".to_owned()],
            runner_failure_rules: vec![dsh_sandbox::RunnerFailureRule::new(vec![
                "fake-runner: ".to_owned(),
            ])],
        },
    );
    let error = run(
        &tool,
        dir.path(),
        json!({
            "command": "printf 'fake-runner: cannot open rule path: /x\\n' >&2; exit 125",
            "description": "broken runner",
        }),
    )
    .await
    .expect_err("a runner failure is a sandbox problem, not a command result");
    assert_eq!(error.code, "SANDBOX_UNAVAILABLE");
    assert_eq!(
        error.message,
        format!(
            "{} Runner failure: fake-runner: cannot open rule path: /x",
            dsh_sandbox::SandboxUnavailableError::new(
                dsh_sandbox::ConfinedSandboxMode::WorkspaceWrite,
                None
            )
            .message
        )
    );
}

#[tokio::test]
async fn danger_full_access_runs_unwrapped_and_reports_no_enforcement() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = confined_tool(
        dir.path(),
        dsh_sandbox::SandboxMode::DangerFullAccess,
        PassthroughSandbox {
            enforcement: dsh_sandbox::SandboxEnforcement::Partial,
            denial_signatures: vec!["permission denied".to_owned()],
            runner_failure_rules: Vec::new(),
        },
    );
    let output = run(
        &tool,
        dir.path(),
        json!({"command": "echo full", "description": "unconfined"}),
    )
    .await
    .expect("unconfined");
    assert_eq!(output.value["sandbox"]["mode"], "danger-full-access");
    assert_eq!(output.value["sandbox"]["denied"], false);
    assert_eq!(output.value["sandbox"]["enforcement"], Value::Null);
    assert_eq!(text(&output), "full\n");
}

#[tokio::test]
async fn a_confined_policy_without_a_provider_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool().with_sandbox_policy(Arc::new(dsh_shell::FixedSandboxPolicy(
        dsh_sandbox::SandboxExecutionPolicy::new(
            dsh_sandbox::SandboxMode::WorkspaceWrite,
            dir.path(),
        ),
    )));
    let error = run(
        &tool,
        dir.path(),
        json!({"command": "echo never", "description": "refused"}),
    )
    .await
    .expect_err("a confined policy without a backend must not run");
    assert_eq!(error.code, "SANDBOX_UNAVAILABLE");
    assert!(error.message.contains("no sandbox backend is usable"));
}

#[tokio::test]
async fn a_missing_runner_executable_refuses_with_sandbox_unavailable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tool = tool()
        .with_sandbox_provider(Arc::new(NonexistentRunner))
        .with_sandbox_policy(Arc::new(dsh_shell::FixedSandboxPolicy(
            dsh_sandbox::SandboxExecutionPolicy::new(
                dsh_sandbox::SandboxMode::ReadOnly,
                dir.path(),
            ),
        )));
    let error = run(
        &tool,
        dir.path(),
        json!({"command": "echo never", "description": "unstartable runner"}),
    )
    .await
    .expect_err("the runner never started, so the command did not run");
    assert_eq!(error.code, "SANDBOX_UNAVAILABLE");
    assert!(
        error.message.contains("Runner failure:"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("dsh-nonexistent-runner"),
        "{}",
        error.message
    );
}

/// A provider that wraps the caller's argv under a runner that does not exist.
#[derive(Debug)]
struct NonexistentRunner;

impl dsh_sandbox::SandboxProvider for NonexistentRunner {
    fn confine(
        &self,
        argv: &[String],
        _policy: &dsh_sandbox::SandboxPolicy,
    ) -> Result<dsh_sandbox::ConfinedArgv, dsh_sandbox::SandboxError> {
        let mut wrapped = vec!["dsh-nonexistent-runner".to_owned(), "--".to_owned()];
        wrapped.extend(argv.iter().cloned());
        Ok(dsh_sandbox::ConfinedArgv {
            argv: wrapped,
            enforcement: dsh_sandbox::SandboxEnforcement::Full,
            denial_signatures: vec!["read-only file system".to_owned()],
            runner_failure_rules: Vec::new(),
        })
    }
}
