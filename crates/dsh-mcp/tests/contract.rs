//! Contract tests mirroring the pinned oracle specs for the MCP client,
//! registry, tool discovery, tool calls, resources, and failure containment.
//!
//! Every server is the scripted stdio fixture `tests/fixture-server.mjs`; no
//! network or external service is involved.

use dsh_mcp::{
    LIST_RESOURCE_TEMPLATES, LIST_RESOURCES, McpError, McpRegistry, McpServerConfig,
    McpServerStatus, READ_RESOURCE, ReconnectConfig, ToolLoading, public_tool_name,
    unregister_tools,
};
use dsh_tools::{
    ToolCall, ToolContext, ToolError, ToolExecutionResult, ToolPipeline, ToolRegistry,
};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn node() -> String {
    std::env::var("NODE").unwrap_or_else(|_| "node".to_owned())
}

fn fixture_path() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixture-server.mjs")
        .to_string_lossy()
        .into_owned()
}

fn config(name: &str, mode: &str) -> McpServerConfig {
    McpServerConfig::stdio(name, node())
        .with_args(vec![fixture_path()])
        .with_env("MCP_FIXTURE_MODE", mode)
}

fn context_for(agent: &str) -> ToolContext {
    let mut context = ToolContext::new("call", "/tmp");
    context.agent_id = Some(agent.to_owned());
    context
}

async fn execute(registry: &ToolRegistry, name: &str, arguments: Value) -> ToolExecutionResult {
    execute_for(registry, name, arguments, "test-agent").await
}

async fn execute_for(
    registry: &ToolRegistry,
    name: &str,
    arguments: Value,
    agent: &str,
) -> ToolExecutionResult {
    registry
        .execute(
            ToolCall::new("call", name, arguments),
            &context_for(agent),
            &ToolPipeline::default(),
        )
        .await
}

fn success(result: ToolExecutionResult) -> dsh_tools::ToolSuccess {
    match result {
        ToolExecutionResult::Success(success) => success,
        ToolExecutionResult::Failure(failure) => {
            panic!(
                "expected success, got {}: {}",
                failure.error.code, failure.error.message
            )
        }
    }
}

fn failure(result: ToolExecutionResult) -> ToolError {
    match result {
        ToolExecutionResult::Failure(failure) => failure.error,
        ToolExecutionResult::Success(success) => {
            panic!("expected failure, got {:?}", success.value)
        }
    }
}

fn text_of(content: &[Value]) -> String {
    content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

async fn start(servers: &[(&str, &str)]) -> (Arc<McpRegistry>, ToolRegistry) {
    let registry = Arc::new(McpRegistry::new());
    for (name, mode) in servers {
        registry
            .register(config(name, mode))
            .await
            .expect("register");
    }
    let mut tools = ToolRegistry::new();
    registry.register_tools(&mut tools).expect("register tools");
    (registry, tools)
}

#[tokio::test]
async fn registry_discovers_tools_under_server_qualified_names() {
    let registry = McpRegistry::new();
    let server = registry
        .register(config("fixture", "full"))
        .await
        .expect("register");
    match server.status() {
        McpServerStatus::Connected { tool_count, .. } => {
            assert_eq!(tool_count, registry.tool_names().len())
        }
        other => panic!("unexpected status: {other:?}"),
    }

    let names = registry.tool_names();
    assert!(names.contains(&"mcp__fixture__add".to_owned()));
    assert!(names.contains(&"mcp__fixture__greet".to_owned()));
    assert!(names.contains(&"mcp__fixture__nodesc".to_owned()));
    // Raw names are never registered.
    assert!(!names.contains(&"add".to_owned()));
    // A dotted raw name is normalized with an identity hash.
    let dotted = public_tool_name("fixture", "admin.reset");
    assert!(dotted.starts_with("mcp__fixture__admin_reset_"));
    assert!(names.contains(&dotted));

    let tools = registry.tools();
    let add = tools
        .iter()
        .find(|tool| tool.name() == "mcp__fixture__add")
        .expect("add");
    assert_eq!(add.description(), "Adds two numbers.");
    assert_eq!(add.parameters()["required"], json!(["a", "b"]));
    let nodesc = tools
        .iter()
        .find(|tool| tool.name() == "mcp__fixture__nodesc")
        .expect("nodesc");
    assert_eq!(nodesc.description(), "");
}

#[tokio::test]
async fn discovery_aggregates_server_pages() {
    let registry = McpRegistry::new();
    registry
        .register(config("paged", "pagination"))
        .await
        .expect("register");
    let names = registry.tool_names();
    assert_eq!(names.len(), 15);
    assert!(names.contains(&"mcp__paged__add".to_owned()));
    assert!(names.contains(&"mcp__paged__structured".to_owned()));
}

#[tokio::test]
async fn a_server_without_tools_connects_with_an_empty_tool_set() {
    for mode in ["none", "resources-only"] {
        let registry = McpRegistry::new();
        let server = registry
            .register(config("quiet", mode))
            .await
            .expect("register");
        assert!(registry.tool_names().is_empty(), "{mode}");
        match server.status() {
            McpServerStatus::Connected { tool_count, .. } => assert_eq!(tool_count, 0),
            other => panic!("{mode}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn duplicate_server_names_are_refused_before_connecting() {
    let registry = McpRegistry::new();
    registry
        .register(config("dup", "full"))
        .await
        .expect("first");
    let error = registry
        .register(config("dup", "full"))
        .await
        .expect_err("second registration");
    assert_eq!(
        error.to_string(),
        "mcp-client: serverName \"dup\" is already in use by another mcp-client instance — pick a unique serverName in cordis.yml"
    );
    // The first instance keeps serving.
    assert!(!registry.tool_names().is_empty());
}

#[tokio::test]
async fn a_duplicate_raw_tool_name_rejects_the_listing() {
    let registry = McpRegistry::new();
    let error = registry
        .register(config("dup", "duplicate"))
        .await
        .expect_err("duplicate tool list");
    assert_eq!(
        error.to_string(),
        "mcp-client(dup): server listed tool \"dup\" more than once — invalid tool list"
    );
    assert!(registry.tool_names().is_empty());
    // The failed entry stays visible for containment, as the oracle's plugin does.
    assert_eq!(registry.names(), vec!["dup".to_owned()]);
}

#[tokio::test]
async fn invalid_server_names_are_rejected() {
    let registry = McpRegistry::new();
    let error = registry
        .register(McpServerConfig::stdio("bad name", node()).with_args(vec![fixture_path()]))
        .await
        .expect_err("invalid name");
    assert_eq!(
        error.to_string(),
        "mcp-client: serverName \"bad name\" must match [A-Za-z0-9_-]{1,32}"
    );
    assert!(registry.names().is_empty());
}

#[tokio::test]
async fn tool_calls_render_content_in_block_order() {
    let (_, tools) = start(&[("fixture", "full")]).await;

    let add = success(execute(&tools, "mcp__fixture__add", json!({"a": 2, "b": 3})).await);
    assert_eq!(
        add.value,
        json!({"content": [{"type": "text", "text": "5"}]})
    );
    assert_eq!(add.content, vec![json!({"type": "text", "text": "5"})]);

    let greet = success(execute(&tools, "mcp__fixture__greet", json!({"name": "World"})).await);
    assert_eq!(text_of(&greet.content), "Hello, World!");
}

#[tokio::test]
async fn tool_calls_send_the_raw_name_on_the_wire() {
    let (_, tools) = start(&[("fixture", "full")]).await;
    let dotted = public_tool_name("fixture", "admin.reset");
    let result = success(execute(&tools, &dotted, json!({})).await);
    assert_eq!(text_of(&result.content), "reset done");

    let raw = success(execute(&tools, "mcp__fixture__raw", json!({})).await);
    assert_eq!(text_of(&raw.content), "raw");
}

#[tokio::test]
async fn is_error_results_fail_visibly() {
    let (_, tools) = start(&[("fixture", "full")]).await;
    let error = failure(execute(&tools, "mcp__fixture__fail", json!({})).await);
    assert_eq!(error.code, "MCP_TOOL_ERROR");
    assert_eq!(error.message, "Something went wrong");
}

#[tokio::test]
async fn json_rpc_errors_carry_the_server_code() {
    let (_, tools) = start(&[("fixture", "full")]).await;
    let error = failure(execute(&tools, "mcp__fixture__rpc_fail", json!({})).await);
    assert_eq!(error.code, "MCP_REQUEST_FAILED");
    assert_eq!(
        error.message,
        "MCP tool \"rpc_fail\" failed: JSON-RPC error -32602: Invalid params"
    );
}

#[tokio::test]
async fn task_required_tools_are_rejected_before_dispatch() {
    let (_, tools) = start(&[("fixture", "full")]).await;
    let error = failure(execute(&tools, "mcp__fixture__task_only", json!({})).await);
    assert_eq!(error.code, "MCP_UNSUPPORTED_TASK_EXECUTION");
    assert_eq!(
        error.message,
        "Tool \"task_only\" requires task-based execution, which this bridge does not support"
    );
}

#[tokio::test]
async fn invalid_results_are_rejected() {
    let (_, tools) = start(&[("fixture", "full")]).await;
    let error = failure(execute(&tools, "mcp__fixture__invalid_result", json!({})).await);
    assert_eq!(error.code, "MCP_INVALID_RESULT");
    assert_eq!(
        error.message,
        "Tool \"invalid_result\" returned an invalid MCP result: the result has no content array"
    );
}

#[tokio::test]
async fn structured_content_is_validated_against_the_advertised_schema() {
    let (_, tools) = start(&[("fixture", "full")]).await;
    let result = success(execute(&tools, "mcp__fixture__structured", json!({})).await);
    assert_eq!(
        result.value,
        json!({
            "content": [{"type": "text", "text": "42"}],
            "structuredContent": {"answer": 42},
        })
    );
    assert_eq!(text_of(&result.content), "42");
}

#[tokio::test]
async fn image_blocks_project_the_unadmitted_diagnostic() {
    let (_, tools) = start(&[("fixture", "full")]).await;
    let result = success(execute(&tools, "mcp__fixture__image", json!({})).await);
    assert_eq!(
        text_of(&result.content),
        "Here is an image:\n\
         [image unavailable: image/png; this result was not admitted to durable model context; raw image data remains available to programmatic callers]\n\
         End of image."
    );
    // The canonical value keeps the raw block for programmatic callers.
    assert_eq!(result.value["content"][1]["type"], json!("image"));
}

#[tokio::test]
async fn tool_call_timeout_reports_mcp_timeout_and_ends_the_connection() {
    let registry = Arc::new(McpRegistry::new());
    registry
        .register(config("slow", "full").with_tool_call_timeout_ms(150))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    registry.register_tools(&mut tools).expect("register tools");

    let error = failure(execute(&tools, "mcp__slow__slow", json!({})).await);
    assert_eq!(error.code, "MCP_TIMEOUT");
    assert_eq!(
        error.message,
        "MCP tool \"slow\" failed: REQUEST_TIMEOUT: Request timed out"
    );

    let error = failure(execute(&tools, "mcp__slow__add", json!({"a": 1, "b": 1})).await);
    assert_eq!(error.code, "MCP_SERVER_UNAVAILABLE");
    assert_eq!(error.message, "mcp-client(slow): server is disconnected");
}

#[tokio::test]
async fn startup_timeout_is_reported_as_mcp_timeout() {
    let registry = McpRegistry::new();
    let error = registry
        .register(config("slow-start", "full").with_startup_timeout_ms(1))
        .await
        .expect_err("startup timeout");
    assert_eq!(error.code(), "MCP_TIMEOUT");
    assert_eq!(
        error.to_string(),
        "mcp-client(slow-start): startup timed out"
    );
}

#[tokio::test]
async fn a_crashed_server_is_contained_and_its_tools_stay_listed() {
    let (registry, tools) = start(&[("crashy", "full"), ("steady", "full")]).await;

    let crashed = success(execute(&tools, "mcp__crashy__crash", json!({})).await);
    assert_eq!(text_of(&crashed.content), "crashing");
    tokio::time::sleep(Duration::from_millis(250)).await;

    let error = failure(execute(&tools, "mcp__crashy__add", json!({"a": 1, "b": 1})).await);
    assert_eq!(error.code, "MCP_SERVER_UNAVAILABLE");
    assert_eq!(error.message, "mcp-client(crashy): server is disconnected");

    // The other server is untouched.
    let steady = success(execute(&tools, "mcp__steady__add", json!({"a": 2, "b": 2})).await);
    assert_eq!(text_of(&steady.content), "4");

    // The crashed server's last known tools stay registered during the outage.
    assert!(
        registry
            .tool_names()
            .contains(&"mcp__crashy__add".to_owned())
    );
}

#[tokio::test]
async fn an_initial_connection_failure_does_not_start_a_fleet() {
    let registry = McpRegistry::new();
    let error = registry
        .register(config("dead", "crash-on-init"))
        .await
        .expect_err("connection failure");
    assert_eq!(error.code(), "MCP_CONNECTION_CLOSED");
    assert!(registry.tool_names().is_empty());
    assert_eq!(registry.names(), vec!["dead".to_owned()]);

    // A healthy sibling still registers and serves.
    registry
        .register(config("live", "full"))
        .await
        .expect("sibling");
    let mut tools = ToolRegistry::new();
    registry.register_tools(&mut tools).expect("register tools");
    let live = success(execute(&tools, "mcp__live__greet", json!({"name": "Rust"})).await);
    assert_eq!(text_of(&live.content), "Hello, Rust!");
}

#[tokio::test]
async fn server_instructions_are_attributed() {
    let registry = McpRegistry::new();
    let server = registry
        .register(config("fixture", "full"))
        .await
        .expect("register");
    assert_eq!(
        server.instructions(),
        "### MCP server: fixture\n\nFixture instructions."
    );

    let blank = McpServerConfig::stdio("blank", node())
        .with_args(vec![fixture_path()])
        .with_env("MCP_FIXTURE_MODE", "full")
        .with_env("MCP_FIXTURE_INSTRUCTIONS", "");
    let blank = registry.register(blank).await.expect("blank register");
    assert_eq!(blank.instructions(), "");
}

#[tokio::test]
async fn oversized_instructions_reject_the_connection() {
    let registry = McpRegistry::new();
    let error = registry
        .register(config("fixture", "full").with_max_instruction_bytes(8))
        .await
        .expect_err("instructions too large");
    assert_eq!(error.code(), "MCP_INSTRUCTIONS_TOO_LARGE");
    assert_eq!(
        error.to_string(),
        "mcp-client(fixture): server instructions exceed maxInstructionBytes (8)"
    );
    assert!(registry.tool_names().is_empty());
}

#[tokio::test]
async fn configured_environment_reaches_the_child() {
    let registry = McpRegistry::new();
    registry
        .register(config("env", "full").with_env("FIXTURE_TOKEN", "explicit"))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    registry.register_tools(&mut tools).expect("register tools");
    let result = success(execute(&tools, "mcp__env__env", json!({})).await);
    assert_eq!(text_of(&result.content), "explicit");
}

#[tokio::test]
async fn refresh_keeps_the_previous_generation_on_a_fetch_failure() {
    let registry = Arc::new(McpRegistry::new());
    let server = registry
        .register(config("fixture", "full"))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    registry.register_tools(&mut tools).expect("register tools");
    success(execute(&tools, "mcp__fixture__break_list", json!({})).await);

    let before = server.discovered_tools().len();
    let error = server.refresh_tools().await.expect_err("broken listing");
    assert_eq!(error.code(), "MCP_REQUEST_FAILED");
    assert_eq!(server.discovered_tools().len(), before);
    assert!(server.is_connected());
}

#[tokio::test]
async fn closing_a_server_withdraws_its_tools() {
    let registry = McpRegistry::new();
    let server = registry
        .register(config("fixture", "full"))
        .await
        .expect("register");
    server.close().await;
    assert!(matches!(
        server.status(),
        McpServerStatus::Closed { result } if result.close_confirmed
    ));
    assert!(server.discovered_tools().is_empty());
    assert!(registry.remove("fixture").await);
    assert!(!registry.remove("fixture").await);
    assert!(registry.names().is_empty());
}

#[tokio::test]
async fn resources_list_read_and_render() {
    let registry = Arc::new(McpRegistry::new());
    registry
        .register(config("fixture", "full"))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    let names = registry
        .register_resource_tools(&mut tools)
        .expect("resource tools");
    assert_eq!(
        names,
        vec![
            "list_mcp_resources".to_owned(),
            "list_mcp_resource_templates".to_owned(),
            "read_mcp_resource".to_owned(),
        ]
    );

    let listed = success(execute(&tools, LIST_RESOURCES, json!({"server": "fixture"})).await);
    assert_eq!(
        listed.value,
        json!({
            "resources": [
                {"uri": "memo://text", "name": "memo", "mimeType": "text/plain"},
                {"uri": "memo://binary", "name": "binary", "mimeType": "application/octet-stream"},
            ],
        })
    );
    assert_eq!(
        text_of(&listed.content),
        "MCP server: fixture\n{\"resources\":[{\"uri\":\"memo://text\",\"name\":\"memo\",\"mimeType\":\"text/plain\"},{\"uri\":\"memo://binary\",\"name\":\"binary\",\"mimeType\":\"application/octet-stream\"}]}"
    );

    let paged = success(
        execute(
            &tools,
            LIST_RESOURCES,
            json!({"server": "fixture", "cursor": "page-2"}),
        )
        .await,
    );
    assert_eq!(
        paged.value,
        json!({"resources": [{"uri": "memo://binary", "name": "binary", "mimeType": "application/octet-stream"}]})
    );

    let templates = success(
        execute(
            &tools,
            LIST_RESOURCE_TEMPLATES,
            json!({"server": "fixture"}),
        )
        .await,
    );
    assert_eq!(
        templates.value["resourceTemplates"][0]["name"],
        json!("greeting")
    );

    let text = success(
        execute(
            &tools,
            READ_RESOURCE,
            json!({"server": "fixture", "uri": "memo://text"}),
        )
        .await,
    );
    assert_eq!(
        text_of(&text.content),
        "MCP server: fixture\n{\"contents\":[{\"uri\":\"memo://text\",\"mimeType\":\"text/plain\",\"text\":\"Read this guide.\"}]}"
    );

    let binary = success(
        execute(
            &tools,
            READ_RESOURCE,
            json!({"server": "fixture", "uri": "memo://binary"}),
        )
        .await,
    );
    assert_eq!(
        text_of(&binary.content),
        "MCP server: fixture\n{\"contents\":[{\"uri\":\"memo://binary\",\"mimeType\":\"application/octet-stream\",\"blob\":\"[binary resource: 28 base64 characters; available to programmatic callers]\"}]}"
    );
}

#[tokio::test]
async fn resources_without_the_capability_return_empty_pages() {
    let registry = Arc::new(McpRegistry::new());
    registry
        .register(config("plain", "tools-only"))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    registry
        .register_resource_tools(&mut tools)
        .expect("resource tools");

    let listed = success(execute(&tools, LIST_RESOURCES, json!({"server": "plain"})).await);
    assert_eq!(listed.value, json!({"resources": []}));
    let templates =
        success(execute(&tools, LIST_RESOURCE_TEMPLATES, json!({"server": "plain"})).await);
    assert_eq!(templates.value, json!({"resourceTemplates": []}));

    // Unsupported reads still fail: the request reaches the server and errors.
    let error = failure(
        execute(
            &tools,
            READ_RESOURCE,
            json!({"server": "plain", "uri": "memo://text"}),
        )
        .await,
    );
    assert_eq!(error.code, "MCP_REQUEST_FAILED");
    assert_eq!(
        error.message,
        "MCP resources/read failed: JSON-RPC error -32601: Method not found"
    );
}

#[tokio::test]
async fn a_missing_server_argument_fails_before_dispatch() {
    let registry = Arc::new(McpRegistry::new());
    registry
        .register(config("fixture", "full"))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    registry
        .register_resource_tools(&mut tools)
        .expect("resource tools");

    let error = failure(
        execute(
            &tools,
            READ_RESOURCE,
            json!({"server": "missing", "uri": "memo://text"}),
        )
        .await,
    );
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(
        error.message,
        "invalid arguments: server: MCP resource server \"missing\" is unavailable in this agent's scope"
    );

    // The shared pipeline rejects a missing required parameter first.
    let error = failure(execute(&tools, READ_RESOURCE, json!({"server": "fixture"})).await);
    assert_eq!(error.code, "INVALID_ARGUMENTS");
    assert!(error.message.starts_with("invalid arguments:"));
}

#[tokio::test]
async fn resource_server_prompt_section_is_sorted() {
    let registry = McpRegistry::new();
    assert_eq!(registry.resource_servers_section(), None);
    registry
        .register(config("zeta", "full"))
        .await
        .expect("register");
    registry
        .register(config("alpha", "full"))
        .await
        .expect("register");
    assert_eq!(
        registry.resource_servers_section().expect("section"),
        "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: [\"alpha\",\"zeta\"]."
    );
    assert_eq!(
        registry.resource_server_names(),
        vec!["alpha".to_owned(), "zeta".to_owned()]
    );
}

#[tokio::test]
async fn resource_tools_are_absent_with_no_servers() {
    let registry = Arc::new(McpRegistry::new());
    let mut tools = ToolRegistry::new();
    assert!(
        registry
            .register_resource_tools(&mut tools)
            .expect("no tools")
            .is_empty()
    );
    assert!(tools.names().is_empty());
}

async fn serve_http(listener: tokio::net::TcpListener) {
    while let Ok((mut socket, _)) = listener.accept().await {
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4096];
        let mut header_end = None;
        let mut content_length = 0_usize;
        while let Ok(read) = socket.read(&mut buffer).await {
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
            if header_end.is_none()
                && let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n")
            {
                let end = position + 4;
                header_end = Some(end);
                let headers = String::from_utf8_lossy(&request[..position]);
                content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
            }
            if let Some(end) = header_end
                && request.len() >= end + content_length
            {
                break;
            }
        }
        let text = String::from_utf8_lossy(&request);
        let body = text
            .split_once("\r\n\r\n")
            .map(|(_, body)| body.to_owned())
            .unwrap_or_default();
        let message: Value = serde_json::from_str(body.trim()).unwrap_or(Value::Null);
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let id = message.get("id").cloned();
        let response = match method {
            "initialize" => {
                let body = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "http-fixture", "version": "1"},
                    },
                })
                .to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: session-http\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                )
            }
            "tools/list" => {
                let body = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"tools": []},
                })
                .to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                )
            }
            _ => "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n".to_owned(),
        };
        let _ = socket.write_all(response.as_bytes()).await;
    }
}

#[tokio::test]
async fn the_streamable_http_transport_initializes_and_lists_tools() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let _server = tokio::spawn(serve_http(listener));

    let registry = McpRegistry::new();
    let server = registry
        .register(McpServerConfig::streamable_http(
            "web",
            format!("http://{address}/mcp"),
        ))
        .await
        .expect("http transport");
    assert!(server.is_connected());
    assert!(server.public_tool_names().is_empty());
    drop(server);
}

#[tokio::test]
async fn a_streamable_http_server_reconnects_after_an_initial_failure() {
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("probe");
    let address = probe.local_addr().expect("addr");
    drop(probe);
    let registry = McpRegistry::new();
    let _ = registry
        .register(
            McpServerConfig::streamable_http("web", format!("http://{address}/mcp"))
                .with_reconnect(ReconnectConfig {
                    enabled: true,
                    initial_delay_ms: 100,
                    max_delay_ms: 400,
                    max_attempts: 8,
                }),
        )
        .await;
    let server = registry.server("web").expect("contained entry");
    tokio::time::sleep(Duration::from_millis(250)).await;
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .expect("rebind");
    let _fixture = tokio::spawn(serve_http(listener));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if server.is_connected() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("server did not reconnect: {:?}", server.status());
}

#[tokio::test]
async fn on_demand_tools_load_through_the_loader() {
    let registry = McpRegistry::new();
    let server = registry
        .register(config("lazy", "full").with_tool_loading(ToolLoading::OnDemand))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    let names = registry
        .register_tools(&mut tools)
        .expect("register loader");
    let loader = public_tool_name("lazy", "load_tools");
    assert_eq!(names, vec![loader.clone()]);
    assert!(tools.get("mcp__lazy__add").is_none());
    assert!(registry.tools().is_empty());

    let catalog = server.instructions();
    assert!(catalog.contains("### On-demand tools from MCP server lazy"));
    assert!(catalog.contains("- add: Adds two numbers."));
    assert!(catalog.contains(&loader));

    let unknown = failure(execute(&tools, &loader, json!({"tools": ["missing"]})).await);
    assert!(unknown.message.contains("does not offer \"missing\""));

    let loaded = success(execute(&tools, &loader, json!({"tools": ["add"]})).await);
    assert_eq!(text_of(&loaded.content), "Loaded: mcp__lazy__add.");
    assert!(tools.get("mcp__lazy__add").is_some());
    assert!(
        tools
            .schemas_for(Some("test-agent"))
            .iter()
            .any(|tool| tool.name == "mcp__lazy__add")
    );
    assert!(
        !tools
            .schemas_for(Some("other-agent"))
            .iter()
            .any(|tool| tool.name == "mcp__lazy__add")
    );

    let add = success(execute(&tools, "mcp__lazy__add", json!({"a": 2, "b": 3})).await);
    assert_eq!(text_of(&add.content), "5");

    let again = success(execute(&tools, &loader, json!({"tools": ["add"]})).await);
    assert_eq!(text_of(&again.content), "Already loaded: mcp__lazy__add.");

    let denied = failure(
        execute_for(
            &tools,
            "mcp__lazy__add",
            json!({"a": 2, "b": 3}),
            "other-agent",
        )
        .await,
    );
    assert_eq!(denied.code, "UNKNOWN_TOOL");
    let other =
        success(execute_for(&tools, &loader, json!({"tools": ["add"]}), "other-agent").await);
    assert_eq!(text_of(&other.content), "Loaded: mcp__lazy__add.");
    assert!(
        tools
            .schemas_for(Some("other-agent"))
            .iter()
            .any(|tool| tool.name == "mcp__lazy__add")
    );
    let other_add = success(
        execute_for(
            &tools,
            "mcp__lazy__add",
            json!({"a": 4, "b": 5}),
            "other-agent",
        )
        .await,
    );
    assert_eq!(text_of(&other_add.content), "9");
}

#[tokio::test]
async fn registry_dispose_closes_every_server() {
    let (registry, _) = start(&[("one", "full"), ("two", "full")]).await;
    assert_eq!(registry.names().len(), 2);
    registry.dispose().await;
    assert!(registry.names().is_empty());
    assert!(registry.tools().is_empty());
}

#[tokio::test]
async fn registered_tools_have_an_explicit_dispose_path() {
    let registry = McpRegistry::new();
    registry
        .register(config("fixture", "full"))
        .await
        .expect("register");
    let mut tools = ToolRegistry::new();
    let names = registry.register_tools(&mut tools).expect("register tools");
    assert_eq!(tools.names().len(), names.len());
    unregister_tools(&mut tools, &names);
    assert!(tools.names().is_empty());
}

#[test]
fn errors_carry_oracle_codes() {
    assert_eq!(McpError::Timeout.code(), "MCP_TIMEOUT");
    assert_eq!(McpError::Closed.code(), "MCP_CONNECTION_CLOSED");
    assert_eq!(
        McpError::disconnected("srv").code(),
        "MCP_SERVER_UNAVAILABLE"
    );
}
