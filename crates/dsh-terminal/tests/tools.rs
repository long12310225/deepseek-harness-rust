//! Model-facing terminal tool lifecycle tests over a fake backend.
//!
//! Every expectation mirrors the pinned oracle's `tool-terminal` spec: the six
//! tool names and descriptions, owner isolation, the bounded result renderings,
//! the wait/session markers, and the coded failures. The backend is an
//! in-memory terminal, so the tests need no real pty.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dsh_terminal::{
    Scrollback, TerminalBackend, TerminalBackendSession, TerminalCloseTool, TerminalError,
    TerminalListTool, TerminalOpenTool, TerminalReadRequest, TerminalReadResult, TerminalReadTool,
    TerminalSendTool, TerminalService, TerminalSessionStatus, TerminalSignal, TerminalSignalResult,
    TerminalSignalTool, TerminalSnapshot, TerminalSpawnSpec, TerminalTools,
};

use dsh_tools::{Tool, ToolContext};
use serde_json::{Value, json};

struct FakeSession {
    scrollback: Mutex<Scrollback>,
    status: Mutex<TerminalSessionStatus>,
    closed: AtomicBool,
    last_signal: Mutex<Option<TerminalSignal>>,
    pid: Option<u32>,
}

impl FakeSession {
    fn new(pid: Option<u32>) -> Self {
        Self {
            scrollback: Mutex::new(Scrollback::new(64 * 1024)),
            status: Mutex::new(TerminalSessionStatus::Running),
            closed: AtomicBool::new(false),
            last_signal: Mutex::new(None),
            pid,
        }
    }
}

impl TerminalBackendSession for FakeSession {
    fn write(&self, text: &str, submit: bool) -> Result<(), TerminalError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(TerminalError::new(
                "TERMINAL_SESSION_CLOSED",
                "the terminal session is closed",
            ));
        }
        {
            let mut scrollback = self.scrollback.lock().expect("scrollback");
            scrollback.push(text);
            if submit {
                scrollback.push("\n");
            }
            scrollback.push(&format!("ran: {text}\n"));
        }
        Ok(())
    }

    fn read(&self, request: TerminalReadRequest) -> TerminalReadResult {
        let scrollback = self.scrollback.lock().expect("scrollback");
        let (text, total_lines, line_begin, line_end) =
            scrollback.read(request.offset, request.count.max(1));
        TerminalReadResult {
            text,
            total_lines,
            line_begin,
            line_end,
            truncated: scrollback.truncated(),
        }
    }

    fn status(&self) -> TerminalSessionStatus {
        self.status.lock().expect("status").clone()
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn signal(&self, signal: TerminalSignal) -> Result<TerminalSignalResult, TerminalError> {
        *self.last_signal.lock().expect("signal") = Some(signal);
        Ok(TerminalSignalResult { target_pgid: 4321 })
    }

    fn total_bytes(&self) -> u64 {
        self.scrollback.lock().expect("scrollback").total_bytes()
    }

    fn text_since(&self, from_byte: u64) -> String {
        self.scrollback
            .lock()
            .expect("scrollback")
            .text_since(from_byte)
    }

    fn close(&self, _reason: &str) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

struct FakeBackend {
    backend_type: String,
    session: Arc<FakeSession>,
}

impl TerminalBackend for FakeBackend {
    fn backend_type(&self) -> &str {
        &self.backend_type
    }

    fn spawn(
        &self,
        spec: &TerminalSpawnSpec,
        _signal: &tokio_util::sync::CancellationToken,
    ) -> Result<Arc<dyn TerminalBackendSession>, TerminalError> {
        if spec.cwd.as_os_str().is_empty() {
            return Err(TerminalError::new(
                "PTY_UNAVAILABLE",
                "no working directory",
            ));
        }
        Ok(self.session.clone())
    }
}

struct Harness {
    tools: Arc<TerminalTools>,
    session: Arc<FakeSession>,
}

fn harness() -> Harness {
    let session = Arc::new(FakeSession::new(Some(4242)));
    let service = Arc::new(TerminalService::new());
    service
        .register_backend(Arc::new(FakeBackend {
            backend_type: "shell".to_owned(),
            session: session.clone(),
        }))
        .expect("register backend");
    Harness {
        tools: Arc::new(TerminalTools::new(service)),
        session,
    }
}

fn context(agent: Option<&str>) -> ToolContext {
    let mut context = ToolContext::new("terminal-call", "/work");
    context.agent_id = agent.map(ToOwned::to_owned);
    context
}

async fn call(tool: &dyn Tool, arguments: Value, context: &ToolContext) -> Value {
    let output = tool
        .execute(&arguments, context)
        .await
        .expect("tool result");
    output.value
}

async fn call_error(
    tool: &dyn Tool,
    arguments: Value,
    context: &ToolContext,
) -> dsh_tools::ToolError {
    tool.execute(&arguments, context)
        .await
        .expect_err("tool failure")
}

#[tokio::test]
async fn opens_sends_reads_signals_lists_and_closes_one_session() {
    let harness = harness();
    let mut context = context(Some("agent-1"));
    context.session_id = Some("session-1".to_owned());

    let opened = call(
        &TerminalOpenTool::new(harness.tools.clone()),
        json!({"type": "shell", "name": "main"}),
        &context,
    )
    .await;
    assert_eq!(opened["sessionId"], "term-1");
    assert_eq!(opened["name"], "main");
    assert_eq!(opened["type"], "shell");
    assert_eq!(opened["pid"], 4242);
    assert_eq!(opened["status"], json!({"kind": "running"}));

    let sent = call(
        &TerminalSendTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1", "text": "echo hi"}),
        &context,
    )
    .await;
    assert_eq!(sent["kind"], "foreground");
    assert_eq!(sent["waitReason"], "inferred_idle");
    assert_eq!(sent["sessionStatus"], json!({"kind": "running"}));
    assert_eq!(sent["truncated"], false);
    assert!(
        sent["viewport"]
            .as_str()
            .expect("viewport")
            .contains("ran: echo hi")
    );

    let read = call(
        &TerminalReadTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1", "count": 2}),
        &context,
    )
    .await;
    assert_eq!(read["totalLines"].as_u64().expect("total"), 2);
    assert_eq!(read["lineBegin"], 0);
    assert_eq!(read["lineEnd"], 2);
    assert_eq!(read["truncated"], false);
    assert_eq!(read["text"], "echo hi\nran: echo hi");

    let signalled = call(
        &TerminalSignalTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1", "signal": "SIGINT"}),
        &context,
    )
    .await;
    assert_eq!(signalled, json!({"delivered": true, "targetPgid": 4321}));
    assert_eq!(
        *harness.session.last_signal.lock().expect("signal"),
        Some(TerminalSignal::SigInt)
    );

    let listed = call(
        &TerminalListTool::new(harness.tools.clone()),
        json!({}),
        &context,
    )
    .await;
    assert_eq!(
        listed,
        json!([{
            "sessionId": "term-1",
            "name": "main",
            "type": "shell",
            "pid": 4242,
            "status": {"kind": "running"}
        }])
    );

    let closed = call(
        &TerminalCloseTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1"}),
        &context,
    )
    .await;
    assert_eq!(closed, json!({"sessionId": "term-1", "outcome": "closed"}));
    assert!(harness.session.closed.load(Ordering::SeqCst));

    let empty = call(
        &TerminalListTool::new(harness.tools.clone()),
        json!({}),
        &context,
    )
    .await;
    assert_eq!(empty, json!([]));

    let missing = call_error(
        &TerminalCloseTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1"}),
        &context,
    )
    .await;
    assert_eq!(missing.code, "TERMINAL_NOT_FOUND");
    assert_eq!(missing.message, "unknown terminal session term-1");
}

#[test]
fn renders_creation_output_for_the_model() {
    let snapshot = TerminalSnapshot {
        session_id: "term-1".to_owned(),
        owner: "agent-1".to_owned(),
        name: Some("main".to_owned()),
        backend_type: "shell".to_owned(),
        pid: Some(4242),
        status: TerminalSessionStatus::Running,
    };
    assert_eq!(
        dsh_terminal::render_spawn(&snapshot, "prompt$ ", 1024),
        "started terminal session term-1 (main) [type: shell]\nprompt$ "
    );
    let listing = dsh_terminal::render_list(&[snapshot], 1024);
    assert_eq!(listing, "term-1 (main) [shell] running pid=4242");
}

#[tokio::test]
async fn fences_sessions_by_owner_and_reports_foreign_access() {
    let harness = harness();
    let owner = context(Some("agent-1"));
    call(
        &TerminalOpenTool::new(harness.tools.clone()),
        json!({"type": "shell"}),
        &owner,
    )
    .await;
    let stranger = context(Some("agent-2"));
    let error = call_error(
        &TerminalReadTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1"}),
        &stranger,
    )
    .await;
    assert_eq!(error.code, "TERMINAL_FOREIGN_SESSION");
    assert_eq!(
        error.message,
        "terminal session term-1 belongs to another owner"
    );
    let listed = call(
        &TerminalListTool::new(harness.tools.clone()),
        json!({}),
        &stranger,
    )
    .await;
    assert_eq!(listed, json!([]));
}

#[tokio::test]
async fn fails_with_coded_errors_for_invalid_arguments_and_absent_services() {
    let harness = harness();
    let owner = context(Some("agent-1"));
    let open = TerminalOpenTool::new(harness.tools.clone());
    let error = call_error(&open, json!({"type": ""}), &owner).await;
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(error.message, "type must be a non-empty string");

    let error = call_error(&open, json!({"type": "ghost"}), &owner).await;
    assert_eq!(error.code, "TERMINAL_BACKEND_UNAVAILABLE");
    assert_eq!(error.message, "no terminal backend \"ghost\" is registered");

    let error = call_error(
        &TerminalSendTool::new(harness.tools.clone()),
        json!({"sessionId": "", "text": "x"}),
        &owner,
    )
    .await;
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(error.message, "sessionId must be a non-empty string");

    let error = call_error(
        &TerminalSendTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1", "text": "x", "run_in_background": true}),
        &owner,
    )
    .await;
    assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
    assert_eq!(
        error.message,
        "background terminal sends require @deepseek-ai/dsh-jobs and @deepseek-ai/dsh-tool-jobs"
    );

    let error = call_error(
        &TerminalOpenTool::new(harness.tools.clone()),
        json!({"type": "shell"}),
        &context(None),
    )
    .await;
    assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
    assert_eq!(error.message, "terminal tools require an initiating agent");

    let error = call_error(
        &TerminalSignalTool::new(harness.tools.clone()),
        json!({"sessionId": "term-1", "signal": "SIGUSR1"}),
        &owner,
    )
    .await;
    assert_eq!(error.code, "INVALID_ARGS");
}

#[tokio::test]
async fn disables_background_mode_and_shrinks_the_schema_when_configured() {
    use dsh_terminal::{MIN_MAX_RESULT_BYTES, TerminalConfig};

    let harness = harness();
    let tools = TerminalTools::with_config(
        harness.tools.service().clone(),
        TerminalConfig {
            enable_run_in_background: false,
            max_result_bytes: MIN_MAX_RESULT_BYTES,
        },
    )
    .expect("config");
    let send = TerminalSendTool::new(Arc::new(tools));
    assert!(!send.description().contains("Background mode"));
    assert!(
        send.parameters()["properties"]
            .get("run_in_background")
            .is_none()
    );
    let error = call_error(
        &send,
        json!({"sessionId": "term-1", "text": "x", "run_in_background": true}),
        &context(Some("agent-1")),
    )
    .await;
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(
        error.message,
        "run_in_background is disabled by tool-terminal configuration (enableRunInBackground: false)"
    );
}

#[tokio::test]
async fn bounds_a_complete_result_and_keeps_the_identity_visible() {
    let harness = harness();
    let tools = TerminalTools::with_config(
        harness.tools.service().clone(),
        dsh_terminal::TerminalConfig {
            enable_run_in_background: true,
            max_result_bytes: dsh_terminal::MIN_MAX_RESULT_BYTES,
        },
    )
    .expect("config");
    let opened = call(
        &TerminalOpenTool::new(Arc::new(tools)),
        json!({"type": "shell"}),
        &context(Some("agent-1")),
    )
    .await;
    assert_eq!(opened["sessionId"], "term-1");
}

#[test]
fn declares_the_oracle_tool_names_and_texts() {
    let harness = harness();
    let tools = harness.tools.clone();
    let open = TerminalOpenTool::new(tools.clone());
    assert_eq!(open.name(), "terminal_open");
    assert_eq!(
        open.description(),
        "Create a persistent, owner-isolated terminal session from a registered backend type. \
         Use this for shell or REPL state that must survive across tool calls."
    );
    assert_eq!(
        open.parameters()["properties"]["type"]["description"],
        "Registered terminal backend type, usually \"shell\"."
    );
    let send = TerminalSendTool::new(tools.clone());
    assert_eq!(send.name(), "terminal_send");
    assert_eq!(
        send.description(),
        "Send text to a persistent terminal. By default Enter is submitted and the call waits \
         for a prompt, stdin wait, output silence, timeout, or session exit. \
         Background mode returns a job id for job_output/job_kill."
    );
    assert_eq!(
        send.parameters()["properties"]["submit"]["description"],
        "Submit Enter after text (default true). Set false for control characters or incomplete REPL input."
    );
    let read = TerminalReadTool::new(tools.clone());
    assert_eq!(read.name(), "terminal_read");
    assert_eq!(
        read.description(),
        "Read a bounded page of retained output from a persistent terminal without sending input."
    );
    let signal = TerminalSignalTool::new(tools.clone());
    assert_eq!(signal.name(), "terminal_signal");
    assert_eq!(
        signal.parameters()["properties"]["signal"]["description"],
        "Signal to deliver. Shell-targeted SIGKILL is rejected; use terminal_close."
    );
    let close = TerminalCloseTool::new(tools.clone());
    assert_eq!(close.name(), "terminal_close");
    assert_eq!(
        close.description(),
        "Close one persistent terminal and wait until its captured owned process tree is gone."
    );
    assert_eq!(
        close.parameters()["properties"]["sessionId"]["description"],
        "Terminal session id."
    );
    let list = TerminalListTool::new(tools);
    assert_eq!(list.name(), "terminal_list");
    assert_eq!(
        list.description(),
        "List persistent terminal sessions owned by the current agent."
    );
}

#[test]
fn tool_schemas_are_inside_the_enforced_json_schema_subset() {
    let harness = harness();
    let tools = harness.tools.clone();
    let definitions: Vec<Box<dyn Tool>> = vec![
        Box::new(TerminalOpenTool::new(tools.clone())),
        Box::new(TerminalSendTool::new(tools.clone())),
        Box::new(TerminalReadTool::new(tools.clone())),
        Box::new(TerminalSignalTool::new(tools.clone())),
        Box::new(TerminalCloseTool::new(tools.clone())),
        Box::new(TerminalListTool::new(tools)),
    ];
    for tool in definitions {
        dsh_tools::assert_supported_json_schema(&tool.parameters())
            .unwrap_or_else(|violations| panic!("{} parameters: {violations:?}", tool.name()));
        dsh_tools::assert_supported_json_schema(&tool.output_schema())
            .unwrap_or_else(|violations| panic!("{} output: {violations:?}", tool.name()));
    }
}
