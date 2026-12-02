//! The model-facing subagent tool contract: names, descriptions, schemas,
//! rendered results, and validation diagnostics.

use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{LoopConfig, LoopDependencies};
use dsh_llm::StreamChunk;
use dsh_llm_replay::ReplayAdapter;
use dsh_session::{SessionHeader, SessionStore};
use dsh_subagent::{
    InterruptAgentTool, ListAgentsTool, ProviderProfile, SendMessageTool, SubagentManager,
    SubagentTool, WaitAgentTool, delegation_guidance_text, subagent_identity_text,
};
use dsh_tools::{Tool, ToolContext, ToolPipeline, ToolRegistry};
use dsh_types::{FinishReason, SessionId, TokenUsage};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn text_script(text: &str) -> Vec<StreamChunk> {
    vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: "text".to_owned(),
        },
        StreamChunk::TextDelta {
            index: 0,
            text: text.to_owned(),
        },
        StreamChunk::BlockEnd {
            index: 0,
            block: json!({"type": "text", "text": text}),
        },
        StreamChunk::Usage {
            usage: TokenUsage::default(),
        },
        StreamChunk::Finish {
            reason: FinishReason::Stop,
            replay_state: None,
        },
    ]
}

fn agent(id: &str) -> Agent {
    Agent::new(
        AgentId::new(id),
        SessionStore::new(SessionHeader::new(
            SessionId::new(format!("{id}-session")),
            1,
        )),
    )
}

fn manager() -> Arc<SubagentManager> {
    let deps = LoopDependencies::new(
        Arc::new(ReplayAdapter::new("replay", text_script("child answer"))),
        Arc::new(ToolRegistry::new()),
        Arc::new(ToolPipeline::default()),
    );
    let mut config = LoopConfig::new("replay", "model");
    config.working_dir = std::env::temp_dir();
    let manager = SubagentManager::new(deps, config, 8);
    manager
        .register_provider(ProviderProfile::spawn("spawn"))
        .expect("spawn");
    manager
        .register_provider(ProviderProfile::fork("fork"))
        .expect("fork");
    manager
}

fn context(parent: &Agent, call_id: &str) -> ToolContext {
    let mut context = ToolContext::new(call_id, std::env::temp_dir());
    context.agent_id = Some(parent.id.to_string());
    context.session = Some(parent.session.clone());
    context
}

fn rendered(output: &dsh_tools::ToolOutput) -> String {
    output
        .content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect()
}

const FRESH_DESCRIPTION: &str = concat!(
    "Delegate a self-contained task to a subagent (a separate agent that works in its own context) ",
    "to offload focused, independent work — research, a scoped implementation, an analysis — so it ",
    "does not consume this conversation's context. The subagent returns its result, not its ",
    "intermediate steps.",
    " This tool starts an independently managed subagent and immediately returns its name. If you ",
    "are still online when it finishes, the runtime automatically delivers its completion notice. ",
    "The notice includes the final answer unless the child sent you a message just before finishing.",
    " Use `send_message` to steer it while running or continue its conversation after it finishes."
);

const INHERITED_DESCRIPTION: &str = concat!(
    "Delegate a task to a subagent that inherits this conversation: a child agent seeded with all ",
    "completed turns so far (it does not see the current in-flight turn). Use this when the subtask ",
    "builds on this conversation's context — a follow-up analysis, a review, a continuation — ",
    "without consuming this conversation's context for the work itself. You receive its result, not ",
    "its intermediate steps.",
    " This tool starts an independently managed subagent and immediately returns its name. If you ",
    "are still online when it finishes, the runtime automatically delivers its completion notice. ",
    "The notice includes the final answer unless the child sent you a message just before finishing.",
    " Use `send_message` to steer it while running or continue its conversation after it finishes."
);

#[test]
fn delegation_tool_names_descriptions_and_schemas_match_the_oracle() {
    let manager = manager();
    let spawn = SubagentTool::new(manager.clone(), "spawn", "subagent", false, true, Some(1));
    assert_eq!(spawn.name(), "subagent");
    assert_eq!(spawn.description(), FRESH_DESCRIPTION);
    let fork = SubagentTool::new(
        manager.clone(),
        "fork",
        "subagent_fork",
        true,
        true,
        Some(1),
    );
    assert_eq!(fork.name(), "subagent_fork");
    assert_eq!(fork.description(), INHERITED_DESCRIPTION);

    assert_eq!(
        spawn.parameters(),
        json!({
            "type": "object",
            "properties": {
                "description": {
                    "type": "string",
                    "description": "A short (3-5 word) description of the delegated task, for display. Use the language of the user's current request.",
                },
                "name": {
                    "type": "string",
                    "description": "Optional short name for the subagent, unique among the subagents you create: lower-case letters, digits, and hyphens, starting with a letter, at most 32 characters; lead is reserved for the root agent. Omitted names default to agent-1, agent-2, and so on.",
                },
                "prompt": {
                    "type": "string",
                    "description": "The complete, self-contained task for the subagent. It does not share this conversation's context, so include everything it needs.",
                },
            },
            "required": ["description", "prompt"],
        })
    );
    assert_eq!(
        fork.parameters()["properties"]["prompt"]["description"],
        "The task for the subagent. It already sees this conversation's completed turns, so build on them freely and state only what is new."
    );
    assert_eq!(
        spawn.output_schema(),
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "kind": {"type": "string", "const": "activation"},
                "name": {"type": "string"},
            },
            "required": ["kind", "name"],
        })
    );
}

#[test]
fn a_one_shot_provider_gets_the_backend_sentence() {
    let manager = manager();
    let one_shot = SubagentTool::new(manager, "spawn", "subagent", false, false, Some(1));
    assert!(
        one_shot
            .description()
            .ends_with("This backend does not accept follow-up messages.")
    );
}

#[tokio::test]
async fn delegation_renders_started_subagent_and_reports_missing_context() {
    let manager = manager();
    let parent = agent("lead");
    let tool = SubagentTool::new(manager.clone(), "spawn", "subagent", false, true, Some(1));
    let output = tool
        .execute(
            &json!({"description": "do a thing", "prompt": "Reply OK"}),
            &context(&parent, "call-1"),
        )
        .await
        .expect("output");
    assert_eq!(rendered(&output), "started subagent agent-1");
    assert_eq!(
        output.value,
        json!({"kind": "activation", "name": "agent-1"})
    );
    assert_eq!(
        output.meta,
        Some(json!({"kind": "activation", "name": "agent-1"}))
    );

    let error = tool
        .execute(
            &json!({"description": "d", "prompt": "p"}),
            &ToolContext::new("call-2", std::env::temp_dir()),
        )
        .await
        .expect_err("no agent");
    assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
    assert_eq!(
        error.message,
        "subagent tool requires a calling agent (exec.agent was undefined)"
    );

    // An explicit duplicate name surfaces the oracle diagnostic.
    let duplicate = tool
        .execute(
            &json!({"description": "d", "prompt": "p", "name": "agent-1"}),
            &context(&parent, "call-3"),
        )
        .await
        .expect_err("duplicate");
    assert_eq!(duplicate.code, "DUPLICATE_AGENT_NAME");
    assert_eq!(
        duplicate.message,
        "agent name \"agent-1\" is already used by another subagent you created; choose another name"
    );
    manager.drain().await;
}

#[tokio::test]
async fn list_agents_renders_capacity_and_rows() {
    let manager = manager();
    let parent = agent("lead");
    let tool = ListAgentsTool::new(manager.clone());
    assert_eq!(
        tool.description(),
        concat!(
            "List your entire subagent tree: the root agent and all reachable continuable ",
            "descendants, including yourself. Shared capacity reports running/limit; do not spawn ",
            "more agents when capacity is limited. Rows carry names, descriptions, and status. A ",
            "descendant's name is its path from the root, such as reviewer/checker. You can message ",
            "any other agent in the subagent tree. running means it is working; inactive means no ",
            "turn is executing; it does not indicate task completion, success, or failure. corrupt, ",
            "unsupported, or unavailable means this row's own descendants could not be read; the row ",
            "itself is still a member you can message. While you remain active, you will be notified ",
            "when a direct child finishes; there is no need to keep checking its status. Use ",
            "send_message to continue the conversation."
        )
    );
    assert_eq!(
        tool.parameters(),
        json!({"type": "object", "properties": {}})
    );

    let spawn = SubagentTool::new(manager.clone(), "spawn", "subagent", false, true, Some(1));
    spawn
        .execute(
            &json!({"description": "workflow child", "prompt": "p"}),
            &context(&parent, "call-1"),
        )
        .await
        .expect("child");
    manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_secs(5),
            &CancellationToken::new(),
            "call-1",
        )
        .await
        .expect("settles");
    let output = tool
        .execute(&json!({}), &context(&parent, "call-2"))
        .await
        .expect("list");
    assert_eq!(
        rendered(&output),
        "Subagent capacity: running=0, limit=8\nlead [inactive] — root agent\nagent-1 [inactive] — workflow child"
    );
    assert_eq!(
        output.value,
        json!({
            "running": 0,
            "limit": 8,
            "agents": [
                {"name": "lead", "status": "inactive", "description": "root agent"},
                {"name": "agent-1", "status": "inactive", "description": "workflow child"},
            ],
        })
    );

    let error = tool
        .execute(
            &json!({}),
            &ToolContext::new("call-3", std::env::temp_dir()),
        )
        .await
        .expect_err("no agent");
    assert_eq!(error.code, "TOOL_CONTEXT_UNAVAILABLE");
    assert_eq!(
        error.message,
        "list_agents requires a calling agent (exec.agent was undefined)"
    );
    manager.drain().await;
}

#[tokio::test]
async fn send_message_and_interrupt_render_and_validate() {
    let manager = manager();
    let parent = agent("lead");
    let spawn = SubagentTool::new(manager.clone(), "spawn", "subagent", false, true, Some(1));
    spawn
        .execute(
            &json!({"description": "worker", "prompt": "p"}),
            &context(&parent, "call-1"),
        )
        .await
        .expect("child");
    manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_secs(5),
            &CancellationToken::new(),
            "call-1",
        )
        .await
        .expect("settles");

    let send = SendMessageTool::new(manager.clone());
    assert_eq!(
        send.description(),
        "Send a message to an agent. A working agent receives it at its next step; an idle agent \
         starts a new turn with it. Returns delivery confirmation."
    );
    let output = send
        .execute(
            &json!({"agent": "agent-1", "message": "do more"}),
            &context(&parent, "call-2"),
        )
        .await
        .expect("sent");
    assert_eq!(rendered(&output), "message delivered to agent agent-1");
    assert!(
        output.value["messageId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );

    let self_error = send
        .execute(
            &json!({"agent": "lead", "message": "self"}),
            &context(&parent, "call-3"),
        )
        .await
        .expect_err("self");
    assert_eq!(self_error.code, "UNAUTHORIZED");
    assert_eq!(
        self_error.message,
        "send_message requires another agent in the subagent tree"
    );

    let interrupt = InterruptAgentTool::new(manager.clone());
    assert!(
        interrupt
            .description()
            .starts_with("Ask a subagent to stop its current work.")
    );
    let output = interrupt
        .execute(&json!({"agent": "agent-1"}), &context(&parent, "call-4"))
        .await
        .expect("interrupt");
    assert_eq!(rendered(&output), "interrupt requested for agent agent-1");
    assert_eq!(output.value, json!({"accepted": true}));

    let error = interrupt
        .execute(
            &json!({"agent": "agent-1"}),
            &ToolContext::new("call-5", std::env::temp_dir()),
        )
        .await
        .expect_err("no agent");
    assert_eq!(
        error.message,
        "interrupt_agent requires a calling agent (exec.agent was undefined)"
    );
    manager.drain().await;
}

#[tokio::test]
async fn wait_agent_validates_timeout_and_renders_json() {
    let manager = manager();
    let parent = agent("lead");
    let wait = WaitAgentTool::new(manager.clone());
    assert_eq!(
        wait.description(),
        concat!(
            "Wait for input at your next step, including agent messages, completion notifications, ",
            "and user steering. Returns immediately if new input is pending. `timedOut: false` means ",
            "new input is pending. Pending input is delivered to the model after code execution ",
            "finishes."
        )
    );
    assert_eq!(
        wait.parameters(),
        json!({
            "type": "object",
            "properties": {
                "timeout_ms": {
                    "type": "integer",
                    "description": "Wait duration in milliseconds, from 10000 through 3600000. Defaults to 30000.",
                },
            },
        })
    );
    assert_eq!(
        wait.output_schema(),
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"timedOut": {"type": "boolean"}},
            "required": ["timedOut"],
        })
    );

    for invalid in [9_999, 3_600_001] {
        let error = wait
            .execute(&json!({"timeout_ms": invalid}), &context(&parent, "call-1"))
            .await
            .expect_err("invalid timeout");
        assert_eq!(error.code, "WAIT_INVALID_TIMEOUT");
        assert_eq!(
            error.message,
            "timeout_ms must be an integer from 10000 through 3600000"
        );
    }

    let error = wait
        .execute(
            &json!({}),
            &ToolContext::new("call-2", std::env::temp_dir()),
        )
        .await
        .expect_err("no agent");
    assert_eq!(error.code, "WAIT_UNAVAILABLE");
    assert_eq!(error.message, "wait_agent requires a calling agent");

    let spawn = SubagentTool::new(manager.clone(), "spawn", "subagent", false, true, Some(1));
    spawn
        .execute(
            &json!({"description": "worker", "prompt": "p"}),
            &context(&parent, "call-3"),
        )
        .await
        .expect("child");
    let output = wait
        .execute(&json!({"timeout_ms": 10_000}), &context(&parent, "call-4"))
        .await
        .expect("wait");
    assert_eq!(rendered(&output), "{\"timedOut\":false}");
    assert_eq!(output.value, json!({"timedOut": false}));
    manager.drain().await;
}

#[test]
fn registration_helpers_install_the_bundle_tool_set() {
    let manager = manager();
    let mut registry = ToolRegistry::new();
    dsh_subagent::register_delegation_tool(
        &mut registry,
        manager.clone(),
        &dsh_subagent::DelegationToolConfig::spawn(),
    )
    .expect("spawn tool");
    dsh_subagent::register_delegation_tool(
        &mut registry,
        manager.clone(),
        &dsh_subagent::DelegationToolConfig::fork(),
    )
    .expect("fork tool");
    dsh_subagent::register_control_tools(&mut registry, manager, true).expect("control tools");
    assert_eq!(
        registry.names(),
        vec![
            "interrupt_agent",
            "list_agents",
            "send_message",
            "subagent",
            "subagent_fork",
            "wait_agent",
        ]
    );
    let subagent = registry.get("subagent").expect("subagent");
    assert_eq!(subagent.name(), "subagent");
    assert_eq!(subagent.description(), FRESH_DESCRIPTION);
    let fork = registry.get("subagent_fork").expect("fork");
    assert_eq!(fork.description(), INHERITED_DESCRIPTION);
}

#[test]
fn guidance_and_identity_text_are_exact() {
    assert_eq!(
        delegation_guidance_text(&["subagent", "subagent_fork"], 8),
        concat!(
            "Start independent delegations with `subagent` or `subagent_fork` together in one ",
            "assistant message and continue useful work while they run. The concurrency limit of ",
            "all the subagents is 8. When only waiting for their results remains, end your turn ",
            "instead of sleeping or polling; the next result starts a new turn. Collect the subagent ",
            "results required to complete the task before giving the user a final answer.\n\nBash, ",
            "formatters, code generators, and scripts can overwrite concurrent edits without ",
            "conflict detection; coordinate their changes explicitly. The agent integrating the work ",
            "must review the final diff and run relevant tests."
        )
    );
    assert_eq!(
        subagent_identity_text("lead", None, false),
        concat!(
            "You are the root agent. Your name is \"lead\".\n\n",
            "To message other agents, use send_message({ agent: \"<agent-name>\", message: \"...\" }).\n",
            "Use list_agents({}) to find your collaborator agents and their names."
        )
    );
    assert_eq!(
        subagent_identity_text("agent-1", Some("lead"), false),
        concat!(
            "You are a subagent delegated by agent \"lead\".\n",
            "Your name is \"agent-1\".\n",
            "The root agent of your collaboration tree is \"lead\".\n\n",
            "To message other agents, use send_message({ agent: \"<agent-name>\", message: \"...\" }).\n",
            "When you finish, use send_message to send a self-contained result to the agent that ",
            "delegated you. Message any agent as soon as a finding changes what it should do next; ",
            "sending a message does not end your turn.\n",
            "Use list_agents({}) to find your collaborator agents and their names."
        )
    );
    assert_eq!(
        dsh_subagent::delegation_depth_text("subagent", 1, 1),
        Some(
            concat!(
                "Delegation depth for `subagent`: current 1, maximum 1, remaining levels 0. Do not ",
                "call `subagent` at this depth; carry out the work directly."
            )
            .to_owned()
        )
    );
    assert_eq!(dsh_subagent::delegation_depth_text("subagent", 0, 1), None);
}
