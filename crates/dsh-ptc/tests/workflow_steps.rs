//! Workflow step model: hooks, success/failure/skip outcomes, fatal misuse, and
//! the model-facing `workflow` tool.

use dsh_ptc::{
    ChildResult, ChildStartRequest, NodePtcConfig, NodePtcRuntime, NoopObserver,
    WorkflowAgentEndInfo, WorkflowAgentInfo, WorkflowChild, WorkflowChildPort, WorkflowConfig,
    WorkflowEngine, WorkflowMeta, WorkflowObserver, WorkflowResultInfo, WorkflowRunInfo,
    WorkflowStartRequest, WorkflowStopReason, WorkflowTool, WorkflowToolConfig, validate_meta,
};
use dsh_session::{SessionHandle, SessionHeader, SessionStore};
use dsh_tools::{Tool, ToolContext};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

fn node() -> String {
    std::env::var("DSH_NODE").unwrap_or_else(|_| "node".to_owned())
}

fn runtime() -> Arc<NodePtcRuntime> {
    Arc::new(
        NodePtcRuntime::new(NodePtcConfig {
            node_executable: node().into(),
            ..NodePtcConfig::default()
        })
        .expect("runtime"),
    )
}

struct FakeChild {
    id: String,
    outcome: Mutex<Option<ChildResult>>,
    disposed: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl WorkflowChild for FakeChild {
    fn child_id(&self) -> &str {
        &self.id
    }

    async fn result(&self) -> Result<ChildResult, String> {
        Ok(self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .expect("one result per child"))
    }

    async fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FakePort {
    outcomes: Mutex<VecDeque<ChildResult>>,
    prompts: Mutex<Vec<String>>,
    disposed: Arc<AtomicBool>,
    next: AtomicU64,
}

impl FakePort {
    fn with_outcomes(outcomes: Vec<ChildResult>) -> Self {
        Self {
            outcomes: Mutex::new(outcomes.into()),
            ..Self::default()
        }
    }
}

#[async_trait::async_trait]
impl WorkflowChildPort for FakePort {
    async fn start_child(
        &self,
        _provider: &str,
        request: ChildStartRequest,
    ) -> Result<Arc<dyn WorkflowChild>, String> {
        self.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.prompt.clone());
        let outcome = self
            .outcomes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .unwrap_or(ChildResult {
                output: vec![json!({"type": "text", "text": request.prompt})],
                structured: None,
                stop_reason: "completed".to_owned(),
            });
        let id = format!("child-{}", self.next.fetch_add(1, Ordering::SeqCst) + 1);
        Ok(Arc::new(FakeChild {
            id,
            outcome: Mutex::new(Some(outcome)),
            disposed: Arc::clone(&self.disposed),
        }))
    }
}

#[derive(Default)]
struct RecordingObserver {
    events: Mutex<Vec<String>>,
}

impl RecordingObserver {
    fn drain(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl WorkflowObserver for RecordingObserver {
    fn start(&self, info: &WorkflowRunInfo) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("start:{}", info.meta.name));
    }

    fn phase(&self, _info: &WorkflowRunInfo, title: &str) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("phase:{title}"));
    }

    fn log(&self, _info: &WorkflowRunInfo, message: &str) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("log:{message}"));
    }

    fn agent_start(&self, _info: &WorkflowRunInfo, agent: &WorkflowAgentInfo) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("agent-start:{}:{}", agent.seq, agent.label));
    }

    fn agent_end(&self, _info: &WorkflowRunInfo, agent: &WorkflowAgentEndInfo) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!(
                "agent-end:{}:{}",
                agent.info.seq,
                agent.outcome.as_str()
            ));
    }

    fn end(&self, _info: &WorkflowRunInfo, result: &WorkflowResultInfo) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!(
                "end:{}:{}",
                result.stop_reason.as_str(),
                result.agents_started
            ));
    }
}

fn engine(port: Arc<FakePort>, observer: Arc<dyn WorkflowObserver>) -> Arc<WorkflowEngine> {
    Arc::new(
        WorkflowEngine::new(
            runtime(),
            port,
            observer,
            WorkflowConfig {
                sync_timeout_ms: 5_000,
                ..WorkflowConfig::default()
            },
        )
        .expect("engine"),
    )
}

fn start_request(script: &str, args: Value) -> WorkflowStartRequest {
    WorkflowStartRequest {
        script: script.to_owned(),
        meta: json!({"name": "demo", "description": "Fixture workflow"}),
        args: Some(args),
        subagent_provider: None,
        max_total_agents: None,
        cwd: std::env::temp_dir(),
        signal: None,
        observer: None,
    }
}

#[tokio::test]
async fn runs_the_hooks_and_reports_success() {
    let port = Arc::new(FakePort::with_outcomes(vec![
        ChildResult {
            output: vec![json!({"type": "text", "text": "alpha text"})],
            structured: None,
            stop_reason: "completed".to_owned(),
        },
        ChildResult {
            output: vec![json!({"type": "text", "text": "ignored"})],
            structured: None,
            stop_reason: "failed".to_owned(),
        },
    ]));
    let observer = Arc::new(RecordingObserver::default());
    let engine = engine(
        Arc::clone(&port),
        Arc::clone(&observer) as Arc<dyn WorkflowObserver>,
    );
    let script = r"
phase('scan')
log('starting')
const first = await agent('alpha prompt', { label: 'A' })
const second = await agent('beta prompt', { label: 'B' })
const items = await parallel([async () => 1, async () => { throw new Error('boom') }])
const piped = await pipeline([1, 2], async (previous, item) => previous + item, async (previous) => previous * 10)
return { first, second, items, piped, label: args.label }
";
    let run = engine
        .start(start_request(script, json!({"label": "fixture"})))
        .expect("start");
    let result = run.result().await;
    run.dispose().await;
    assert_eq!(result.stop_reason, WorkflowStopReason::Completed);
    assert_eq!(result.agents_started, 2);
    assert_eq!(
        result.value,
        json!({
            "first": "alpha text",
            "second": null,
            "items": [1, null],
            "piped": [20, 40],
            "label": "fixture",
        })
    );
    assert_eq!(
        observer.drain(),
        vec![
            "start:demo".to_owned(),
            "phase:scan".to_owned(),
            "log:starting".to_owned(),
            "agent-start:1:A".to_owned(),
            "agent-end:1:completed".to_owned(),
            "agent-start:2:B".to_owned(),
            "agent-end:2:failed".to_owned(),
            "end:completed:2".to_owned(),
        ]
    );
    assert_eq!(
        port.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec!["alpha prompt".to_owned(), "beta prompt".to_owned()]
    );
    assert!(port.disposed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_failing_stage_skips_only_its_item() {
    let port = Arc::new(FakePort::with_outcomes(Vec::new()));
    let observer = Arc::new(RecordingObserver::default());
    let engine = engine(port, observer);
    let script = r"
const items = await pipeline(['a', 'b'], async (value) => {
  if (value === 'a') throw new Error('a failed')
  return value.toUpperCase()
})
return { items }
";
    let run = engine
        .start(start_request(script, Value::Null))
        .expect("start");
    let result = run.result().await;
    assert_eq!(result.value, json!({"items": [null, "B"]}));
}

#[tokio::test]
async fn hook_misuse_ends_the_run_with_its_code() {
    let engine = engine(Arc::new(FakePort::default()), Arc::new(NoopObserver));
    let run = engine
        .start(start_request("await agent('')", Value::Null))
        .expect("start");
    let result = run.result().await;
    assert_eq!(result.stop_reason, WorkflowStopReason::Error);
    assert_eq!(
        result.error_code,
        Some(dsh_ptc::WorkflowErrorCode::InvalidArgument)
    );
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("agent() requires a non-empty prompt string"),
        "error was {:?}",
        result.error
    );
}

#[tokio::test]
async fn unsupported_hook_options_are_fatal() {
    let engine = engine(Arc::new(FakePort::default()), Arc::new(NoopObserver));
    let run = engine
        .start(start_request(
            "await agent('prompt', { effort: 'high' })",
            Value::Null,
        ))
        .expect("start");
    let result = run.result().await;
    assert_eq!(
        result.error_code,
        Some(dsh_ptc::WorkflowErrorCode::UnsupportedOption)
    );
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("agent() option \"effort\" is deferred"),
        "error was {:?}",
        result.error
    );
}

#[tokio::test]
async fn a_non_json_return_value_is_unserializable() {
    let engine = engine(Arc::new(FakePort::default()), Arc::new(NoopObserver));
    let run = engine
        .start(start_request("return () => 1", Value::Null))
        .expect("start");
    let result = run.result().await;
    assert_eq!(
        result.error_code,
        Some(dsh_ptc::WorkflowErrorCode::ResultUnserializable)
    );
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Return only JSON-serializable objects/arrays/scalars."),
        "error was {:?}",
        result.error
    );
}

#[tokio::test]
async fn the_agent_cap_stops_a_runaway_script() {
    let engine = Arc::new(
        WorkflowEngine::new(
            runtime(),
            Arc::new(FakePort::with_outcomes(Vec::new())),
            Arc::new(NoopObserver),
            WorkflowConfig {
                max_total_agents: 1,
                ..WorkflowConfig::default()
            },
        )
        .expect("engine"),
    );
    let run = engine
        .start(start_request(
            "await agent('one'); await agent('two')",
            Value::Null,
        ))
        .expect("start");
    let result = run.result().await;
    assert_eq!(
        result.error_code,
        Some(dsh_ptc::WorkflowErrorCode::AgentCap)
    );
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("this run reached its total agent cap (1)"),
        "error was {:?}",
        result.error
    );
}

#[test]
fn meta_validation_rejects_unknown_fields() {
    let error = validate_meta(&json!({"name": "demo", "description": "d", "extra": 1}))
        .expect_err("invalid meta");
    assert_eq!(error.code, dsh_ptc::WorkflowErrorCode::MetaInvalid);
    assert_eq!(
        error.message,
        "invalid meta: meta.extra is not a recognized field (name/description/whenToUse/phases)"
    );
    let ok = validate_meta(&json!({
        "name": "demo",
        "description": "d",
        "phases": [{"title": "scan"}, {"title": "fix", "model": "x"}],
    }))
    .expect("valid");
    assert_eq!(ok.phases.len(), 2);
    assert_eq!(ok.phases[1].model.as_deref(), Some("x"));
}

#[tokio::test]
async fn the_workflow_tool_renders_and_records_the_run() {
    let session = SessionHandle::new(SessionStore::new(SessionHeader::new(
        dsh_types::SessionId::new("workflow-fixture"),
        1,
    )));
    let port = Arc::new(FakePort::with_outcomes(vec![
        ChildResult {
            output: vec![json!({"type": "text", "text": "first"})],
            structured: None,
            stop_reason: "completed".to_owned(),
        },
        ChildResult {
            output: vec![json!({"type": "text", "text": "second"})],
            structured: None,
            stop_reason: "completed".to_owned(),
        },
    ]));
    let engine = engine(Arc::clone(&port), Arc::new(NoopObserver));
    let tool = WorkflowTool::new(engine, WorkflowToolConfig::default());
    let arguments = json!({
        "script": "const a = await agent('one'); const b = await agent('two'); return { a, b }",
        "meta": {"name": "demo", "description": "Fixture workflow"},
    });
    let context = ToolContext::new("call-1", std::env::temp_dir()).with_session(session.clone());
    let output = tool.execute(&arguments, &context).await.expect("run");
    assert_eq!(output.value["kind"], json!("foreground"));
    assert_eq!(output.value["agentsStarted"], json!(2));
    assert_eq!(output.value["result"], json!({"a": "first", "b": "second"}));
    assert_eq!(
        output.content[0]["text"],
        json!(
            "workflow \"demo\" completed (2 agents).\nReturn value:\n{\n  \"a\": \"first\",\n  \"b\": \"second\"\n}"
        )
    );
    let recorded: Vec<String> = session
        .snapshot()
        .events
        .iter()
        .map(|event| event.event_type.clone())
        .collect();
    assert_eq!(
        recorded,
        vec![
            "tool-workflow/run-start",
            "tool-workflow/agent-start",
            "tool-workflow/agent-end",
            "tool-workflow/agent-start",
            "tool-workflow/agent-end",
            "tool-workflow/run-end",
        ]
    );
    assert_eq!(tool.description(), dsh_ptc::WORKFLOW_DESCRIPTION);
    assert_eq!(
        tool.parameters()["properties"]["script"]["type"],
        json!("string")
    );
    assert!(tool.parameters()["properties"]["run_in_background"].is_null());
}

#[tokio::test]
async fn the_workflow_tool_reports_a_failed_run() {
    let engine = engine(Arc::new(FakePort::default()), Arc::new(NoopObserver));
    let tool = WorkflowTool::new(engine, WorkflowToolConfig::default());
    let arguments = json!({
        "script": "throw new Error('script exploded')",
        "meta": {"name": "demo", "description": "Fixture workflow"},
    });
    let error = tool
        .execute(
            &arguments,
            &ToolContext::new("call-1", std::env::temp_dir()),
        )
        .await
        .expect_err("run failed");
    assert_eq!(error.code, "RUN_FAILED");
    assert!(
        error.message.starts_with("workflow run failed: "),
        "message was {:?}",
        error.message
    );
    assert!(
        error.message.contains("script exploded"),
        "message was {:?}",
        error.message
    );
}

#[test]
fn run_info_carries_the_validated_meta() {
    let info = WorkflowRunInfo {
        id: "run-1".to_owned(),
        meta: WorkflowMeta {
            name: "demo".to_owned(),
            description: "d".to_owned(),
            when_to_use: None,
            phases: Vec::new(),
        },
    };
    assert_eq!(info.meta.name, "demo");
}
