//! Model-driven compaction: configuration, trigger thresholds, the pinned
//! prompt, appended events, surface replacement, and error paths.

mod support;

use dsh_compaction::config::{
    BasicCompactionConfig, CompactionPolicyConfig, ModelCompactPolicyConfig, ResolvedRetention,
    resolve_compact_spec, resolve_config, resolve_target_policy,
};
use dsh_compaction::error::CompactionErrorKind;
use dsh_compaction::summarizer::{
    CHECKPOINT_PREAMBLE, COMPACTION_INSTRUCTION, SUMMARY_CLOSE_TAG, SUMMARY_OPEN_TAG,
};
use dsh_compaction::{
    AgentOptions, BasicCompactionEngine, CompactionTrigger, ModelCapacity, config_from_json,
    is_compact_checkpoint_source, measure, surface_nodes,
};
use dsh_session::{SessionStore, SurfaceOp};
use dsh_types::LlmFailure;
use serde_json::{Value, json};
use support::{
    MODEL, PROVIDER, RecordingAdapter, append, append_user, conversation, image, offload_required,
    text_response,
};

fn config() -> BasicCompactionConfig {
    BasicCompactionConfig {
        policy: CompactionPolicyConfig {
            threshold_ratio: Some(0.5),
            headroom_tokens: Some(0),
            max_tokens: Some(8192),
            ..CompactionPolicyConfig::default()
        },
        model_policies: Vec::new(),
        auto: Some(false),
    }
}

fn capacity(context_window: u64) -> ModelCapacity {
    ModelCapacity {
        context_window,
        default_max_tokens: None,
    }
}

fn options() -> AgentOptions {
    AgentOptions {
        provider: Some(PROVIDER.to_owned()),
        model: Some(MODEL.to_owned()),
    }
}

fn event_types(store: &SessionStore) -> Vec<String> {
    store
        .artifact()
        .events
        .iter()
        .map(|event| event.event_type.clone())
        .collect()
}

fn event_of<'a>(
    store: &'a SessionStore,
    event_type: &str,
) -> Option<&'a dsh_session::SessionEvent> {
    store
        .artifact()
        .events
        .iter()
        .find(|event| event.event_type == event_type)
}

fn text_of(message: &Value) -> String {
    message
        .get("content")
        .and_then(Value::as_array)
        .map(|content| {
            content
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

fn long_text() -> String {
    "fixture ".repeat(40).trim().to_owned()
}

#[test]
fn config_defaults_match_the_oracle() {
    let resolved = resolve_config(&BasicCompactionConfig::default()).expect("defaults resolve");
    assert_eq!(resolved.threshold_ratio, 0.8);
    assert_eq!(resolved.headroom_tokens, 65_536);
    assert_eq!(resolved.retention, ResolvedRetention::Ratio(0.16));
    assert_eq!(resolved.summarization_provider, "");
    assert_eq!(resolved.summarization_model, "");
    assert_eq!(resolved.max_tokens, 65_536);
    assert_eq!(resolved.compaction_retries, 1);
    assert_eq!(resolved.max_overflow_retries, 1);
    assert!(resolved.model_policies.is_empty());
    assert!(resolved.auto);
}

#[test]
fn config_rejects_unknown_keys_and_invalid_values() {
    let error = config_from_json(&json!({"bogus": 1})).expect_err("unknown key");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig: unknown key \"bogus\""
    );

    let error = config_from_json(&json!({"retainRatio": 0.4, "retainTokens": 10}))
        .expect_err("mutually exclusive");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig: retainRatio and retainTokens are mutually exclusive"
    );

    let error = resolve_config(&BasicCompactionConfig {
        policy: CompactionPolicyConfig {
            threshold_ratio: Some(1.5),
            ..CompactionPolicyConfig::default()
        },
        ..BasicCompactionConfig::default()
    })
    .expect_err("ratio out of range");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig.thresholdRatio (1.5) must be a number in (0, 1]"
    );

    let error = resolve_config(&BasicCompactionConfig {
        policy: CompactionPolicyConfig {
            retain_ratio: Some(0.9),
            threshold_ratio: Some(0.5),
            ..CompactionPolicyConfig::default()
        },
        ..BasicCompactionConfig::default()
    })
    .expect_err("retain ratio above threshold");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig: retainRatio (0.9) must be less than the resolved thresholdRatio (0.5)"
    );

    let error = resolve_config(&BasicCompactionConfig {
        policy: CompactionPolicyConfig {
            summarization_provider: Some("p".to_owned()),
            ..CompactionPolicyConfig::default()
        },
        ..BasicCompactionConfig::default()
    })
    .expect_err("summarization pair");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig: summarizationProvider and summarizationModel must be set together \
         as an empty or non-empty pair"
    );

    let error = resolve_config(&BasicCompactionConfig {
        model_policies: vec![
            ModelCompactPolicyConfig {
                provider: "p".to_owned(),
                model: "m".to_owned(),
                policy: CompactionPolicyConfig::default(),
            },
            ModelCompactPolicyConfig {
                provider: "p".to_owned(),
                model: "m".to_owned(),
                policy: CompactionPolicyConfig::default(),
            },
        ],
        ..BasicCompactionConfig::default()
    })
    .expect_err("duplicate policy");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig: duplicate model policy for p/m"
    );
}

#[test]
fn compact_spec_scales_pressure_and_retention_per_model() {
    let resolved = resolve_config(&config()).expect("config");
    let policy = resolve_target_policy(&resolved, PROVIDER, MODEL);
    let spec = resolve_compact_spec(&policy, 1_000, 0).expect("spec");
    assert_eq!(spec.threshold_tokens, 500);
    assert_eq!(spec.retain_tokens, 160);
    assert_eq!(spec.max_tokens, 8192);

    let error = resolve_compact_spec(&policy, 0, 0).expect_err("zero window");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig: contextWindow (0) must be a positive integer"
    );

    let error = resolve_compact_spec(&policy, 100, 100).expect_err("no message budget");
    assert_eq!(
        error.to_string(),
        "compaction-basic: mock/mock-model reserves 100 completion tokens of its 100-token \
         context window, leaving no message budget; configure the adapter model's contextWindow \
         above the effective request maxTokens"
    );

    let tight = resolve_config(&BasicCompactionConfig {
        policy: CompactionPolicyConfig {
            headroom_tokens: Some(1_000),
            threshold_ratio: Some(0.5),
            max_tokens: Some(8192),
            ..CompactionPolicyConfig::default()
        },
        ..BasicCompactionConfig::default()
    })
    .expect("tight config");
    let policy = resolve_target_policy(&tight, PROVIDER, MODEL);
    let error = resolve_compact_spec(&policy, 1_000, 0).expect_err("no pressure budget");
    assert_eq!(
        error.to_string(),
        "compaction-basic: mock/mock-model reserves 0 completion tokens and 1000 headroom tokens \
         of its 1000-token context window, leaving no pressure budget; reduce the effective \
         request maxTokens or compaction headroomTokens, or configure a larger adapter model \
         contextWindow"
    );

    let retained = resolve_config(&BasicCompactionConfig {
        policy: CompactionPolicyConfig {
            threshold_ratio: Some(0.5),
            headroom_tokens: Some(0),
            retain_tokens: Some(600),
            max_tokens: Some(8192),
            ..CompactionPolicyConfig::default()
        },
        ..BasicCompactionConfig::default()
    })
    .expect("retained config");
    let policy = resolve_target_policy(&retained, PROVIDER, MODEL);
    let error = resolve_compact_spec(&policy, 1_000, 0).expect_err("retention over threshold");
    assert_eq!(
        error.to_string(),
        "BasicCompactionConfig: mock/mock-model retainTokens (600) must be less than threshold \
         tokens 500"
    );
}

#[tokio::test]
async fn does_nothing_below_threshold_and_compacts_above_it() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");

    let mut small = conversation(2, &long_text(), None);
    assert_eq!(
        engine
            .compact_if_needed(
                &mut small,
                CompactionTrigger::Pressure,
                capacity(1_000),
                &options(),
                None,
            )
            .await
            .expect("pressure"),
        None
    );
    assert!(
        !event_types(&small)
            .iter()
            .any(|kind| kind == "compaction/start")
    );
    assert!(adapter.requests().is_empty());

    let mut large = conversation(4, &long_text(), None);
    let result = engine
        .compact_if_needed(
            &mut large,
            CompactionTrigger::Pressure,
            capacity(1_000),
            &options(),
            None,
        )
        .await
        .expect("pressure")
        .expect("compaction");
    assert_eq!(result.shadowed_seqs, vec![1, 4, 8, 10, 14, 16]);
    assert_eq!(result.shadowed_range, (1, 16));
}

#[tokio::test]
async fn lands_the_framed_checkpoint_with_exact_events_and_surface_replacement() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(3, &long_text(), None);
    let nodes = surface_nodes(&store).expect("surface");
    let before = store.derive_messages();
    assert_eq!(before.len(), 6);

    let result = engine
        .compact_region(&mut store, nodes[0], nodes[3], &options(), None)
        .await
        .expect("compaction");

    // Exactly one bracket, in the contractual order.
    let types = event_types(&store);
    let start = types
        .iter()
        .position(|kind| kind == "compaction/start")
        .expect("start");
    assert_eq!(types[start + 1], "compaction/summary");
    assert_eq!(types[start + 2], "user/message");
    assert_eq!(types[start + 3], "compaction/end");
    assert_eq!(
        types
            .iter()
            .filter(|kind| *kind == "compaction/start")
            .count(),
        1
    );
    assert_eq!(
        types
            .iter()
            .filter(|kind| *kind == "compaction/end")
            .count(),
        1
    );

    let start_event = event_of(&store, "compaction/start").expect("start event");
    assert!(start_event.surface_op.is_none());
    assert_eq!(start_event.data["turn"], 4);
    let compaction_id = start_event.data["compactionId"]
        .as_str()
        .expect("compaction id")
        .to_owned();
    assert_eq!(result.compaction_id, compaction_id);

    let summary = event_of(&store, "compaction/summary").expect("summary event");
    assert!(summary.surface_op.is_none());
    assert_eq!(
        summary.data["shadowedRange"],
        json!({"start": nodes[0].get(), "end": nodes[3].get()})
    );
    assert_eq!(
        summary.data["shadowedSeqs"],
        json!([
            nodes[0].get(),
            nodes[1].get(),
            nodes[2].get(),
            nodes[3].get()
        ])
    );
    assert!(summary.data["shadowedTokenCount"].as_u64().unwrap() > 0);
    assert_eq!(
        summary.data["summary"],
        json!([{"type": "text", "text": "small checkpoint"}])
    );
    assert_eq!(
        summary.data["rawOutput"],
        json!([{"type": "text", "text": "small checkpoint"}])
    );
    assert_eq!(summary.data["llmStreamCall"], true);
    assert_eq!(summary.data["provider"], PROVIDER);
    assert_eq!(summary.data["model"], MODEL);
    assert_eq!(summary.data["maxTokens"], 8192);

    let replacement = store
        .artifact()
        .events
        .iter()
        .find(|event| {
            event.event_type == "user/message"
                && is_compact_checkpoint_source(&event.data["source"])
        })
        .expect("checkpoint");
    assert_eq!(
        replacement.surface_op,
        Some(SurfaceOp::Replace {
            start: nodes[0],
            end: nodes[3],
        })
    );
    assert_eq!(
        replacement.source_event_seqs,
        vec![
            start_event.seq.get(),
            summary.seq.get(),
            nodes[0].get(),
            nodes[1].get(),
            nodes[2].get(),
            nodes[3].get(),
        ]
    );
    assert_eq!(
        replacement.data["source"],
        json!({"kind": "compact-checkpoint", "compactionId": compaction_id})
    );

    let after = store.derive_messages();
    assert_eq!(after.len(), before.len() - 4 + 1);
    let checkpoint = serde_json::to_value(&after[0]).expect("checkpoint json");
    let checkpoint_text = text_of(&checkpoint);
    assert!(checkpoint_text.starts_with(CHECKPOINT_PREAMBLE));
    assert!(checkpoint_text.contains(SUMMARY_OPEN_TAG));
    assert!(checkpoint_text.contains("small checkpoint"));
    assert_eq!(
        after[0]
            .content()
            .last()
            .and_then(|block| block.get("text"))
            .and_then(Value::as_str),
        Some(SUMMARY_CLOSE_TAG)
    );

    // The raw log replays deterministically.
    let replay = SessionStore::from_artifact(store.into_artifact());
    assert_eq!(replay.derive_messages().len(), after.len());
}

#[tokio::test]
async fn replays_the_conversation_prefix_and_appends_the_pinned_instruction() {
    let adapter = RecordingAdapter::replying("summary");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(3, &long_text(), None);
    append(
        &mut store,
        "request/header",
        json!({
            "header": {
                "config": {"provider": PROVIDER, "model": MODEL},
                "tools": [{"name": "do_thing", "description": "d", "parameters": {"type": "object"}}],
            },
            "reason": "resume",
        }),
        None,
    );
    let nodes = surface_nodes(&store).expect("surface");
    engine
        .compact_region(&mut store, nodes[1], nodes[2], &options(), None)
        .await
        .expect("compaction");

    let requests = adapter.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.purpose.as_deref(), Some("compaction"));
    assert_eq!(
        request.session_id.as_ref().map(|id| id.as_str()),
        Some("conversation-3")
    );
    assert_eq!(request.max_tokens, Some(8192));
    assert!(request.system.is_none());
    assert_eq!(request.tools.len(), 1);
    assert_eq!(request.tools[0].name, "do_thing");

    // Durable prefix: the two selected messages, then the instruction.
    assert_eq!(request.messages.len(), 3);
    assert_eq!(request.messages[0].role(), "assistant");
    assert_eq!(request.messages[1].role(), "user");
    assert_eq!(request.messages[2].role(), "user");
    let instruction = request.messages[2]
        .content()
        .first()
        .and_then(|block| block.get("text"))
        .and_then(Value::as_str)
        .expect("instruction text");
    assert_eq!(instruction, COMPACTION_INSTRUCTION);
    assert!(instruction.contains("## Primary Request and Intent"));
    assert!(instruction.contains("Write concise English engineering prose."));
    assert!(instruction.contains("numeric values, function signatures, and syntax fragments."));
    assert!(instruction.contains("it is a PRIOR checkpoint"));
    assert!(instruction.ends_with("under the same structure."));
}

#[tokio::test]
async fn replays_the_system_head_and_latest_tools_but_never_compacts_the_head() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(3, &long_text(), Some("CONVERSATION SYSTEM"));
    append(
        &mut store,
        "request/header",
        json!({
            "header": {
                "config": {"provider": PROVIDER, "model": MODEL},
                "tools": [{"name": "do_thing", "description": "d", "parameters": {"type": "object"}}],
            },
            "reason": "resume",
        }),
        None,
    );
    let nodes = surface_nodes(&store).expect("surface");
    let prefix: Vec<Value> = store
        .derive_messages()
        .iter()
        .take(3)
        .map(|message| serde_json::to_value(message).expect("json"))
        .collect();

    engine
        .compact_region(&mut store, nodes[1], nodes[2], &options(), None)
        .await
        .expect("compaction");

    let request = &adapter.requests()[0];
    assert_eq!(request.messages.len(), 4);
    let request_prefix: Vec<Value> = request.messages[..3]
        .iter()
        .map(|message| {
            let content: Vec<Value> = message.content().to_vec();
            json!({
                "role": message.role(),
                "content": content,
            })
        })
        .collect();
    assert_eq!(request_prefix[0]["role"], "system");
    assert_eq!(
        request_prefix[0]["content"][0]["text"],
        prefix[0]["content"][0]["text"]
    );
    assert_eq!(request_prefix[1]["role"], "user");
    assert_eq!(request_prefix[2]["role"], "assistant");
    assert_eq!(
        store
            .artifact()
            .events
            .iter()
            .filter(|event| event.event_type == "system/message")
            .count(),
        1
    );
    // The protected head is never shadowed.
    assert!(
        store
            .derive_messages()
            .first()
            .is_some_and(|message| format!("{message:?}").contains("CONVERSATION SYSTEM"))
    );
}

#[tokio::test]
async fn rejects_the_protected_system_head_and_unbalanced_edges() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(3, &long_text(), Some("PROTECTED SYSTEM"));
    let nodes = surface_nodes(&store).expect("surface");
    let before = event_types(&store);
    let error = engine
        .compact_region(&mut store, nodes[0], nodes[3], &options(), None)
        .await
        .expect_err("protected head");
    assert_eq!(
        error.to_string(),
        "compactRegion: the selected range includes the protected initial system message"
    );
    assert_eq!(event_types(&store), before);
    assert!(adapter.requests().is_empty());

    let mut tools = SessionStore::new(support::header("tool-conversation"));
    append(&mut tools, "turn/start", json!({"turn": 1}), None);
    append_user(
        &mut tools,
        "user-1",
        vec![json!({"type": "text", "text": "request"})],
    );
    append(
        &mut tools,
        "assistant/message",
        json!({
            "stream": [], "turn": 1, "step": 1,
            "message": {
                "role": "assistant", "id": "assistant-1",
                "content": [
                    {"type": "text", "text": "calling"},
                    {"type": "tool-call", "id": "call-1", "name": "read", "arguments": "{}"},
                ],
                "source": {"kind": "model", "provider": PROVIDER, "model": MODEL},
            },
        }),
        Some(SurfaceOp::Append),
    );
    append(
        &mut tools,
        "tool/result",
        json!({
            "turn": 1, "step": 1,
            "message": {
                "role": "tool", "id": "result-1", "toolCallId": "call-1",
                "content": [{"type": "text", "text": "result"}],
                "source": {"kind": "tool", "callId": "call-1"},
            },
        }),
        Some(SurfaceOp::Append),
    );
    append(&mut tools, "step/end", json!({"turn": 1, "step": 1}), None);
    append(
        &mut tools,
        "turn/end",
        json!({"turn": 1, "reason": {"kind": "completed"}}),
        None,
    );
    append(&mut tools, "turn/start", json!({"turn": 2}), None);
    let nodes = surface_nodes(&tools).expect("surface");
    // The assistant's tool-call node and its result pair: ending inside the unit
    // is rejected, and starting between the call and its result is rejected.
    let error = engine
        .compact_region(&mut tools, nodes[1], nodes[1], &options(), None)
        .await
        .expect_err("end inside the tool unit");
    assert!(error.to_string().contains("not a balanced boundary"));
}

#[tokio::test]
async fn requires_an_open_turn_and_an_idle_compaction_bracket() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");

    let mut closed = conversation(1, &long_text(), None);
    append(
        &mut closed,
        "turn/end",
        json!({"turn": 2, "reason": {"kind": "completed"}}),
        None,
    );
    let nodes = surface_nodes(&closed).expect("surface");
    let error = engine
        .compact_region(&mut closed, nodes[0], nodes[1], &options(), None)
        .await
        .expect_err("no open turn");
    assert_eq!(
        error.to_string(),
        "compactRegion: no open turn — automatic compaction events must be enclosed in a turn"
    );

    let mut locked = conversation(1, &long_text(), None);
    append(
        &mut locked,
        "compaction/start",
        json!({"compactionId": "locked", "turn": 2}),
        None,
    );
    let nodes = surface_nodes(&locked).expect("surface");
    let error = engine
        .compact_region(&mut locked, nodes[0], nodes[1], &options(), None)
        .await
        .expect_err("locked");
    assert_eq!(error.kind(), CompactionErrorKind::Busy);
    assert_eq!(
        error.to_string(),
        "compaction: compaction already in progress; the session compaction lock is already active"
    );
}

#[tokio::test]
async fn records_a_summarizer_failure_and_leaves_the_surface_unchanged() {
    let adapter = RecordingAdapter::new(
        PROVIDER,
        vec![Err(LlmFailure {
            message: "provider outage".to_owned(),
            code: "SERVER".to_owned(),
            status: Some(503),
            provider_retry_after_ms: None,
            request_id: None,
            offload_images: None,
        })],
    );
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(2, &long_text(), None);
    let nodes = surface_nodes(&store).expect("surface");
    let before = store.derive_messages();

    let error = engine
        .compact_region(&mut store, nodes[0], nodes[2], &options(), None)
        .await
        .expect_err("summarizer failure");
    assert_eq!(error.kind(), CompactionErrorKind::Llm);
    assert_eq!(error.code(), "SERVER");
    assert_eq!(store.derive_messages(), before);
    let end = store
        .artifact()
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "compaction/end")
        .expect("end event");
    assert_eq!(end.data["error"], "provider outage");
    assert!(
        !event_types(&store)
            .iter()
            .any(|kind| kind == "compaction/summary")
    );
}

#[tokio::test]
async fn rejects_a_non_shrinking_summary() {
    let huge = "verbose ".repeat(4_000);
    let adapter = RecordingAdapter::replying(&huge);
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(2, &long_text(), None);
    let nodes = surface_nodes(&store).expect("surface");

    let error = engine
        .compact_region(&mut store, nodes[0], nodes[2], &options(), None)
        .await
        .expect_err("non-shrinking summary");
    assert_eq!(error.kind(), CompactionErrorKind::Summary);
    assert!(
        error
            .to_string()
            .starts_with("summary is not smaller than the shadowed content ("),
        "unexpected error: {error}"
    );
    assert!(
        !event_types(&store)
            .iter()
            .any(|kind| kind == "compaction/summary")
    );
}

#[tokio::test]
async fn context_overflow_forces_a_balanced_reduction_below_threshold() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let mut forced = config();
    forced.policy.threshold_ratio = Some(1.0);
    let engine = BasicCompactionEngine::new(&adapter, &forced).expect("engine");
    let mut store = conversation(4, &long_text(), None);
    let total = measure(&store, None).expect("measure").total_tokens;
    // Capacity is far above current pressure: only the overflow trigger forces work.
    let result = engine
        .compact_if_needed(
            &mut store,
            CompactionTrigger::ContextOverflow,
            capacity(1_000_000),
            &options(),
            None,
        )
        .await
        .expect("overflow")
        .expect("compaction");
    assert_eq!(result.shadowed_range.0, 1);
    assert_eq!(result.shadowed_seqs.len(), 7);
    assert!(total < 1_000_000);
}

#[tokio::test]
async fn manual_compaction_lands_a_standalone_bracket_with_its_command_id() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(2, &long_text(), None);
    // Close the open turn: a manual compaction is a standalone transaction.
    append(
        &mut store,
        "turn/end",
        json!({"turn": 3, "reason": {"kind": "completed"}}),
        None,
    );

    let result = engine
        .compact_now(&mut store, &options(), Some("cmd-1".to_owned()), None)
        .await
        .expect("manual compaction")
        .expect("compaction");
    assert_eq!(result.source_command_id.as_deref(), Some("cmd-1"));
    let start = event_of(&store, "compaction/start").expect("start");
    assert_eq!(start.data["turn"], Value::Null);
    assert_eq!(start.data["sourceCommandId"], "cmd-1");
    let summary = event_of(&store, "compaction/summary").expect("summary");
    assert_eq!(summary.data["sourceCommandId"], "cmd-1");
    let end = event_of(&store, "compaction/end").expect("end");
    assert_eq!(end.data["turn"], Value::Null);
    assert!(end.data.get("error").is_none());
    let replacement = store
        .artifact()
        .events
        .iter()
        .find(|event| is_compact_checkpoint_source(&event.data["source"]))
        .expect("checkpoint");
    assert_eq!(replacement.data["source"]["sourceCommandId"], "cmd-1");
}

#[tokio::test]
async fn manual_compaction_rejects_an_open_turn_as_busy() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(2, &long_text(), None);
    let before = event_types(&store);
    let error = engine
        .compact_now(&mut store, &options(), None, None)
        .await
        .expect_err("open turn");
    assert_eq!(error.kind(), CompactionErrorKind::Busy);
    assert_eq!(
        error.to_string(),
        "manual compaction: the session already has an open turn"
    );
    assert_eq!(event_types(&store), before);
}

#[tokio::test]
async fn reports_a_bounded_retry_exhaustion() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let mut tight = config();
    tight.policy.threshold_ratio = Some(0.05);
    tight.policy.retain_tokens = Some(0);
    tight.policy.compaction_retries = Some(0);
    let engine = BasicCompactionEngine::new(&adapter, &tight).expect("engine");
    let mut store = conversation(4, &long_text(), None);
    let error = engine
        .compact_if_needed(
            &mut store,
            CompactionTrigger::Pressure,
            capacity(1_000),
            &options(),
            None,
        )
        .await
        .expect_err("still above threshold");
    assert!(
        error
            .to_string()
            .starts_with("compaction still above threshold after 1 compaction attempts ("),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn records_provider_usage_on_the_summary_event() {
    let mut chunks = text_response("small checkpoint");
    let finish = chunks.pop().expect("finish");
    chunks.push(dsh_llm::StreamChunk::Usage {
        usage: dsh_types::TokenUsage {
            input_tokens: 40,
            output_tokens: 5,
            ..dsh_types::TokenUsage::default()
        },
    });
    chunks.push(finish);
    let adapter = RecordingAdapter::new(PROVIDER, vec![Ok(chunks)]);
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(2, &long_text(), None);
    let nodes = surface_nodes(&store).expect("surface");
    engine
        .compact_region(&mut store, nodes[0], nodes[2], &options(), None)
        .await
        .expect("compaction");
    let summary = event_of(&store, "compaction/summary").expect("summary");
    assert_eq!(
        summary.data["usage"],
        json!({"inputTokens": 40, "outputTokens": 5})
    );
}

#[tokio::test]
async fn pressure_uses_the_latest_envelope_and_skips_an_incomplete_route() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(4, &long_text(), None);
    append(
        &mut store,
        "request/header",
        json!({"header": {"config": {}}, "reason": "change"}),
        None,
    );
    assert_eq!(
        engine
            .compact_if_needed(
                &mut store,
                CompactionTrigger::Pressure,
                capacity(1_000),
                &options(),
                None,
            )
            .await
            .expect("pressure"),
        None
    );
    assert!(adapter.requests().is_empty());
}

#[tokio::test]
async fn surface_mismatch_is_rejected_before_selection() {
    let store = conversation(2, &long_text(), None);
    let measured = dsh_compaction::measure(&store, None).expect("measure");
    let broken = dsh_compaction::Measurement {
        nodes: measured.nodes[1..].to_vec(),
        ..measured
    };
    let error =
        dsh_compaction::select_compactable_range(&store, &broken, 0).expect_err("surface mismatch");
    assert_eq!(
        error.to_string(),
        "compaction: token-meter surface does not match the current session surface"
    );
}

struct FixedSummarizer {
    summary: Vec<Value>,
}

#[async_trait::async_trait]
impl dsh_compaction::RegionDependencies for FixedSummarizer {
    fn measure(
        &self,
        store: &SessionStore,
    ) -> Result<dsh_compaction::Measurement, dsh_compaction::CompactionError> {
        dsh_compaction::measure(store, None)
    }

    async fn summarize(
        &self,
        _input: &dsh_compaction::SummarizationInput,
        _signal: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<dsh_compaction::SummaryResult, dsh_compaction::CompactionError> {
        Ok(dsh_compaction::SummaryResult {
            summary: self.summary.clone(),
            raw_output: Vec::new(),
            llm_stream_call: false,
            provider: "template".to_owned(),
            model: "fixed".to_owned(),
            max_tokens: None,
            usage: None,
        })
    }

    fn recover(
        &mut self,
        _error: &dsh_compaction::CompactionError,
        _store: &mut SessionStore,
        _source_event_seqs: &[u64],
        _signal: Option<&tokio_util::sync::CancellationToken>,
    ) -> bool {
        false
    }

    fn estimate_framed_message(&self, content: &[Value]) -> u64 {
        dsh_compaction::region::estimate_framed_message(content)
    }
}

#[tokio::test]
async fn a_custom_summarizer_lands_an_unmarked_summary() {
    let mut store = conversation(2, &long_text(), None);
    let nodes = surface_nodes(&store).expect("surface");
    let mut dependencies = FixedSummarizer {
        summary: vec![json!({"type": "text", "text": "template checkpoint"})],
    };
    let mut options = dsh_compaction::CompactionTransactionOptions::automatic(
        dsh_compaction::Stability::WholeSurface,
    );
    let result = dsh_compaction::compact_surface_region(
        &mut dependencies,
        &mut store,
        nodes[0],
        nodes[2],
        &mut options,
        None,
    )
    .await
    .expect("compaction");
    assert_eq!(
        result.summary,
        vec![json!({"type": "text", "text": "template checkpoint"})]
    );

    let summary = event_of(&store, "compaction/summary").expect("summary");
    assert_eq!(summary.data["provider"], "template");
    assert_eq!(summary.data["model"], "fixed");
    assert!(summary.data.get("llmStreamCall").is_none());
    assert!(summary.data.get("rawOutput").is_none());
    assert!(summary.data.get("maxTokens").is_none());
}

struct ShiftingSummarizer {
    measure_calls: std::sync::Mutex<u32>,
}

#[async_trait::async_trait]
impl dsh_compaction::RegionDependencies for ShiftingSummarizer {
    fn measure(
        &self,
        store: &SessionStore,
    ) -> Result<dsh_compaction::Measurement, dsh_compaction::CompactionError> {
        let mut calls = self
            .measure_calls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *calls += 1;
        let mut measured = dsh_compaction::measure(store, None)?;
        if *calls > 1 {
            // Simulate a concurrent surface append between preparation and commit.
            measured.nodes.truncate(1);
        }
        Ok(measured)
    }

    async fn summarize(
        &self,
        _input: &dsh_compaction::SummarizationInput,
        _signal: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<dsh_compaction::SummaryResult, dsh_compaction::CompactionError> {
        Ok(dsh_compaction::SummaryResult {
            summary: vec![json!({"type": "text", "text": "checkpoint"})],
            raw_output: Vec::new(),
            llm_stream_call: false,
            provider: "template".to_owned(),
            model: "fixed".to_owned(),
            max_tokens: None,
            usage: None,
        })
    }

    fn recover(
        &mut self,
        _error: &dsh_compaction::CompactionError,
        _store: &mut SessionStore,
        _source_event_seqs: &[u64],
        _signal: Option<&tokio_util::sync::CancellationToken>,
    ) -> bool {
        false
    }

    fn estimate_framed_message(&self, content: &[Value]) -> u64 {
        dsh_compaction::region::estimate_framed_message(content)
    }
}

#[tokio::test]
async fn rejects_a_surface_change_before_committing_the_replacement() {
    let mut store = conversation(2, &long_text(), None);
    let nodes = surface_nodes(&store).expect("surface");
    let mut dependencies = ShiftingSummarizer {
        measure_calls: std::sync::Mutex::new(0),
    };
    let mut options = dsh_compaction::CompactionTransactionOptions::automatic(
        dsh_compaction::Stability::WholeSurface,
    );
    let error = dsh_compaction::compact_surface_region(
        &mut dependencies,
        &mut store,
        nodes[0],
        nodes[2],
        &mut options,
        None,
    )
    .await
    .expect_err("surface changed");
    assert_eq!(
        error.to_string(),
        "compaction: session surface changed during summarization"
    );
    assert_eq!(error.kind(), CompactionErrorKind::Changed);
    assert!(
        !event_types(&store)
            .iter()
            .any(|kind| kind == "compaction/summary")
    );
    let end = event_of(&store, "compaction/end").expect("end");
    assert_eq!(
        end.data["error"],
        "compaction: session surface changed during summarization"
    );
}

#[tokio::test]
async fn manual_compaction_honors_a_pre_cancelled_signal() {
    let adapter = RecordingAdapter::replying("small checkpoint");
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(2, &long_text(), None);
    append(
        &mut store,
        "turn/end",
        json!({"turn": 3, "reason": {"kind": "completed"}}),
        None,
    );
    let token = tokio_util::sync::CancellationToken::new();
    token.cancel();
    let error = engine
        .compact_now(&mut store, &options(), None, Some(&token))
        .await
        .expect_err("cancelled");
    assert_eq!(error.kind(), CompactionErrorKind::Cancelled);
    assert_eq!(error.to_string(), "manual compaction was cancelled");
    assert!(
        !event_types(&store)
            .iter()
            .any(|kind| kind == "compaction/start")
    );
    assert!(adapter.requests().is_empty());
}

#[test]
fn checkpoint_source_round_trips_its_marker() {
    let source = dsh_compaction::compact_checkpoint_source("compact-1", Some("cmd-2"));
    assert_eq!(
        source,
        json!({"kind": "compact-checkpoint", "compactionId": "compact-1", "sourceCommandId": "cmd-2"})
    );
    assert!(is_compact_checkpoint_source(&source));
    assert!(!is_compact_checkpoint_source(&json!({"kind": "user"})));
    assert!(!is_compact_checkpoint_source(&json!({"kind": "other"})));
}

#[tokio::test]
async fn unknown_finish_reasons_are_degraded_to_errors() {
    let adapter = RecordingAdapter::new(
        PROVIDER,
        vec![Ok(vec![dsh_llm::StreamChunk::Finish {
            reason: dsh_types::FinishReason::MaxTokens,
            replay_state: None,
        }])],
    );
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = conversation(2, &long_text(), None);
    let nodes = surface_nodes(&store).expect("surface");
    let error = engine
        .compact_region(&mut store, nodes[0], nodes[2], &options(), None)
        .await
        .expect_err("truncated summary");
    assert_eq!(error.kind(), CompactionErrorKind::MaxTokens);
    assert_eq!(
        error.to_string(),
        "summarization truncated at the token cap (incomplete checkpoint)"
    );
}

#[tokio::test]
async fn offloads_selected_images_and_retries_the_summary() {
    let adapter = RecordingAdapter::new(
        PROVIDER,
        vec![
            Err(offload_required(1)),
            Ok(text_response("checkpoint after offload")),
        ],
    );
    let engine = BasicCompactionEngine::new(&adapter, &config()).expect("engine");
    let mut store = SessionStore::new(support::header("image-span"));
    append(&mut store, "turn/start", json!({"turn": 1}), None);
    let selected = append_user(&mut store, "images", {
        let mut content = vec![json!({"type": "text", "text": long_text()})];
        content.push(image("first"));
        content.push(image("second"));
        content
    });
    append(
        &mut store,
        "assistant/message",
        json!({
            "stream": [], "turn": 1, "step": 1,
            "message": {
                "role": "assistant", "id": "assistant-1",
                "content": [{"type": "text", "text": long_text()}],
                "source": {"kind": "model", "provider": PROVIDER, "model": MODEL},
            },
        }),
        Some(SurfaceOp::Append),
    );
    append(&mut store, "step/end", json!({"turn": 1, "step": 1}), None);
    append(
        &mut store,
        "turn/end",
        json!({"turn": 1, "reason": {"kind": "completed"}}),
        None,
    );

    let result = engine
        .compact_now(&mut store, &options(), None, None)
        .await
        .expect("manual compaction")
        .expect("compaction");
    assert_eq!(result.shadowed_seqs, vec![selected.seq.get()]);

    let decision = event_of(&store, "image/offload").expect("image decision");
    assert_eq!(
        decision.data,
        json!({"targets": [{"seq": selected.seq.get(), "imageIndexes": [0]}]})
    );
    let types = event_types(&store);
    let decision_index = types
        .iter()
        .position(|kind| kind == "image/offload")
        .expect("decision");
    let summary_index = types
        .iter()
        .position(|kind| kind == "compaction/summary")
        .expect("summary");
    assert!(decision_index < summary_index);
    assert_eq!(adapter.requests().len(), 2);
    // The retried request replays the offloaded mark.
    let retry = &adapter.requests()[1];
    let mut saw_offloaded = false;
    for message in &retry.messages {
        for block in message.content() {
            if block.get("type").and_then(Value::as_str) == Some("image")
                && block.get("offloaded").and_then(Value::as_bool) == Some(true)
            {
                saw_offloaded = true;
            }
        }
    }
    assert!(
        saw_offloaded,
        "the retried summary input must carry the offload mark"
    );
}
