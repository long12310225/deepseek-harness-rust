//! W4.6 behavioral tests: child execution, naming, messaging, waiting,
//! cancellation, cleanup, seeded forks, and lifecycle edges.

use dsh_agent::{Agent, AgentId};
use dsh_agent_loop::{LoopConfig, LoopDependencies};
use dsh_llm::{LlmAdapter, StreamChunk};
use dsh_llm_replay::ReplayAdapter;
use dsh_session::{SessionEvent, SessionHeader, SessionStore};
use dsh_subagent::{
    ActivationSpec, ChildActivity, Delivery, InterruptAuthority, ProviderProfile, StopReason,
    SubagentErrorCode, SubagentLifecycle, SubagentManager, WaitOutcome,
};
use dsh_tools::{ToolPipeline, ToolRegistry};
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

fn manager_with(adapter: Arc<dyn LlmAdapter>) -> Arc<SubagentManager> {
    let deps = LoopDependencies::new(
        adapter,
        Arc::new(ToolRegistry::new()),
        Arc::new(ToolPipeline::default()),
    );
    let mut config = LoopConfig::new("replay", "model");
    config.working_dir = std::env::temp_dir();
    let manager = SubagentManager::new(deps, config, 8);
    manager
        .register_provider(ProviderProfile::spawn("spawn"))
        .expect("spawn provider");
    manager
        .register_provider(ProviderProfile::fork("fork"))
        .expect("fork provider");
    manager
}

fn spawn_spec(
    parent: &Agent,
    provider: &str,
    label: &str,
    name: Option<&str>,
    prompt: &str,
) -> ActivationSpec {
    ActivationSpec {
        provider: provider.to_owned(),
        parent_id: parent.id.to_string(),
        parent_session: parent.session.clone(),
        label: label.to_owned(),
        name: name.map(str::to_owned),
        prompt: vec![json!({"type": "text", "text": prompt})],
        max_depth: Some(1),
        cwd: None,
        signal: CancellationToken::new(),
        delivery: Delivery::Parent,
    }
}

fn last_user_message(events: &[SessionEvent]) -> Option<SessionEvent> {
    events
        .iter()
        .rev()
        .find(|event| event.event_type == "user/message")
        .cloned()
}

#[tokio::test]
async fn spawn_links_parent_and_child_and_notifies_settlement() {
    let manager = manager_with(Arc::new(ReplayAdapter::new(
        "replay",
        text_script("child answer"),
    )));
    let parent = agent("lead");
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    let receipt = manager
        .start_activation(spawn_spec(
            &parent,
            "spawn",
            "workflow child",
            None,
            "Reply OK",
        ))
        .await
        .expect("activation");
    assert_eq!(receipt.name, "agent-1");
    assert!(!receipt.message_id.is_empty());

    // The parent is notified without polling for child status.
    let outcome = manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_secs(5),
            &CancellationToken::new(),
            "call-1",
        )
        .await
        .expect("wait");
    assert_eq!(outcome, WaitOutcome::Input);
    manager
        .wait_for_subtree_settlement(&parent.id.to_string(), &CancellationToken::new())
        .await
        .expect("subtree idle");
    assert!(!manager.subtree_running(&parent.id.to_string()));

    let child = manager
        .child_session(&receipt.child_id)
        .expect("resident child");
    let artifact = child.snapshot();
    assert_eq!(
        artifact
            .header
            .parent_session
            .as_ref()
            .map(|id| id.as_str()),
        Some(parent.session.header().id.as_str())
    );
    assert!(!artifact.header.is_seeded);
    assert_eq!(artifact.header.seed_length, None);
    assert_eq!(artifact.header.origin.as_deref(), Some("subagent"));
    assert_eq!(artifact.header.delegation_depth, 1);
    assert_eq!(artifact.events[0].event_type, "subagent/descriptor");
    assert_eq!(
        artifact.events[0].data,
        json!({"version": 3, "mode": "continuable", "provider": "spawn", "label": "workflow child"})
    );
    let first_input = artifact
        .events
        .iter()
        .find(|event| event.event_type == "user/message")
        .expect("initial task");
    assert_eq!(
        first_input.data["content"][0]["text"],
        "Agent lead sent a message: "
    );
    assert_eq!(first_input.data["content"][1]["text"], "Reply OK");
    assert!(
        first_input.data["content"][2]["text"]
            .as_str()
            .expect("guidance")
            .starts_with("Your final answer is delivered automatically")
    );
    assert_eq!(first_input.data["source"]["kind"], "agent-message");
    assert_eq!(
        first_input.data["source"]["senderSessionId"],
        parent.id.to_string()
    );
    let assistant = artifact
        .events
        .iter()
        .find(|event| event.event_type == "assistant/message")
        .expect("assistant");
    assert_eq!(
        assistant.data["message"]["content"][0]["text"],
        "child answer"
    );

    // The parent catalog records the linkage and reserved name.
    let catalog: Vec<Value> = parent
        .session
        .snapshot()
        .events
        .iter()
        .filter(|event| event.event_type == "subagent/catalog")
        .map(|event| event.data.clone())
        .collect();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0]["version"], 3);
    assert_eq!(catalog[0]["childId"], receipt.child_id);
    assert_eq!(catalog[0]["mode"], "continuable");
    assert_eq!(catalog[0]["name"], "agent-1");
    assert_eq!(catalog[0]["label"], "workflow child");

    // The settlement notice is the runtime's account, not the child's message.
    let notice = last_user_message(&parent.session.snapshot().events).expect("settlement notice");
    assert_eq!(notice.data["source"]["kind"], "subagent-settled");
    assert_eq!(notice.data["source"]["form"], "notice");
    assert_eq!(notice.data["source"]["stopReason"], "completed");
    assert_eq!(notice.data["source"]["senderSessionId"], receipt.child_id);
    assert_eq!(
        notice.data["content"][0]["text"],
        "Background subagent agent-1 finished and will do no further work unless you send it more."
    );
    assert_eq!(notice.data["content"][1]["text"], "Its closing message:");
    assert_eq!(notice.data["content"][2]["text"], "child answer");

    manager.drain().await;
}

#[tokio::test]
async fn fork_children_are_seeded_with_completed_turns() {
    let parent_adapter = Arc::new(ReplayAdapter::new("replay", text_script("parent answer")));
    let parent_deps = LoopDependencies::new(
        parent_adapter,
        Arc::new(ToolRegistry::new()),
        Arc::new(ToolPipeline::default()),
    );
    let mut parent = agent("lead");
    parent_deps
        .run_turn(
            &mut parent,
            LoopConfig::new("replay", "model"),
            vec![json!({"type": "text", "text": "remember MARMALADE"})],
            json!({"kind": "user"}),
            CancellationToken::new(),
        )
        .await
        .expect("parent turn");
    let parent_event_count = parent.session.snapshot().events.len() as u64;

    let manager = manager_with(Arc::new(ReplayAdapter::new("replay", text_script("ok"))));
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    let receipt = manager
        .start_activation(spawn_spec(
            &parent,
            "fork",
            "follow-up",
            None,
            "What is the codeword?",
        ))
        .await
        .expect("fork activation");
    let child = manager.child_session(&receipt.child_id).expect("child");
    let artifact = child.snapshot();
    assert!(artifact.header.is_seeded);
    assert_eq!(artifact.header.seed_length, Some(parent_event_count));
    assert_eq!(
        artifact.events[parent_event_count as usize].event_type,
        "session/end-seed"
    );
    assert_eq!(
        artifact.events[parent_event_count as usize].data,
        json!({"inherited": true})
    );
    let descriptor = &artifact.events[parent_event_count as usize + 1];
    assert_eq!(descriptor.event_type, "subagent/descriptor");
    assert_eq!(descriptor.data["provider"], "fork");
    // The inherited prefix is part of the child's own model history.
    let derived = child.derive_messages();
    assert_eq!(derived.len(), 2);
    assert_eq!(derived[0].content()[0]["text"], "remember MARMALADE");
    manager.drain().await;
}

#[tokio::test]
async fn names_default_sequence_and_paths() {
    let manager = manager_with(Arc::new(ReplayAdapter::new("replay", text_script("ok"))));
    let parent = agent("lead");
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    let first = manager
        .start_activation(spawn_spec(&parent, "spawn", "first", None, "one"))
        .await
        .expect("first");
    let second = manager
        .start_activation(spawn_spec(
            &parent,
            "spawn",
            "second",
            Some("reviewer"),
            "two",
        ))
        .await
        .expect("second");
    assert_eq!(first.name, "agent-1");
    assert_eq!(second.name, "reviewer");
    assert_eq!(
        manager.child_name(&first.child_id).as_deref(),
        Some("agent-1")
    );

    // A grandchild's name is its path from the root.
    let child = manager.child_session(&first.child_id).expect("child");
    let child_agent = Agent::new(AgentId::new(first.child_id.clone()), child);
    manager.attach_agent(&child_agent.id.to_string(), child_agent.session.clone());
    let mut spec = spawn_spec(&child_agent, "spawn", "nested leaf", None, "three");
    spec.max_depth = Some(2);
    let grandchild = manager.start_activation(spec).await.expect("grandchild");
    assert_eq!(grandchild.name, "agent-1/agent-1");
    let names = manager.names_of(&grandchild.child_id).expect("names");
    assert_eq!(names.self_name, "agent-1/agent-1");
    assert_eq!(names.parent.as_deref(), Some("agent-1"));
    assert_eq!(
        manager
            .names_of(&parent.id.to_string())
            .expect("root names"),
        dsh_subagent::MemberNames {
            self_name: "lead".to_owned(),
            parent: None,
        }
    );

    // A sibling duplicate is rejected with the oracle text.
    let duplicate = manager
        .start_activation(spawn_spec(
            &parent,
            "spawn",
            "dup",
            Some("reviewer"),
            "four",
        ))
        .await
        .expect_err("duplicate name");
    assert_eq!(duplicate.code, SubagentErrorCode::DuplicateAgentName);
    assert_eq!(
        duplicate.message,
        "agent name \"reviewer\" is already used by another subagent you created; choose another name"
    );
    let invalid = manager
        .start_activation(spawn_spec(
            &parent,
            "spawn",
            "invalid",
            Some("Lead"),
            "five",
        ))
        .await
        .expect_err("invalid name");
    assert_eq!(invalid.code, SubagentErrorCode::InvalidAgentName);
    assert_eq!(
        invalid.message,
        "agent name \"Lead\" is invalid; use 1-32 lower-case letters, digits, or hyphens starting with a letter, other than \"lead\""
    );
    manager.drain().await;
}

#[tokio::test]
async fn send_message_reaches_children_and_rejects_self() {
    let manager = manager_with(Arc::new(ReplayAdapter::new("replay", text_script("ok"))));
    let parent = agent("lead");
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    let receipt = manager
        .start_activation(spawn_spec(
            &parent,
            "spawn",
            "worker",
            Some("agent-1"),
            "first task",
        ))
        .await
        .expect("activation");
    manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_secs(5),
            &CancellationToken::new(),
            "call-1",
        )
        .await
        .expect("settles");
    let message_id = manager
        .send_message(
            &parent.id.to_string(),
            &receipt.child_id,
            vec![json!({"type": "text", "text": "do more"})],
        )
        .await
        .expect("delivered");
    assert!(!message_id.is_empty());

    let child = manager.child_session(&receipt.child_id).expect("child");
    let mut follow_up = None;
    for _ in 0..200 {
        follow_up = child
            .snapshot()
            .events
            .into_iter()
            .filter(|event| event.event_type == "user/message")
            .find(|event| {
                event.data["content"][1]["text"]
                    .as_str()
                    .is_some_and(|text| text == "do more")
            });
        if follow_up.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let follow_up = follow_up.expect("follow-up message");
    assert_eq!(
        follow_up.data["content"][0]["text"],
        "Agent lead sent a message: "
    );
    assert_eq!(follow_up.data["content"][1]["text"], "do more");
    assert_eq!(follow_up.data["source"]["kind"], "agent-message");
    assert_eq!(follow_up.data["source"]["form"], "relay");
    assert_eq!(
        follow_up.data["source"]["senderSessionId"],
        parent.id.to_string()
    );

    // A caller addressing itself is refused.
    let self_target = manager
        .send_message(
            &parent.id.to_string(),
            &parent.id.to_string(),
            vec![json!({"type": "text", "text": "self"})],
        )
        .await
        .expect_err("self send");
    assert_eq!(self_target.code, SubagentErrorCode::Unauthorized);
    assert_eq!(
        self_target.message,
        "send_message requires another agent in the subagent tree"
    );

    // An unknown slash path is not a Session id.
    let unknown = manager
        .resolve_name(
            &parent.id.to_string(),
            "agent-9/agent-9",
            &CancellationToken::new(),
        )
        .await
        .expect_err("unknown path");
    assert_eq!(unknown.code, SubagentErrorCode::AgentNameNotFound);
    assert_eq!(
        unknown.message,
        "agent name \"agent-9/agent-9\" was not found in this subagent tree; use list_agents to see the names"
    );

    // A resolvable name reaches the child, and an unowned target is refused.
    assert_eq!(
        manager
            .resolve_name(&parent.id.to_string(), "agent-1", &CancellationToken::new())
            .await
            .expect("resolves"),
        receipt.child_id
    );
    let stranger = manager
        .send_message(
            &parent.id.to_string(),
            "not-a-child",
            vec![json!({"type": "text", "text": "hello"})],
        )
        .await
        .expect_err("unknown target");
    assert_eq!(stranger.code, SubagentErrorCode::NotResumable);
    assert_eq!(stranger.message, "subagent \"not-a-child\" is unavailable");
    manager.drain().await;
}

#[tokio::test]
async fn wait_reports_pending_input_and_times_out_without_polling() {
    let manager = manager_with(Arc::new(ReplayAdapter::new("replay", text_script("ok"))));
    let parent = agent("lead");
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    let started = std::time::Instant::now();
    let empty = manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_millis(150),
            &CancellationToken::new(),
            "call-1",
        )
        .await
        .expect("wait");
    assert_eq!(empty, WaitOutcome::TimedOut);
    assert_eq!(empty.value(), json!({"timedOut": true}));
    assert!(started.elapsed() >= Duration::from_millis(140));

    manager
        .start_activation(spawn_spec(&parent, "spawn", "worker", None, "task"))
        .await
        .expect("activation");
    let pending = manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_secs(5),
            &CancellationToken::new(),
            "call-2",
        )
        .await
        .expect("wait");
    assert_eq!(pending, WaitOutcome::Input);
    assert_eq!(pending.value(), json!({"timedOut": false}));

    // A repeated wait in the same tool call does not re-report the same input.
    let repeated = manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_millis(120),
            &CancellationToken::new(),
            "call-2",
        )
        .await
        .expect("wait");
    assert_eq!(repeated, WaitOutcome::TimedOut);

    // A new tool call observes the pending input again.
    let next_call = manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_millis(120),
            &CancellationToken::new(),
            "call-3",
        )
        .await
        .expect("wait");
    assert_eq!(next_call, WaitOutcome::Input);

    let unavailable = manager
        .wait_for_input(
            "missing-agent",
            Duration::from_millis(10),
            &CancellationToken::new(),
            "call-4",
        )
        .await
        .expect_err("unavailable");
    assert_eq!(unavailable.code, SubagentErrorCode::Unauthorized);
    assert_eq!(
        unavailable.message,
        "wait_agent requires the exact live calling agent"
    );
    manager.drain().await;
}

struct SlowAdapter {
    delay: Duration,
}

#[async_trait::async_trait]
impl LlmAdapter for SlowAdapter {
    fn provider(&self) -> &str {
        "slow"
    }

    async fn stream(
        &self,
        _options: dsh_llm::GenerateOptions,
    ) -> Result<dsh_llm::BoxStream<Result<StreamChunk, dsh_types::LlmFailure>>, dsh_types::LlmFailure>
    {
        tokio::time::sleep(self.delay).await;
        Ok(Box::pin(futures::stream::iter(
            text_script("late answer").into_iter().map(Ok),
        )))
    }
}

#[tokio::test]
async fn interrupt_stops_a_running_child_and_reports_an_aborted_stop() {
    let manager = manager_with(Arc::new(SlowAdapter {
        delay: Duration::from_millis(400),
    }));
    let parent = agent("lead");
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    let receipt = manager
        .start_activation(spawn_spec(
            &parent,
            "spawn",
            "slow worker",
            Some("agent-1"),
            "slow",
        ))
        .await
        .expect("activation");
    for _ in 0..200 {
        if manager.activity_of(&receipt.child_id) == ChildActivity::Running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        manager.activity_of(&receipt.child_id),
        ChildActivity::Running
    );
    manager
        .interrupt(
            &receipt.child_id,
            &InterruptAuthority::Ancestor {
                agent_id: parent.id.to_string(),
            },
        )
        .expect("interrupt admitted");
    manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_secs(5),
            &CancellationToken::new(),
            "call-1",
        )
        .await
        .expect("settles");
    let notice = last_user_message(&parent.session.snapshot().events).expect("notice");
    assert_eq!(
        notice.data["content"][0]["text"],
        "Background subagent agent-1 was stopped before it finished."
    );
    assert_eq!(notice.data["source"]["stopReason"], "aborted");

    // An agent outside the target's ancestry is refused.
    let stranger = agent("stranger");
    manager.attach_agent(&stranger.id.to_string(), stranger.session.clone());
    let denied = manager
        .interrupt(
            &receipt.child_id,
            &InterruptAuthority::Ancestor {
                agent_id: stranger.id.to_string(),
            },
        )
        .expect_err("not an ancestor");
    assert_eq!(denied.code, SubagentErrorCode::Unauthorized);
    assert!(denied.message.contains("is not a live descendant of agent"));
    manager.drain().await;
}

#[tokio::test]
async fn depth_caps_are_enforced_and_draining_removes_children() {
    let manager = manager_with(Arc::new(ReplayAdapter::new("replay", text_script("ok"))));
    let parent = agent("lead");
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    let receipt = manager
        .start_activation(spawn_spec(&parent, "spawn", "worker", None, "task"))
        .await
        .expect("activation");
    let child = manager.child_session(&receipt.child_id).expect("child");
    let child_agent = Agent::new(AgentId::new(receipt.child_id.clone()), child);
    manager.attach_agent(&child_agent.id.to_string(), child_agent.session.clone());
    let exceeded = manager
        .start_activation(spawn_spec(&child_agent, "spawn", "too deep", None, "task"))
        .await
        .expect_err("depth");
    assert_eq!(exceeded.code, SubagentErrorCode::DepthExceeded);
    assert_eq!(exceeded.message, "subagent depth 2 exceeds maxDepth 1");

    assert_eq!(
        manager
            .list_descendants(&parent.id.to_string())
            .expect("list")
            .len(),
        1
    );
    manager.drain().await;
    assert!(manager.child_session(&receipt.child_id).is_none());
    assert!(
        manager
            .list_descendants(&parent.id.to_string())
            .expect("list")
            .is_empty()
    );
}

#[tokio::test]
async fn lifecycle_edges_pair_start_and_end() {
    let manager = manager_with(Arc::new(ReplayAdapter::new("replay", text_script("done"))));
    let edges = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_edges = edges.clone();
    manager.set_lifecycle_sink(Arc::new(move |edge| {
        sink_edges.lock().expect("edges").push(edge);
    }));
    let parent = agent("lead");
    manager.attach_agent(&parent.id.to_string(), parent.session.clone());
    manager
        .start_activation(spawn_spec(
            &parent,
            "spawn",
            "worker",
            Some("agent-1"),
            "task",
        ))
        .await
        .expect("activation");
    let child_id = manager
        .list_descendants(&parent.id.to_string())
        .expect("list")
        .first()
        .expect("child row")
        .id
        .clone();
    manager
        .wait_for_input(
            &parent.id.to_string(),
            Duration::from_secs(5),
            &CancellationToken::new(),
            "call-1",
        )
        .await
        .expect("settles");
    let edges = edges.lock().expect("edges").clone();
    assert_eq!(edges.len(), 2);
    match (&edges[0], &edges[1]) {
        (
            SubagentLifecycle::Start {
                run_id, id, local, ..
            },
            SubagentLifecycle::End {
                run_id: end_run,
                id: end_id,
                stop_reason,
                last_assistant_message,
                ..
            },
        ) => {
            assert!(*local);
            assert_eq!(id, &child_id);
            assert_eq!(end_id, &child_id);
            assert_eq!(*stop_reason, StopReason::Completed);
            assert_eq!(
                last_assistant_message
                    .as_ref()
                    .map(|blocks| blocks[0]["text"].clone()),
                Some(json!("done"))
            );
            assert_eq!(run_id, end_run);
        }
        other => panic!("unexpected lifecycle edges: {other:?}"),
    }
    manager.drain().await;
}
