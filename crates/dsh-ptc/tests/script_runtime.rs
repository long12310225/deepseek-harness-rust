//! Script-runtime fixture: a JS program that calls two tools, the exact control
//! frames it produces, error propagation, and the model-facing render.

use dsh_ptc::{
    NodePtcConfig, NodePtcRuntime, PtcCallLimits, PtcProgramFormat, RunCodeTool, ToolBindings,
    decode, render_run_output, run_code_flavor,
};
use dsh_session::{SessionHandle, SessionHeader, SessionStore};
use dsh_tools::{
    Tool, ToolContext, ToolError, ToolOutput, ToolPipeline, ToolRegistry, object_schema,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

fn node() -> String {
    std::env::var("DSH_NODE").unwrap_or_else(|_| "node".to_owned())
}

struct Alpha;

#[async_trait::async_trait]
impl Tool for Alpha {
    fn name(&self) -> &str {
        "alpha"
    }

    fn description(&self) -> &str {
        "Double a number"
    }

    fn parameters(&self) -> Value {
        object_schema(&[("value", json!({"type": "integer"}))], &["value"])
    }

    fn output_schema(&self) -> Value {
        object_schema(&[("value", json!({"type": "integer"}))], &["value"])
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let value = arguments["value"].as_i64().unwrap_or_default();
        Ok(ToolOutput::new(
            json!({"value": value * 2}),
            vec![json!({"type": "text", "text": format!("alpha doubled {value}")})],
        ))
    }
}

struct Beta;

#[async_trait::async_trait]
impl Tool for Beta {
    fn name(&self) -> &str {
        "beta"
    }

    fn description(&self) -> &str {
        "Always fails"
    }

    fn parameters(&self) -> Value {
        object_schema(&[], &[])
    }

    fn output_schema(&self) -> Value {
        object_schema(&[], &[])
    }

    async fn execute(
        &self,
        _arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::new("E_BETA", "beta failed"))
    }
}

fn registry() -> Arc<ToolRegistry> {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(Alpha)).expect("alpha");
    registry.register(Arc::new(Beta)).expect("beta");
    Arc::new(registry)
}

fn session() -> SessionHandle {
    SessionHandle::new(SessionStore::new(SessionHeader::new(
        dsh_types::SessionId::new("ptc-fixture"),
        1,
    )))
}

fn context(session: SessionHandle) -> ToolContext {
    ToolContext::new("call-1", std::env::temp_dir()).with_session(session)
}

fn runtime_with_output_cap(max_output_bytes: usize) -> Arc<NodePtcRuntime> {
    Arc::new(
        NodePtcRuntime::new(NodePtcConfig {
            node_executable: node().into(),
            max_output_bytes,
            ..NodePtcConfig::default()
        })
        .expect("runtime"),
    )
}

fn tool(runtime: Arc<NodePtcRuntime>) -> RunCodeTool {
    RunCodeTool::new(
        runtime,
        registry(),
        Arc::new(ToolPipeline::default()),
        PtcCallLimits::default(),
    )
    .expect("tool")
}

#[tokio::test]
async fn calls_two_tools_and_returns_a_value() {
    let session = session();
    let tool = tool(runtime_with_output_cap(1 << 20));
    let arguments = json!({
        "code": "const first = await tools.alpha({ value: 21 });\ninspect(first);\nlet failure = '';\ntry { await tools.beta({}); } catch (error) { failure = error.name + ':' + error.toolName + ':' + error.message; }\ninspect(failure);\nreturn { sum: first.value + 1 };",
        "description": "Call two tools",
    });
    let output = tool
        .execute(&arguments, &context(session.clone()))
        .await
        .expect("run");
    assert_eq!(
        output.value["logs"],
        json!(["alpha doubled 21\n", "ToolCallError:beta:beta failed\n"])
    );
    let content = output.content[0]["text"].as_str().expect("text");
    assert_eq!(
        content,
        "alpha doubled 21\nToolCallError:beta:beta failed\n"
    );

    let events = session.snapshot().events;
    let started: Vec<&Value> = events
        .iter()
        .filter(|event| event.event_type == "tool/ptc-dispatch-start")
        .map(|event| &event.data)
        .collect();
    assert_eq!(started.len(), 2);
    assert_eq!(started[0]["name"], json!("alpha"));
    assert_eq!(started[0]["subCallId"], json!("call-1:ptc:1"));
    assert_eq!(started[0]["arguments"], json!({"value": 21}));
    assert_eq!(started[1]["name"], json!("beta"));
    assert_eq!(started[1]["subCallId"], json!("call-1:ptc:2"));
    let settled: Vec<&Value> = events
        .iter()
        .filter(|event| event.event_type == "tool/ptc-dispatch")
        .map(|event| &event.data)
        .collect();
    assert_eq!(settled.len(), 2);
    assert_eq!(settled[0]["isError"], json!(false));
    assert_eq!(settled[0]["content"][0]["text"], json!("alpha doubled 21"));
    assert_eq!(settled[1]["isError"], json!(true));
}

#[tokio::test]
async fn raw_control_frames_match_the_birpc_shape() {
    let runtime = NodePtcRuntime::new(NodePtcConfig {
        node_executable: node().into(),
        ..NodePtcConfig::default()
    })
    .expect("runtime");
    let mut child = Command::new(node())
        .arg(runtime.bootstrap_path())
        .arg("65536")
        .current_dir(std::env::temp_dir())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("node");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let ready = next_line(&mut stdout).await;
    assert_eq!(ready, r#"{"t":"q","m":"ready","a":[5]}"#);

    let run = json!({
        "code": "const value = await tools.alpha({ value: 21 }); inspect(value); return value;",
        "programFormat": "function-body",
        "retainsState": false,
        "discardCompletion": false,
        "namespaces": [{
            "global": "tools",
            "names": ["alpha"],
            "errorClass": {"name": "ToolCallError", "memberNameProperty": "toolName"},
        }],
        "maxOutputBytes": 65536,
    });
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let call = dsh_ptc::encode_call("1", "run", &[json!(cwd), run]);
    stdin.write_all(call.as_bytes()).await.expect("write");

    let invoke = next_line(&mut stdout).await;
    let frame = decode(&invoke).expect("invoke frame");
    let dsh_ptc::WireFrame::Call { id, method, args } = frame else {
        panic!("expected a call frame, got {invoke}");
    };
    assert_eq!(method, "invoke");
    assert_eq!(args[0], json!("tools"));
    assert_eq!(args[1], json!("alpha"));
    assert_eq!(args[2], json!({"value": 21}));
    assert_eq!(
        invoke,
        format!(
            "{{\"t\":\"q\",\"i\":\"{id}\",\"m\":\"invoke\",\"a\":[\"tools\",\"alpha\",{{\"value\":21}}]}}"
        )
    );
    let reply = dsh_ptc::encode_result(&id, &json!({"value": {"value": 42}}));
    stdin.write_all(reply.as_bytes()).await.expect("write");

    let log = next_line(&mut stdout).await;
    assert_eq!(log, r#"{"t":"q","m":"log","a":["{ value: 42 }\n"]}"#);

    let settled = next_line(&mut stdout).await;
    assert_eq!(settled, r#"{"t":"s","i":"1","r":{"value":{"value":42}}}"#);
    drop(stdin);
    reap(&mut child).await;
}

#[tokio::test]
async fn tool_failure_reaches_the_program_as_a_typed_rejection() {
    let tool = tool(runtime_with_output_cap(1 << 20));
    let arguments = json!({
        "code": "try { await tools.beta({}); } catch (error) { inspect(error.name); inspect(error.toolName); inspect(error.message); }\nreturn null;",
        "description": "Handle a failure",
    });
    let output = tool
        .execute(&arguments, &context(session()))
        .await
        .expect("run");
    assert_eq!(
        output.value["logs"],
        json!(["ToolCallError\n", "beta\n", "beta failed\n"])
    );
}

#[tokio::test]
async fn a_timeout_is_reported_with_the_oracle_diagnostic() {
    let tool = tool(runtime_with_output_cap(1 << 20));
    let arguments = json!({
        "code": "await new Promise(() => {});",
        "description": "Hang forever",
        "timeoutMs": 1500,
    });
    let error = tool
        .execute(&arguments, &context(session()))
        .await
        .expect_err("timeout");
    assert_eq!(error.code, "CODE_RUN_FAILED");
    assert_eq!(
        error.message,
        "code run failed (timeout): execution timed out during execution (1500ms)"
    );
}

#[tokio::test]
async fn captured_output_is_truncated_with_the_notice() {
    let runtime = runtime_with_output_cap(64);
    let tool = RunCodeTool::new(
        runtime,
        registry(),
        Arc::new(ToolPipeline::default()),
        PtcCallLimits::default(),
    )
    .expect("tool");
    let arguments = json!({
        "code": "inspect('x'.repeat(4096));",
        "description": "Print a lot",
    });
    let output = tool
        .execute(&arguments, &context(session()))
        .await
        .expect("run");
    assert_eq!(output.value["outputTruncated"], json!(true));
    let render = output
        .content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(
        render.ends_with(
            "Program completed. Output was truncated; read current state for missing information without repeating completed actions."
        ),
        "render was {render:?}"
    );
}

#[tokio::test]
async fn a_silent_program_renders_the_empty_notice() {
    let tool = tool(runtime_with_output_cap(1 << 20));
    let arguments = json!({"code": "return 1;", "description": "Return quietly"});
    let output = tool
        .execute(&arguments, &context(session()))
        .await
        .expect("run");
    assert_eq!(output.value["logs"], json!([]));
    assert_eq!(
        output.content[0]["text"],
        json!("(run_code completed with no output)")
    );
}

#[tokio::test]
async fn exhausting_the_tool_call_allowance_terminates_the_program() {
    // 120000 ms of budget at one attempt per minute allows two calls.
    let tool = RunCodeTool::new(
        runtime_with_output_cap(1 << 20),
        registry(),
        Arc::new(ToolPipeline::default()),
        PtcCallLimits {
            max_sub_calls_per_minute: 1,
            max_parallel_sub_calls: 10,
        },
    )
    .expect("tool");
    let arguments = json!({
        "code": "await tools.alpha({ value: 1 });\nawait tools.alpha({ value: 2 });\nawait tools.alpha({ value: 3 });",
        "description": "Loop past the allowance",
    });
    let error = tool
        .execute(&arguments, &context(session()))
        .await
        .expect_err("allowance exhausted");
    assert_eq!(error.code, "CODE_RUN_FAILED");
    assert_eq!(
        error.message,
        "code run failed (abort): run_code exceeded its limit of 2 tool calls (1 per minute of its timeout); call 3 was not dispatched. The run_code program may contain an infinite loop. Check loop termination or split the work into smaller run_code calls."
    );
}

#[tokio::test]
async fn an_empty_description_is_rejected_before_any_process_starts() {
    let tool = tool(runtime_with_output_cap(1 << 20));
    let error = tool
        .execute(
            &json!({"code": "return 1;", "description": "   "}),
            &context(session()),
        )
        .await
        .expect_err("invalid description");
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(
        error.message,
        "invalid description: expected a non-empty string"
    );
}

#[test]
fn description_and_schema_are_the_oracle_text() {
    let tool = tool(runtime_with_output_cap(1 << 20));
    let flavor = run_code_flavor(PtcProgramFormat::FunctionBody);
    let expected = format!(
        "{} {} Each program starts in the Session's current directory. Running programs keep their initial directory.",
        flavor.description,
        dsh_ptc::PER_CALL_EXECUTION_INSTRUCTIONS
    );
    assert_eq!(tool.description(), expected.as_str());
    assert_eq!(
        tool.parameters(),
        json!({
            "type": "object",
            "properties": {
                "code": {"type": "string", "description": "The program: the body of an async TypeScript function."},
                "description": {"type": "string", "description": dsh_ptc::RUN_CODE_DESCRIPTION_PARAM_DESCRIPTION},
                "timeoutMs": {
                    "type": "number",
                    "description": "Positive elapsed-time budget in milliseconds, including nested tool and approval waits. Default 120000; capped at 600000. Zero does not disable the deadline.",
                },
            },
            "required": ["code", "description"],
        })
    );
    assert_eq!(
        tool.output_schema()["properties"]["logs"],
        json!({"type": "array", "items": {"type": "string"}})
    );
}

#[test]
fn binding_names_are_dispatched_per_namespace() {
    let registry = registry();
    let bindings = ToolBindings::new(
        registry,
        Arc::new(ToolPipeline::default()),
        context(session()),
        "run_code",
    );
    assert_eq!(
        bindings.names(),
        vec!["alpha".to_owned(), "beta".to_owned()]
    );
}

#[test]
fn render_includes_the_sandbox_notice() {
    let result = dsh_ptc::PtcRunResult {
        sandbox: Some(dsh_ptc::PtcRunSandbox {
            mode: "workspace-write".to_owned(),
            denied: true,
            enforcement: Some("partial".to_owned()),
        }),
        ..dsh_ptc::PtcRunResult::default()
    };
    let content = render_run_output("run_code", &["hi\n".to_owned()], &result);
    assert_eq!(content[0]["text"], json!("hi\n"));
    assert_eq!(
        content[1]["text"],
        json!(
            "File sandbox enforcement is partial on this host.\nThe workspace-write file sandbox denied an operation."
        )
    );
}

async fn next_line(reader: &mut BufReader<tokio::process::ChildStdout>) -> String {
    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
        .await
        .expect("control frame within 20s")
        .expect("read");
    assert_ne!(read, 0, "control channel closed unexpectedly");
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    line
}

async fn reap(child: &mut Child) {
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
}
