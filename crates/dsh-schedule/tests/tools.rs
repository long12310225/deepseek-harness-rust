//! Model-facing Schedule tool contract tests.
//!
//! Every expectation mirrors the pinned oracle's `tool-schedule` spec: the
//! four tool names and descriptions, the declared error values, the
//! `JSON.stringify` rendering, and the create / list / view / edit / pause /
//! delete lifecycle. A fake clock and an in-memory store keep the tests
//! deterministic; no network or Session runtime is involved.

use std::sync::Arc;

use dsh_schedule::{
    CREATE_DESCRIPTION, CreateRequest, EDIT_DESCRIPTION, EditRequest, LIST_DESCRIPTION,
    ListRequest, MANAGEMENT_AUTHORIZATION, MAX_LIST_LIMIT, MemoryStore, RRULE_HELP,
    ScheduleCreateTool, ScheduleEditTool, ScheduleListTool, SchedulePatch, ScheduleService,
    ScheduleTarget, ScheduleTools, ScheduleViewTool, TARGET_CHOICES, TargetRequest, TargetSession,
    TargetSessions, VIEW_DESCRIPTION, ViewResult,
};
use dsh_tools::{Tool, ToolContext};
use serde_json::{Value, json};

const NOW: i64 = 1_789_516_800_000; // 2026-09-16T00:00:00.000Z
const DAILY: &str = "DTSTART:20260916T010000Z\nRRULE:FREQ=DAILY";
const TASK_TITLE: &str = "Queue check";
const TASK_PROMPT: &str = "Check the queue";
const INTERNAL_ERROR: &str = "The schedule operation failed.";

struct FakeTargets {
    sessions: Vec<(&'static str, u32)>,
    create: bool,
}

impl TargetSessions for FakeTargets {
    fn session(&self, session_id: &str) -> Option<TargetSession> {
        self.sessions
            .iter()
            .find(|(id, _)| *id == session_id)
            .map(|(_, depth)| TargetSession {
                delegation_depth: *depth,
            })
    }

    fn creation_available(&self) -> bool {
        self.create
    }
}

fn service(sessions: Vec<(&'static str, u32)>, create: bool) -> Arc<ScheduleService> {
    let service = ScheduleService::open(
        Arc::new(MemoryStore::new()),
        Arc::new(FakeTargets { sessions, create }),
    )
    .expect("open")
    .with_clock(Arc::new(|| NOW));
    Arc::new(service)
}

fn surface(service: Arc<ScheduleService>) -> Arc<ScheduleTools> {
    Arc::new(ScheduleTools::new(service))
}

fn context(session_id: Option<&str>, depth: u32) -> ToolContext {
    let mut context = ToolContext::new("schedule-call", "/work");
    context.session_id = session_id.map(ToOwned::to_owned);
    context.agent_id = session_id.map(|id| format!("agent-{id}"));
    if depth > 0 {
        // The deployment resolver carries the runtime delegation depth; the
        // tool context only carries identity.
        context.agent_id = Some(format!("child-{depth}"));
    }
    context
}

async fn execute(
    tool: &dyn Tool,
    arguments: Value,
    context: &ToolContext,
) -> Result<Value, dsh_tools::ToolError> {
    let output = tool.execute(&arguments, context).await?;
    let rendered = output
        .content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    assert_eq!(
        rendered,
        serde_json::to_string(&output.value).expect("value serializes"),
        "the model content is the JSON rendering of the canonical value"
    );
    Ok(output.value)
}

fn create_tool(service: &Arc<ScheduleService>) -> ScheduleCreateTool {
    ScheduleCreateTool::new(surface(service.clone()))
}

async fn create_daily(service: &Arc<ScheduleService>) -> Value {
    execute(
        &create_tool(service),
        json!({
            "title": TASK_TITLE,
            "prompt": TASK_PROMPT,
            "rrule": DAILY,
            "target": "this_session"
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("create")
}

#[test]
fn declares_the_oracle_tool_text() {
    assert_eq!(
        CREATE_DESCRIPTION,
        "Create a scheduled task. At each occurrence of rrule, prompt is delivered to the target session \
         as a scheduled message from the user. The result includes the task id and the next occurrence as scheduledAt in UTC \
         and scheduledAtLocal in the zone of rrule. \
         After downtime, only the latest missed occurrence is delivered. Delivery can repeat after a crash."
    );
    assert_eq!(
        LIST_DESCRIPTION,
        "List scheduled tasks, including tasks created from other sessions. Active tasks come first, ordered by scheduledAt."
    );
    assert_eq!(VIEW_DESCRIPTION, "View one scheduled task by id.");
    assert_eq!(
        EDIT_DESCRIPTION,
        "Update, pause, resume, or delete one scheduled task by id. Deleting does not retract queued messages."
    );
    assert_eq!(
        MANAGEMENT_AUTHORIZATION,
        "Only create or modify scheduled tasks at the user's explicit request; \
         prior explicit user authorization for the running scheduled task remains valid."
    );
    assert!(
        RRULE_HELP.contains("\"DTSTART;TZID=Asia/Singapore:20260901T080000\\nRRULE:FREQ=MONTHLY")
    );
    assert!(!RRULE_HELP.to_lowercase().contains("cron"));
}

#[test]
fn create_parameters_name_the_rrule_subset_and_target_choices() {
    let tool = create_tool(&service(vec![("original", 0)], true));
    let parameters = tool.parameters();
    assert_eq!(
        parameters["required"],
        json!(["title", "prompt", "rrule", "target"])
    );
    let properties = parameters["properties"].as_object().expect("properties");
    assert_eq!(
        properties["title"]["description"],
        dsh_schedule::title_help()
    );
    assert!(
        properties["title"]["description"]
            .as_str()
            .expect("description")
            .starts_with("Task name of at most 120 characters")
    );
    assert_eq!(properties["target"]["enum"], json!(TARGET_CHOICES));
    assert_eq!(properties["rrule"]["type"], "string");
    let target_description = properties["target"]["description"]
        .as_str()
        .expect("target description");
    assert!(target_description.contains(
        "new_once delivers to the same new session every time, opened at the first delivery; new opens a different \
         new session for every delivery. New sessions use this session's working directory and preset."
    ));
    assert!(!tool.description().contains(MANAGEMENT_AUTHORIZATION));
    assert_eq!(
        tool.output_schema()["oneOf"]
            .as_array()
            .expect("branches")
            .len(),
        2
    );
}

#[tokio::test]
async fn creates_a_task_for_this_session_with_trimmed_text() {
    let service = service(vec![("original", 0)], true);
    let value = execute(
        &create_tool(&service),
        json!({
            "title": "  Queue check  ",
            "prompt": " Check the queue\n",
            "rrule": DAILY,
            "target": "this_session"
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("create");
    assert_eq!(value["kind"], "rrule");
    assert_eq!(value["title"], TASK_TITLE);
    assert_eq!(value["prompt"], TASK_PROMPT);
    assert_eq!(value["rrule"], DAILY);
    assert_eq!(value["scheduledAt"], "2026-09-16T01:00:00.000Z");
    assert_eq!(value["scheduledAtLocal"], "2026-09-16T01:00:00+00:00");
    assert_eq!(
        value["target"],
        json!({"kind": "session", "sessionId": "original"})
    );
    assert_eq!(value["status"], "active");
    assert_eq!(value["updatedAt"], "2026-09-16T00:00:00.000Z");
    assert!(value.get("createdAt").is_none());
    assert!(value.get("involvedSessionIds").is_none());
}

#[tokio::test]
async fn reserves_one_new_session_for_new_once() {
    let service = service(vec![("original", 0)], true);
    let tools = Arc::new(
        ScheduleTools::new(service.clone())
            .with_preset_provider(Arc::new(|| Some("research".to_owned()))),
    );
    let value = execute(
        &ScheduleCreateTool::new(tools),
        json!({
            "title": TASK_TITLE,
            "prompt": TASK_PROMPT,
            "rrule": DAILY,
            "target": "new_once"
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("create");
    assert_eq!(value["target"]["kind"], "new_once");
    assert!(
        value["target"]["sessionId"]
            .as_str()
            .expect("session id")
            .starts_with("session-")
    );
    assert_eq!(
        value["target"]["create"],
        json!({"cwd": "/work", "agentPreset": "research"})
    );
}

#[tokio::test]
async fn returns_each_declared_input_error_and_stores_nothing() {
    let service = service(vec![("original", 0)], true);
    let tool = create_tool(&service);
    let cases = [
        (
            json!({"title": " ", "prompt": TASK_PROMPT, "rrule": DAILY, "target": "this_session"}),
            json!({"code": "invalid_prompt", "message": "title is required and must be non-empty after trimming."}),
        ),
        (
            json!({"title": "x".repeat(121), "prompt": TASK_PROMPT, "rrule": DAILY, "target": "this_session"}),
            json!({"code": "invalid_prompt", "message": "title must be at most 120 characters."}),
        ),
        (
            json!({"title": TASK_TITLE, "prompt": "\n", "rrule": DAILY, "target": "this_session"}),
            json!({"code": "invalid_prompt", "message": "prompt must be non-empty after trimming."}),
        ),
        (
            json!({"title": TASK_TITLE, "prompt": TASK_PROMPT, "rrule": "RRULE:FREQ=DAILY", "target": "this_session"}),
            json!({"code": "invalid_rule", "message": "rrule must contain one DTSTART line followed by one RRULE line."}),
        ),
        (
            json!({"title": TASK_TITLE, "prompt": TASK_PROMPT, "rrule": "DTSTART:20260916T010000Z\\nRRULE:FREQ=DAILY", "target": "this_session"}),
            json!({"code": "invalid_rule", "message": "rrule must contain one DTSTART line followed by one RRULE line."}),
        ),
        (
            json!({"title": TASK_TITLE, "prompt": TASK_PROMPT, "rrule": "DTSTART;TZID=Mars/Olympus:20260916T080000\nRRULE:FREQ=DAILY", "target": "this_session"}),
            json!({"code": "invalid_time_zone", "message": "TZID must be UTC or a valid IANA Area/Location name."}),
        ),
        (
            json!({"title": TASK_TITLE, "prompt": TASK_PROMPT, "rrule": "DTSTART:20260916T010000Z\nRRULE:FREQ=SECONDLY", "target": "this_session"}),
            json!({"code": "frequency_too_high", "message": "FREQ=SECONDLY is not supported; occurrences must be at least 60 seconds apart."}),
        ),
        (
            json!({"title": TASK_TITLE, "prompt": TASK_PROMPT, "rrule": "DTSTART:20260901T010000Z\nRRULE:FREQ=DAILY;UNTIL=20260910T000000Z", "target": "this_session"}),
            json!({"code": "not_future", "message": "rrule must contain an occurrence strictly in the future."}),
        ),
    ];
    for (arguments, expected) in cases {
        let value = execute(&tool, arguments.clone(), &context(Some("original"), 0))
            .await
            .expect("declared error is a result");
        assert_eq!(value, expected, "{arguments}");
    }
    let page = service.list(&ListRequest::default()).expect("list").total;
    assert_eq!(page, 0);
}

#[tokio::test]
async fn refuses_a_caller_without_an_agent_and_a_delegated_child() {
    let service = service(vec![("original", 0)], true);
    let tool = create_tool(&service);
    let arguments = json!({
        "title": TASK_TITLE, "prompt": TASK_PROMPT, "rrule": DAILY, "target": "this_session"
    });
    let value = execute(&tool, arguments.clone(), &context(None, 0))
        .await
        .expect("result");
    assert_eq!(
        value,
        json!({"code": "internal_error", "message": INTERNAL_ERROR})
    );
    // A delegated caller is resolved by the deployment resolver; this surface
    // models that by refusing a depth-carrying identity.
    let delegated = Arc::new(
        ScheduleTools::new(service.clone()).with_caller_resolver(Arc::new(
            |_context: &ToolContext| {
                Some(dsh_schedule::ScheduleCaller {
                    session_id: "delegated".to_owned(),
                    delegation_depth: 1,
                    cwd: None,
                })
            },
        )),
    );
    let value = execute(
        &ScheduleCreateTool::new(delegated),
        arguments,
        &context(Some("original"), 0),
    )
    .await
    .expect("result");
    assert_eq!(
        value,
        json!({"code": "subagent_session", "message": "A delegated subagent cannot use scheduled tasks."})
    );
}

#[tokio::test]
async fn lists_one_page_of_tasks_from_every_session() {
    let service = service(vec![("original", 0), ("other-session", 0)], true);
    let other = service
        .create(
            &CreateRequest {
                title: "Other session".to_owned(),
                prompt: "Check from elsewhere".to_owned(),
                timing: dsh_schedule::ScheduleTiming::RRule {
                    rrule: "DTSTART:20260916T003000Z\nRRULE:FREQ=DAILY".to_owned(),
                },
                target: Some(TargetRequest::Session {
                    session_id: "other-session".to_owned(),
                }),
            },
            Some("other-session"),
            NOW,
        )
        .expect("create other");
    let first = create_daily(&service).await;
    let second = execute(
        &create_tool(&service),
        json!({
            "title": TASK_TITLE, "prompt": TASK_PROMPT,
            "rrule": "DTSTART:20260916T020000Z\nRRULE:FREQ=DAILY",
            "target": "this_session"
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("create second");
    let third = create_daily(&service).await;
    let paused = execute(
        &ScheduleEditTool::new(surface(service.clone())),
        json!({"id": third["id"], "action": "update", "active": false}),
        &context(Some("original"), 0),
    )
    .await
    .expect("pause");

    let list = ScheduleListTool::new(surface(service.clone()));
    let page = execute(&list, json!({}), &context(Some("original"), 0))
        .await
        .expect("list");
    assert_eq!(page["shown"], 4);
    assert_eq!(page["total"], 4);
    assert_eq!(page["limit"], 100);
    assert_eq!(page["offset"], 0);
    let items = page["items"].as_array().expect("items");
    assert_eq!(items[0]["id"], other.task().record.id());
    assert_eq!(items[1]["id"], first["id"]);
    assert_eq!(items[2]["id"], second["id"]);
    assert_eq!(items[3]["id"], paused["id"]);
    assert_eq!(items[3]["status"], "paused");

    let second_page = execute(
        &list,
        json!({"limit": 1, "offset": 1}),
        &context(Some("original"), 0),
    )
    .await
    .expect("page");
    assert_eq!(second_page["items"].as_array().expect("items").len(), 1);
    assert_eq!(second_page["items"][0]["id"], first["id"]);
    assert_eq!(page["items"][1]["id"], second_page["items"][0]["id"]);
    assert_eq!(second_page["total"], 4);

    let active = execute(
        &list,
        json!({"active": true}),
        &context(Some("original"), 0),
    )
    .await
    .expect("active");
    assert_eq!(active["total"], 3);
    let paused_page = execute(
        &list,
        json!({"active": false}),
        &context(Some("original"), 0),
    )
    .await
    .expect("paused");
    assert_eq!(paused_page["total"], 1);

    for bounds in [
        json!({"limit": 0}),
        json!({"limit": MAX_LIST_LIMIT + 1}),
        json!({"offset": -1}),
    ] {
        let value = execute(&list, bounds.clone(), &context(Some("original"), 0))
            .await
            .expect("declared error");
        assert_eq!(
            value,
            json!({"code": "invalid_rule", "message": "limit must be 1-500 and offset must be a non-negative integer."}),
            "{bounds}"
        );
    }
}

#[tokio::test]
async fn views_one_task_and_reports_a_missing_id() {
    let service = service(vec![("original", 0)], true);
    let created = create_daily(&service).await;
    let view = ScheduleViewTool::new(surface(service.clone()));
    let value = execute(
        &view,
        json!({"id": created["id"]}),
        &context(Some("original"), 0),
    )
    .await
    .expect("view");
    assert_eq!(value, created);
    let missing = execute(
        &view,
        json!({"id": "missing"}),
        &context(Some("original"), 0),
    )
    .await
    .expect("missing");
    assert_eq!(
        missing,
        json!({"id": "missing", "code": "schedule_not_found"})
    );
}

#[tokio::test]
async fn updates_every_field_in_one_change() {
    let service = service(vec![("original", 0)], true);
    let created = create_daily(&service).await;
    let weekly = "DTSTART;TZID=Asia/Singapore:20260921T080000\nRRULE:FREQ=WEEKLY;BYDAY=MO";
    let value = execute(
        &ScheduleEditTool::new(surface(service.clone())),
        json!({
            "id": created["id"],
            "action": "update",
            "title": "Weekly check",
            "prompt": "Check the weekly queue",
            "rrule": weekly,
            "target": "new",
            "active": false,
            "expectedUpdatedAt": created["updatedAt"]
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("update");
    assert_eq!(value["title"], "Weekly check");
    assert_eq!(value["prompt"], "Check the weekly queue");
    assert_eq!(value["rrule"], weekly);
    assert_eq!(value["scheduledAt"], "2026-09-21T00:00:00.000Z");
    assert_eq!(value["scheduledAtLocal"], "2026-09-21T08:00:00+08:00");
    assert_eq!(
        value["target"],
        json!({"kind": "new", "create": {"cwd": "/work"}})
    );
    assert_eq!(value["status"], "paused");
    assert_eq!(value["updatedAt"], "2026-09-16T00:00:00.001Z");
}

#[tokio::test]
async fn pauses_and_resumes_at_the_next_future_occurrence() {
    let clock = Arc::new(std::sync::Mutex::new(NOW));
    let tick = clock.clone();
    let service = Arc::new(
        ScheduleService::open(
            Arc::new(MemoryStore::new()),
            Arc::new(FakeTargets {
                sessions: vec![("original", 0)],
                create: true,
            }),
        )
        .expect("open")
        .with_clock(Arc::new(move || *tick.lock().expect("clock"))),
    );
    let created = create_daily(&service).await;
    let edit = ScheduleEditTool::new(surface(service.clone()));
    let paused = execute(
        &edit,
        json!({"id": created["id"], "action": "update", "active": false}),
        &context(Some("original"), 0),
    )
    .await
    .expect("pause");
    assert_eq!(paused["status"], "paused");
    assert_eq!(paused["scheduledAt"], "2026-09-16T01:00:00.000Z");
    *clock.lock().expect("clock") = 1_789_675_200_000; // 2026-09-17T12:00:00.000Z
    let resumed = execute(
        &edit,
        json!({"id": created["id"], "action": "update", "active": true}),
        &context(Some("original"), 0),
    )
    .await
    .expect("resume");
    assert_eq!(resumed["status"], "active");
    assert_eq!(resumed["scheduledAt"], "2026-09-18T01:00:00.000Z");
}

#[tokio::test]
async fn revision_guard_blocks_a_stale_change() {
    let service = service(vec![("original", 0)], true);
    let created = create_daily(&service).await;
    let edit = ScheduleEditTool::new(surface(service.clone()));
    let renamed = execute(
        &edit,
        json!({
            "id": created["id"], "action": "update", "title": "Renamed",
            "expectedUpdatedAt": created["updatedAt"]
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("edit");
    assert_eq!(renamed["updatedAt"], "2026-09-16T00:00:00.001Z");
    let conflict = execute(
        &edit,
        json!({
            "id": created["id"], "action": "update", "title": "Stale",
            "expectedUpdatedAt": created["updatedAt"]
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("conflict");
    assert_eq!(
        conflict,
        json!({"id": created["id"], "code": "schedule_conflict"})
    );
    let stale_delete = execute(
        &edit,
        json!({
            "id": created["id"], "action": "delete",
            "expectedUpdatedAt": created["updatedAt"]
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("conflict");
    assert_eq!(stale_delete["code"], "schedule_conflict");
    let deleted = execute(
        &edit,
        json!({
            "id": created["id"], "action": "delete",
            "expectedUpdatedAt": "2026-09-16T00:00:00.001Z"
        }),
        &context(Some("original"), 0),
    )
    .await
    .expect("delete");
    assert_eq!(deleted, json!({"id": created["id"], "deleted": true}));
    let view = execute(
        &ScheduleViewTool::new(surface(service.clone())),
        json!({"id": created["id"]}),
        &context(Some("original"), 0),
    )
    .await
    .expect("view");
    assert_eq!(view["code"], "schedule_not_found");
}

#[tokio::test]
async fn returns_each_edit_input_error_and_keeps_the_task() {
    let service = service(vec![("original", 0)], true);
    let created = create_daily(&service).await;
    let edit = ScheduleEditTool::new(surface(service.clone()));
    let cases = [
        (
            json!({"action": "delete", "title": "Renamed"}),
            json!({"code": "invalid_selector", "message": "delete accepts only id, action, and expectedUpdatedAt."}),
        ),
        (
            json!({"action": "delete", "active": false}),
            json!({"code": "invalid_selector", "message": "delete accepts only id, action, and expectedUpdatedAt."}),
        ),
        (
            json!({"action": "update"}),
            json!({"code": "invalid_selector", "message": "update requires at least one of title, prompt, rrule, target, or active."}),
        ),
        (
            json!({"action": "update", "expectedUpdatedAt": "2026-09-16T00:00:00.000Z"}),
            json!({"code": "invalid_selector", "message": "update requires at least one of title, prompt, rrule, target, or active."}),
        ),
        (
            json!({"action": "update", "title": " "}),
            json!({"code": "invalid_prompt", "message": "title is required and must be non-empty after trimming."}),
        ),
        (
            json!({"action": "update", "rrule": "RRULE:FREQ=DAILY"}),
            json!({"code": "invalid_rule", "message": "rrule must contain one DTSTART line followed by one RRULE line."}),
        ),
    ];
    for (mut arguments, expected) in cases {
        arguments["id"] = created["id"].clone();
        let value = execute(&edit, arguments.clone(), &context(Some("original"), 0))
            .await
            .expect("declared error");
        assert_eq!(value, expected, "{arguments}");
    }
    let stored = execute(
        &ScheduleViewTool::new(surface(service.clone())),
        json!({"id": created["id"]}),
        &context(Some("original"), 0),
    )
    .await
    .expect("view");
    assert_eq!(stored, created);
}

#[tokio::test]
async fn refuses_to_resume_an_ended_one_shot_without_a_new_rule() {
    let store = Arc::new(MemoryStore::new());
    let service = Arc::new(
        ScheduleService::open(
            store,
            Arc::new(FakeTargets {
                sessions: vec![("original", 0)],
                create: true,
            }),
        )
        .expect("open")
        .with_clock(Arc::new(|| NOW)),
    );
    // Seed a one-shot task whose sole occurrence has already passed, then
    // pause it so a resume has to look for a future occurrence.
    let ended = service
        .create(
            &CreateRequest {
                title: "Ended".to_owned(),
                prompt: "Ended prompt".to_owned(),
                timing: dsh_schedule::ScheduleTiming::RRule {
                    rrule: "DTSTART:20250915T000000Z\nRRULE:FREQ=DAILY;COUNT=1".to_owned(),
                },
                target: Some(TargetRequest::Session {
                    session_id: "original".to_owned(),
                }),
            },
            Some("original"),
            1_757_808_000_000, // 2025-09-14T00:00:00.000Z
        )
        .expect("seed");
    let paused = service
        .edit(
            &EditRequest::Update {
                id: ended.id().to_owned(),
                patch: SchedulePatch {
                    active: Some(false),
                    ..SchedulePatch::default()
                },
                expected_updated_at: None,
            },
            Some("original"),
            1_757_808_000_000,
        )
        .expect("pause");
    assert!(matches!(paused, dsh_schedule::EditResult::Task(_)));
    let edit = ScheduleEditTool::new(surface(service.clone()));
    let resumed = execute(
        &edit,
        json!({"id": ended.id(), "action": "update", "active": true}),
        &context(Some("original"), 0),
    )
    .await
    .expect("resume");
    assert_eq!(
        resumed,
        json!({
            "code": "not_future",
            "message": "This task has no future occurrence. Set a future schedule before resuming it."
        })
    );
    let with_rule = execute(
        &edit,
        json!({"id": ended.id(), "action": "update", "rrule": DAILY, "active": true}),
        &context(Some("original"), 0),
    )
    .await
    .expect("resume with rule");
    assert_eq!(with_rule["kind"], "rrule");
    assert_eq!(with_rule["status"], "active");
    assert_eq!(with_rule["rrule"], DAILY);
    assert_eq!(with_rule["scheduledAt"], "2026-09-16T01:00:00.000Z");
}

#[tokio::test]
async fn withholds_storage_and_undeclared_failures() {
    let service = service(vec![("original", 0)], true);
    let view = ScheduleViewTool::new(surface(service.clone()));
    let value = execute(
        &view,
        json!({"id": "task-1"}),
        &context(Some("original"), 0),
    )
    .await
    .expect("view");
    assert_eq!(value, json!({"id": "task-1", "code": "schedule_not_found"}));
    // A store failure must not disclose its diagnostic.
    let service = ScheduleService::open(
        Arc::new(FailingStore),
        Arc::new(FakeTargets {
            sessions: vec![("original", 0)],
            create: true,
        }),
    )
    .expect("open")
    .with_clock(Arc::new(|| NOW));
    let error = service
        .create(
            &CreateRequest {
                title: TASK_TITLE.to_owned(),
                prompt: TASK_PROMPT.to_owned(),
                timing: dsh_schedule::ScheduleTiming::RRule {
                    rrule: DAILY.to_owned(),
                },
                target: Some(TargetRequest::Session {
                    session_id: "original".to_owned(),
                }),
            },
            Some("original"),
            NOW,
        )
        .expect_err("storage failure");
    assert!(matches!(error, dsh_schedule::ScheduleError::Storage(_)));
}

struct FailingStore;

impl dsh_schedule::ScheduleStore for FailingStore {
    fn load(&self) -> Result<Vec<dsh_schedule::ScheduleTask>, String> {
        Ok(Vec::new())
    }

    fn save(&self, _tasks: &[dsh_schedule::ScheduleTask]) -> Result<(), String> {
        Err("disk unavailable at a private path".to_owned())
    }
}

#[tokio::test]
async fn keeps_the_stored_task_shape_for_other_timing_kinds() {
    let rule = json!({
        "kind": "daily", "id": "typed-task", "title": "Typed task", "prompt": "Do the task",
        "time": "01:00:00.000", "timeZone": "UTC", "scheduledAt": "2026-09-16T01:00:00.000Z"
    });
    let task = dsh_task(rule);
    let service = service_with_tasks(vec![task]);
    let view = execute(
        &ScheduleViewTool::new(surface(service.clone())),
        json!({"id": "typed-task"}),
        &context(Some("original"), 0),
    )
    .await
    .expect("view");
    assert_eq!(view["kind"], "daily");
    assert_eq!(view["time"], "01:00:00.000");
    assert_eq!(view["timeZone"], "UTC");
    assert_eq!(view["scheduledAtLocal"], "2026-09-16T01:00:00+00:00");
    assert_eq!(
        view["target"],
        json!({"kind": "session", "sessionId": "original"})
    );
}

fn dsh_task(record: Value) -> dsh_schedule::ScheduleTask {
    let mut row = serde_json::Map::new();
    row.insert("record".to_owned(), record);
    row.insert(
        "target".to_owned(),
        json!({"kind": "session", "sessionId": "original"}),
    );
    row.insert("involvedSessionIds".to_owned(), json!(["original"]));
    row.insert("status".to_owned(), json!("active"));
    row.insert("createdAt".to_owned(), json!("2026-09-16T00:00:00.000Z"));
    row.insert("updatedAt".to_owned(), json!("2026-09-16T00:00:00.000Z"));
    dsh_schedule::ScheduleTask::from_value(&Value::Object(row)).expect("task row")
}

fn service_with_tasks(tasks: Vec<dsh_schedule::ScheduleTask>) -> Arc<ScheduleService> {
    let store = MemoryStore::new();
    // The service treats the store as the source of truth; seed through it.
    store.seed(tasks);
    Arc::new(
        ScheduleService::open(
            Arc::new(store),
            Arc::new(FakeTargets {
                sessions: vec![("original", 0)],
                create: true,
            }),
        )
        .expect("open")
        .with_clock(Arc::new(|| NOW)),
    )
}

#[tokio::test]
async fn edits_another_sessions_task_without_leaking_bookkeeping() {
    let service = service(vec![("original", 0), ("other-session", 0)], true);
    let other = service
        .create(
            &CreateRequest {
                title: "Other session".to_owned(),
                prompt: "Check from elsewhere".to_owned(),
                timing: dsh_schedule::ScheduleTiming::RRule {
                    rrule: "DTSTART:20260916T003000Z\nRRULE:FREQ=DAILY".to_owned(),
                },
                target: Some(TargetRequest::Session {
                    session_id: "other-session".to_owned(),
                }),
            },
            Some("other-session"),
            NOW,
        )
        .expect("create");
    let id = other.task().record.id().to_owned();
    let edited = execute(
        &ScheduleEditTool::new(surface(service.clone())),
        json!({"id": id, "action": "update", "title": "Renamed here"}),
        &context(Some("original"), 0),
    )
    .await
    .expect("edit");
    assert_eq!(edited["title"], "Renamed here");
    assert_eq!(
        edited["target"],
        json!({"kind": "session", "sessionId": "other-session"})
    );
    assert!(edited.get("involvedSessionIds").is_none());
    let stored = service.view(&id).expect("view");
    let ViewResult::Task(entry) = stored else {
        panic!("expected stored task");
    };
    assert_eq!(
        entry.task().involved_session_ids,
        vec!["other-session".to_owned(), "original".to_owned()]
    );
}

#[tokio::test]
async fn applies_a_structural_edit_through_the_service() {
    let service = service(vec![("original", 0)], true);
    let created = create_daily(&service).await;
    let id = created["id"].as_str().expect("id").to_owned();
    let edited = service
        .edit(
            &EditRequest::Update {
                id: id.clone(),
                patch: SchedulePatch {
                    title: Some("Renamed".to_owned()),
                    ..SchedulePatch::default()
                },
                expected_updated_at: None,
            },
            Some("original"),
            NOW,
        )
        .expect("edit");
    assert!(matches!(edited, dsh_schedule::EditResult::Task(_)));
    let target = service.task(&id).expect("task");
    assert_eq!(target.record.title(), "Renamed");
    assert_eq!(
        target.target,
        ScheduleTarget::Session {
            session_id: "original".to_owned()
        }
    );
}

#[test]
fn tool_schemas_are_inside_the_enforced_json_schema_subset() {
    let service = service(vec![("original", 0)], true);
    let tools = surface(service);
    let definitions: Vec<Box<dyn Tool>> = vec![
        Box::new(ScheduleCreateTool::new(tools.clone())),
        Box::new(ScheduleListTool::new(tools.clone())),
        Box::new(ScheduleViewTool::new(tools)),
        Box::new(ScheduleEditTool::new(Arc::new(ScheduleTools::new(
            self::service(vec![("original", 0)], true),
        )))),
    ];
    for tool in definitions {
        dsh_tools::assert_supported_json_schema(&tool.parameters())
            .unwrap_or_else(|violations| panic!("{} parameters: {violations:?}", tool.name()));
        dsh_tools::assert_supported_json_schema(&tool.output_schema())
            .unwrap_or_else(|violations| panic!("{} output: {violations:?}", tool.name()));
    }
}
