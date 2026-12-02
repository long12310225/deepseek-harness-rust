//! The model-facing Team tool contract and the shared task board behavior.\n//!\n//! These live in the crate because this host's antivirus quarantines freshly\n//! linked integration-test binaries; the lib test target is unaffected.

use crate::{
    DEFAULT_MAX_TASKS, TEAM_POLICY, TeamBoard, TeamTaskCreateTool, TeamTaskGetTool,
    TeamTaskListTool, TeamTaskUpdateTool, register_team_tools, team_policy_text,
};
use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{LoopConfig, LoopDependencies};
use dsh_session::{SessionHeader, SessionStore};
use dsh_subagent::{ProviderProfile, SubagentManager};
use dsh_tools::{Tool, ToolContext, ToolPipeline, ToolRegistry};
use dsh_types::SessionId;
use serde_json::{Value, json};
use std::sync::Arc;

fn manager() -> Arc<SubagentManager> {
    let adapter = Arc::new(dsh_llm_replay::ReplayAdapter::new(
        "replay",
        Vec::<dsh_llm::StreamChunk>::new(),
    ));
    let deps = LoopDependencies::new(
        adapter,
        Arc::new(ToolRegistry::new()),
        Arc::new(ToolPipeline::default()),
    );
    let manager = SubagentManager::new(deps, LoopConfig::new("replay", "model"), 8);
    manager
        .register_provider(ProviderProfile::spawn("spawn"))
        .expect("spawn");
    manager
}

fn lead_agent() -> Agent {
    Agent::new(
        AgentId::new("lead"),
        SessionStore::new(SessionHeader::new(SessionId::new("lead-session"), 1)),
    )
}

struct Fixture {
    board: Arc<TeamBoard>,
    manager: Arc<SubagentManager>,
    lead: Agent,
}

fn fixture() -> Fixture {
    let lead = lead_agent();
    let board = Arc::new(TeamBoard::new("lead", DEFAULT_MAX_TASKS));
    board.attach_session(lead.session.clone());
    board.set_enabled(true).expect("enable");
    let manager = manager();
    manager.attach_agent(&lead.id.to_string(), lead.session.clone());
    Fixture {
        board,
        manager,
        lead,
    }
}

fn context(lead: &Agent) -> ToolContext {
    let mut context = ToolContext::new("call-1", std::env::temp_dir());
    context.agent_id = Some(lead.id.to_string());
    context.session = Some(lead.session.clone());
    context
}

fn rendered(output: &dsh_tools::ToolOutput) -> String {
    output
        .content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect()
}

const TASK_ONE: &str = concat!(
    "{\"id\":\"task-1\",\"revision\":1,\"subject\":\"Port fs tools\",\"description\":\"Do it\",",
    "\"status\":\"pending\",\"blockedBy\":[],\"writeScopes\":[],\"ready\":true,",
    "\"writeScopeWarnings\":[]}"
);

#[tokio::test]
async fn create_and_get_render_the_declared_task_record() {
    let Fixture {
        board,
        manager,
        lead,
    } = fixture();
    let create = TeamTaskCreateTool::new(board.clone(), manager.clone());
    assert_eq!(
        create.description(),
        "Create one unowned pending task on the shared Team task board."
    );
    assert_eq!(create.name(), "team_task_create");
    let output = create
        .execute(
            &json!({"subject": "Port fs tools", "description": "Do it"}),
            &context(&lead),
        )
        .await
        .expect("create");
    assert_eq!(rendered(&output), TASK_ONE);
    assert_eq!(
        output.value,
        serde_json::from_str::<Value>(TASK_ONE).expect("json")
    );

    let get = TeamTaskGetTool::new(board.clone(), manager.clone());
    assert_eq!(
        get.description(),
        "Read the complete latest value of one shared task before changing or executing it."
    );
    let output = get
        .execute(&json!({"task_id": "task-1"}), &context(&lead))
        .await
        .expect("get");
    assert_eq!(rendered(&output), TASK_ONE);

    let missing = get
        .execute(&json!({"task_id": "task-9"}), &context(&lead))
        .await
        .expect_err("missing");
    assert_eq!(missing.code, "TEAM_TASK_NOT_FOUND");
    assert_eq!(missing.message, "team task \"task-9\" not found");

    // The committed board is durable on the Lead Session.
    assert!(
        lead.session
            .snapshot()
            .events
            .iter()
            .any(|event| event.event_type == "team/task")
    );
}

#[tokio::test]
async fn claims_and_completion_render_the_owner_name() {
    let Fixture {
        board,
        manager,
        lead,
    } = fixture();
    let create = TeamTaskCreateTool::new(board.clone(), manager.clone());
    create
        .execute(
            &json!({"subject": "work", "description": "details"}),
            &context(&lead),
        )
        .await
        .expect("create");
    let update = TeamTaskUpdateTool::new(board.clone(), manager.clone());
    assert_eq!(
        update.description(),
        "Compare-and-set a shared task action using the latest revision from team_task_get or team_task_list."
    );
    let claimed = update
        .execute(
            &json!({"task_id": "task-1", "expected_revision": 1, "action": "claim"}),
            &context(&lead),
        )
        .await
        .expect("claim");
    assert_eq!(
        rendered(&claimed),
        concat!(
            "{\"id\":\"task-1\",\"revision\":2,\"subject\":\"work\",\"description\":\"details\",",
            "\"status\":\"in_progress\",\"blockedBy\":[],\"writeScopes\":[],\"ready\":false,",
            "\"writeScopeWarnings\":[],\"owner\":\"lead\"}"
        )
    );

    let stale = update
        .execute(
            &json!({"task_id": "task-1", "expected_revision": 1, "action": "complete"}),
            &context(&lead),
        )
        .await
        .expect_err("stale");
    assert_eq!(stale.code, "TEAM_TASK_STALE_REVISION");
    assert_eq!(
        stale.message,
        "stale team task \"task-1\" revision 1; current revision is 2"
    );

    let completed = update
        .execute(
            &json!({"task_id": "task-1", "expected_revision": 2, "action": "complete"}),
            &context(&lead),
        )
        .await
        .expect("complete");
    assert_eq!(completed.value["status"], "completed");
}

#[tokio::test]
async fn list_filters_paginates_and_validates() {
    let Fixture {
        board,
        manager,
        lead,
    } = fixture();
    let create = TeamTaskCreateTool::new(board.clone(), manager.clone());
    for index in 0..3 {
        create
            .execute(
                &json!({"subject": format!("task {index}"), "description": "d"}),
                &context(&lead),
            )
            .await
            .expect("create");
    }
    let list = TeamTaskListTool::new(board.clone(), manager.clone());
    assert_eq!(
        list.description(),
        "List shared tasks, including readiness, owner, revision, blockers, and write-scope warnings."
    );
    let all = list
        .execute(&json!({}), &context(&lead))
        .await
        .expect("list");
    assert_eq!(all.value["tasks"].as_array().expect("tasks").len(), 3);
    assert!(all.value.get("nextCursor").is_none());

    let page = list
        .execute(&json!({"limit": 2}), &context(&lead))
        .await
        .expect("page");
    assert_eq!(page.value["tasks"].as_array().expect("tasks").len(), 2);
    assert_eq!(page.value["nextCursor"], 2);

    let ready = list
        .execute(&json!({"ready": true}), &context(&lead))
        .await
        .expect("ready");
    assert_eq!(ready.value["tasks"].as_array().expect("tasks").len(), 3);

    let invalid_limit = list
        .execute(&json!({"limit": 0}), &context(&lead))
        .await
        .expect_err("limit");
    assert_eq!(invalid_limit.code, "INVALID_ARGS");
    assert_eq!(
        invalid_limit.message,
        "invalid arguments: limit must be an integer from 1 through 100"
    );

    let combined = list
        .execute(&json!({"owner": "lead", "unowned": true}), &context(&lead))
        .await
        .expect_err("combined");
    assert_eq!(
        combined.message,
        "invalid arguments: owner and unowned filters cannot be combined"
    );
}

#[tokio::test]
async fn disabled_boards_and_missing_agents_fail_closed() {
    let lead = lead_agent();
    let board = Arc::new(TeamBoard::new("lead", DEFAULT_MAX_TASKS));
    board.attach_session(lead.session.clone());
    let manager = manager();
    manager.attach_agent(&lead.id.to_string(), lead.session.clone());
    let create = TeamTaskCreateTool::new(board, manager.clone());
    let disabled = create
        .execute(
            &json!({"subject": "s", "description": "d"}),
            &context(&lead),
        )
        .await
        .expect_err("disabled");
    assert_eq!(disabled.code, "TEAM_DISABLED");
    assert_eq!(
        disabled.message,
        "enable Agent Teams for this Session before using the task board"
    );

    let no_agent = create
        .execute(
            &json!({"subject": "s", "description": "d"}),
            &ToolContext::new("call-2", std::env::temp_dir()),
        )
        .await
        .expect_err("no agent");
    assert_eq!(no_agent.code, "TOOL_CONTEXT_UNAVAILABLE");
    assert_eq!(
        no_agent.message,
        "team_task_create requires a calling Agent"
    );
}

#[tokio::test]
async fn dependencies_block_claims_and_protect_deletion() {
    let Fixture {
        board,
        manager,
        lead,
    } = fixture();
    let create = TeamTaskCreateTool::new(board.clone(), manager.clone());
    create
        .execute(
            &json!({"subject": "first", "description": "d"}),
            &context(&lead),
        )
        .await
        .expect("first");
    let second = create
        .execute(
            &json!({
                "subject": "second",
                "description": "d",
                "blocked_by": ["task-1"],
                "write_scopes": ["./crates/dsh-fs/"],
            }),
            &context(&lead),
        )
        .await
        .expect("second");
    assert_eq!(second.value["ready"], false);
    assert_eq!(second.value["writeScopes"], json!(["crates/dsh-fs"]));

    let update = TeamTaskUpdateTool::new(board.clone(), manager.clone());
    let blocked = update
        .execute(
            &json!({"task_id": "task-2", "expected_revision": 1, "action": "claim"}),
            &context(&lead),
        )
        .await
        .expect_err("blocked");
    assert_eq!(blocked.code, "TEAM_TASK_BLOCKED");
    assert_eq!(
        blocked.message,
        "team task \"task-2\" has unfinished dependencies; complete them before claiming"
    );

    let dependents = update
        .execute(
            &json!({"task_id": "task-1", "expected_revision": 1, "action": "delete"}),
            &context(&lead),
        )
        .await
        .expect_err("dependents");
    assert_eq!(dependents.code, "TEAM_TASK_HAS_DEPENDENTS");
    assert_eq!(
        dependents.message,
        "team task \"task-1\" still blocks \"task-2\""
    );

    let invalid_scope = create
        .execute(
            &json!({"subject": "bad", "description": "d", "write_scopes": ["../up"]}),
            &context(&lead),
        )
        .await
        .expect_err("scope");
    assert_eq!(invalid_scope.code, "TEAM_INVALID_WRITE_SCOPE");
    assert_eq!(
        invalid_scope.message,
        "invalid workspace-relative write scope \"../up\""
    );
}

#[tokio::test]
async fn unreachable_owners_and_lead_only_reassign_are_rejected() {
    let Fixture {
        board,
        manager,
        lead,
    } = fixture();
    let create = TeamTaskCreateTool::new(board.clone(), manager.clone());
    create
        .execute(
            &json!({"subject": "work", "description": "d"}),
            &context(&lead),
        )
        .await
        .expect("create");
    let update = TeamTaskUpdateTool::new(board.clone(), manager.clone());

    let unknown_owner = update
        .execute(
            &json!({
                "task_id": "task-1",
                "expected_revision": 1,
                "action": "reassign",
                "owner": "agent-9/agent-9",
            }),
            &context(&lead),
        )
        .await
        .expect_err("unknown owner");
    assert_eq!(unknown_owner.code, "AGENT_NAME_NOT_FOUND");

    // A non-owner, non-Lead caller cannot mutate the task.
    let stranger = Agent::new(
        AgentId::new("stranger"),
        SessionStore::new(SessionHeader::new(SessionId::new("stranger-session"), 1)),
    );
    manager.attach_agent(&stranger.id.to_string(), stranger.session.clone());
    let mut stranger_context = ToolContext::new("call-9", std::env::temp_dir());
    stranger_context.agent_id = Some(stranger.id.to_string());
    stranger_context.session = Some(stranger.session.clone());
    // The stranger is not part of the Lead's tree, so even resolving itself fails.
    let unauthorized = update
        .execute(
            &json!({"task_id": "task-1", "expected_revision": 1, "action": "complete"}),
            &stranger_context,
        )
        .await
        .expect_err("unauthorized caller");
    assert!(matches!(
        unauthorized.code.as_str(),
        "UNAUTHORIZED" | "TEAM_TASK_UNAUTHORIZED"
    ));
}

#[test]
fn policy_text_and_tool_registration_are_pinned() {
    let expected = [
        "Agent Teams is available in this session.",
        "The Team Lead and all teammates share the same working directory and filesystem. Edits are immediately visible to every member. Split write work into disjoint scopes, record expected write scopes on shared tasks, and use task dependencies when work must be ordered. Write-scope overlap is advisory, not a lock.",
        "Use the names returned by subagent, subagent_fork, or list_agents as owner when assigning or filtering shared tasks. The root can reassign tasks to itself or any continuable descendant; other agents claim ready tasks themselves. Shared-task workflow is list, get, claim with the current revision, perform the work, then complete. Task readiness never starts an owner. The root agent must wait for required teammates before giving the final answer.",
        "Task changes do not end wait_agent calls, add inbox messages, or start idle agents. Use send_message when another agent needs to act on a task.",
    ]
    .join("\n\n");
    assert_eq!(TEAM_POLICY, expected);
    assert_eq!(team_policy_text(true), expected);
    assert_eq!(team_policy_text(false), "");
    assert_eq!(TEAM_POLICY, expected);

    let manager = manager();
    let board = Arc::new(TeamBoard::new("lead", DEFAULT_MAX_TASKS));
    let mut registry = ToolRegistry::new();
    register_team_tools(&mut registry, board, manager.clone()).expect("register");
    assert_eq!(
        registry.names(),
        vec![
            "team_task_create",
            "team_task_get",
            "team_task_list",
            "team_task_update"
        ]
    );
    let duplicate = registry.register(Arc::new(TeamTaskGetTool::new(
        Arc::new(TeamBoard::new("lead", DEFAULT_MAX_TASKS)),
        manager,
    )));
    assert!(duplicate.is_err());
}
