//! Model-facing session list and search tool contract tests.
//!
//! Every expectation mirrors the pinned oracle: `list_workspace` and
//! `list_session` return ISO-timestamped header projections with 1-100 page
//! bounds, and `session_search` returns one cursor-free text block with the
//! strongest matching event per authorized session.

use std::sync::{Arc, Mutex};

use dsh_session::SessionArtifact;
use dsh_session_query::SessionIndex;
use dsh_session_query::tools::{
    ListSessionTool, ListWorkspaceTool, NoMetadata, SESSION_QUERY_PROMPT, SessionMetadata,
    SessionQueryTools, SessionSearchTool, WorkspaceCatalog, WorkspaceEntry,
};
use dsh_tools::{Tool, ToolContext};
use serde_json::{Value, json};

const WORK: &str = "/work";

struct Metadata {
    titles: Vec<(&'static str, &'static str)>,
    prompts: Vec<(&'static str, i64)>,
    archived: Vec<&'static str>,
}

impl SessionMetadata for Metadata {
    fn title(&self, session_id: &str) -> Option<String> {
        self.titles
            .iter()
            .find(|(id, _)| *id == session_id)
            .map(|(_, title)| (*title).to_owned())
    }

    fn last_prompt_at(&self, session_id: &str) -> Option<i64> {
        self.prompts
            .iter()
            .find(|(id, _)| *id == session_id)
            .map(|(_, time)| *time)
    }

    fn is_archived(&self, session_id: &str) -> bool {
        self.archived.contains(&session_id)
    }
}

struct Catalog {
    workspaces: Vec<WorkspaceEntry>,
    members: Vec<(&'static str, Vec<String>)>,
}

impl WorkspaceCatalog for Catalog {
    fn workspaces(&self) -> Vec<WorkspaceEntry> {
        self.workspaces.clone()
    }

    fn session_ids(&self, workspace_id: &str) -> Option<Vec<String>> {
        self.members
            .iter()
            .find(|(id, _)| *id == workspace_id)
            .map(|(_, ids)| ids.clone())
    }
}

fn artifact(relative: &str, id: &str, created_at: u64, cwd: Option<&str>) -> SessionArtifact {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../compat/fixtures/sessions")
        .join(relative);
    let text = std::fs::read_to_string(&path).expect("fixture is readable");
    let mut artifact = SessionArtifact::read_jsonl(&text).expect("fixture migrates");
    artifact.header.id = dsh_types::SessionId::new(id);
    artifact.header.created_at = created_at;
    artifact.header.cwd = cwd.map(ToOwned::to_owned);
    artifact.header.parent_session = None;
    artifact.header.delegation_depth = 0;
    artifact.header.origin = None;
    artifact
}

fn index() -> Arc<Mutex<SessionIndex>> {
    let mut index = SessionIndex::open(":memory:").expect("index opens");
    index
        .upsert(
            "session-alpha",
            &artifact(
                "text-turn/session.v1.jsonl",
                "session-alpha",
                1_789_000_000_000,
                Some(WORK),
            ),
            "rev-a",
            1,
        )
        .expect("alpha indexes");
    index
        .upsert(
            "session-beta",
            &artifact(
                "advanced-toolchain/session.v4.jsonl",
                "session-beta",
                1_789_100_000_000,
                Some(WORK),
            ),
            "rev-b",
            1,
        )
        .expect("beta indexes");
    index
        .upsert(
            "session-gamma",
            &artifact(
                "text-turn/session.v1.jsonl",
                "session-gamma",
                1_789_200_000_000,
                Some(WORK),
            ),
            "rev-g",
            1,
        )
        .expect("gamma indexes");
    Arc::new(Mutex::new(index))
}

fn tools(max_search_results: u32) -> Arc<SessionQueryTools> {
    Arc::new(
        SessionQueryTools::new(
            index(),
            Arc::new(Catalog {
                workspaces: vec![
                    WorkspaceEntry {
                        workspace_id: "workspace-1".to_owned(),
                        title: "Project one".to_owned(),
                        path: WORK.to_owned(),
                        created_at: 1_788_000_000_000,
                        updated_at: 1_788_500_000_000,
                    },
                    WorkspaceEntry {
                        workspace_id: "workspace-2".to_owned(),
                        title: "Project two".to_owned(),
                        path: "/other".to_owned(),
                        created_at: 1_788_100_000_000,
                        updated_at: 1_788_600_000_000,
                    },
                ],
                members: vec![(
                    "workspace-1",
                    vec!["session-alpha".to_owned(), "session-beta".to_owned()],
                )],
            }),
            Arc::new(Metadata {
                titles: vec![
                    ("session-alpha", "Alpha work"),
                    ("session-beta", "Beta work"),
                ],
                prompts: vec![
                    ("session-alpha", 1_789_300_000_000),
                    ("session-beta", 1_789_150_000_000),
                ],
                archived: vec!["session-beta"],
            }),
        )
        .with_max_search_results(max_search_results),
    )
}

fn context(session_id: Option<&str>) -> ToolContext {
    let mut context = ToolContext::new("query-call", WORK);
    context.session_id = session_id.map(ToOwned::to_owned);
    context
}

async fn call(tool: &dyn Tool, arguments: Value, context: &ToolContext) -> Value {
    tool.execute(&arguments, context)
        .await
        .expect("tool result")
        .value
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

#[test]
fn declares_the_oracle_tool_text() {
    let tools = tools(100);
    let workspaces = ListWorkspaceTool::new(tools.clone());
    assert_eq!(workspaces.name(), "list_workspace");
    assert_eq!(
        workspaces.description(),
        "List workspaces in registry order, including empty workspaces. Returns IDs, titles, paths, \
         and creation and update times."
    );
    assert_eq!(
        workspaces.parameters()["properties"]["limit"]["description"],
        "Maximum entries to return, from 1 to 100. Defaults to 20."
    );
    assert_eq!(
        workspaces.parameters()["properties"]["offset"]["description"],
        "Number of matching entries to skip. Defaults to 0."
    );
    let sessions = ListSessionTool::new(tools.clone());
    assert_eq!(sessions.name(), "list_session");
    assert_eq!(
        sessions.description(),
        "List non-subagent sessions by latest human prompt time, newest first, then by ID. Returns IDs, \
         available titles, and ISO creation and update times. Missing activity metadata uses creation time; \
         unavailable titles are null."
    );
    assert_eq!(
        sessions.parameters()["properties"]["archived"]["description"],
        "Return only archived sessions when true, otherwise only unarchived sessions. Defaults to false."
    );
    let search = SessionSearchTool::new(tools);
    assert_eq!(search.name(), "session_search");
    assert_eq!(
        search.description(),
        "Search prior sessions in the caller workspace and return the strongest matching event from each session."
    );
    assert_eq!(
        search.parameters()["properties"]["query"]["description"],
        "Literal full-text query over prior session history."
    );
    assert!(
        SESSION_QUERY_PROMPT.contains("session_search to find relevant work from prior sessions")
    );
}

#[tokio::test]
async fn lists_workspaces_in_registry_order_with_pages() {
    let tools = tools(100);
    let tool = ListWorkspaceTool::new(tools);
    let page = call(&tool, json!({}), &context(Some("caller"))).await;
    let items = page.as_array().expect("array");
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0],
        json!({
            "workspace_id": "workspace-1",
            "title": "Project one",
            "path": "/work",
            "created_at": "2026-08-29T10:40:00.000Z",
            "updated_at": "2026-09-04T05:33:20.000Z"
        })
    );
    let second = call(
        &tool,
        json!({"limit": 1, "offset": 1}),
        &context(Some("caller")),
    )
    .await;
    assert_eq!(second.as_array().expect("array").len(), 1);
    assert_eq!(second[0]["workspace_id"], "workspace-2");
    let error = call_error(&tool, json!({"limit": 0}), &context(Some("caller"))).await;
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(error.message, "limit must be an integer from 1 to 100");
    let error = call_error(&tool, json!({"offset": -1}), &context(Some("caller"))).await;
    assert_eq!(error.message, "offset must be a non-negative safe integer");
}

#[tokio::test]
async fn lists_sessions_newest_first_with_titles_and_pages() {
    let tools = tools(100);
    let tool = ListSessionTool::new(tools);
    let page = call(&tool, json!({}), &context(Some("caller"))).await;
    let items = page.as_array().expect("array");
    assert_eq!(
        items.len(),
        2,
        "the archived session is excluded by default"
    );
    assert_eq!(items[0]["session_id"], "session-alpha");
    assert_eq!(items[0]["title"], "Alpha work");
    assert_eq!(items[0]["created_at"], "2026-09-10T00:26:40.000Z");
    assert_eq!(items[0]["updated_at"], "2026-09-13T11:46:40.000Z");
    assert_eq!(items[1]["session_id"], "session-gamma");
    assert_eq!(items[1]["title"], Value::Null);

    let second = call(
        &tool,
        json!({"limit": 1, "offset": 1}),
        &context(Some("caller")),
    )
    .await;
    assert_eq!(second.as_array().expect("array").len(), 1);
    assert_eq!(second[0]["session_id"], "session-gamma");

    let archived = call(&tool, json!({"archived": true}), &context(Some("caller"))).await;
    assert_eq!(archived.as_array().expect("array").len(), 1);
    assert_eq!(archived[0]["session_id"], "session-beta");

    let scoped = call(
        &tool,
        json!({"workspace_id": "workspace-1"}),
        &context(Some("caller")),
    )
    .await;
    assert_eq!(scoped.as_array().expect("array").len(), 1);
    assert_eq!(scoped[0]["session_id"], "session-alpha");

    let error = call_error(
        &tool,
        json!({"workspace_id": "missing"}),
        &context(Some("caller")),
    )
    .await;
    assert_eq!(error.code, "INVALID_ARGS");
    assert_eq!(
        error.message,
        "workspace_id \"missing\" is not registered; use list_workspace to find a workspace"
    );
}

#[test]
fn listing_withholds_missing_titles_as_null() {
    let tools = Arc::new(SessionQueryTools::new(
        index(),
        Arc::new(Catalog {
            workspaces: Vec::new(),
            members: Vec::new(),
        }),
        Arc::new(NoMetadata),
    ));
    let tool = ListSessionTool::new(tools);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let page = runtime.block_on(call(&tool, json!({}), &context(Some("caller"))));
    for item in page.as_array().expect("array") {
        assert_eq!(item["title"], Value::Null);
    }
}

#[tokio::test]
async fn searches_one_workspace_and_excludes_the_caller() {
    let tools = tools(100);
    let tool = SessionSearchTool::new(tools);
    let text = call(
        &tool,
        json!({"query": "PONG"}),
        &context(Some("session-gamma")),
    )
    .await;
    let text = text.as_str().expect("text result");
    assert!(text.starts_with("Session search results (1):"));
    assert!(text.contains("1. Session session-alpha — Alpha work"));
    assert!(text.contains("Parent: root"));
    assert!(text.contains("Availability: persisted"));
    assert!(text.contains("Best match: seq "));
    assert!(text.contains("Snippet: "));
    assert!(!text.contains("session-gamma"));
    assert!(!text.contains("Result cap reached"));
}

#[tokio::test]
async fn search_reports_no_matches_and_the_cap() {
    let tools = tools(100);
    let tool = SessionSearchTool::new(tools);
    let empty = call(
        &tool,
        json!({"query": "no-such-token"}),
        &context(Some("caller")),
    )
    .await;
    assert_eq!(empty, "No prior session matches found.");

    let capped_tools = tools_with_cap(1);
    let capped = SessionSearchTool::new(capped_tools);
    let text = call(
        &capped,
        json!({"query": "PONG"}),
        &context(Some("session-gamma")),
    )
    .await;
    let text = text.as_str().expect("text");
    assert!(text.contains("Session search results (1):"));
    assert!(text.contains(
        "Result cap reached. Narrow the query or add filters to find additional matches."
    ));
}

fn tools_with_cap(max_search_results: u32) -> Arc<SessionQueryTools> {
    // Two sessions match the same token, so the cap has a second authorized
    // hit to stop on.
    let mut capped = SessionIndex::open(":memory:").expect("index opens");
    for id in ["session-alpha", "session-delta"] {
        capped
            .upsert(
                id,
                &artifact(
                    "text-turn/session.v1.jsonl",
                    id,
                    1_789_000_000_000,
                    Some(WORK),
                ),
                id,
                1,
            )
            .expect("indexes");
    }
    Arc::new(
        SessionQueryTools::new(
            Arc::new(Mutex::new(capped)),
            Arc::new(NoWorkspaces),
            Arc::new(NoMetadata),
        )
        .with_max_search_results(max_search_results),
    )
}

use dsh_session_query::tools::NoWorkspaces;

#[tokio::test]
async fn search_filters_by_sequence_and_rejects_unknown_filters() {
    let tools = tools(100);
    let tool = SessionSearchTool::new(tools);
    let bounded = call(
        &tool,
        json!({"query": "PONG", "event_seq_from": 0, "event_seq_to": 1}),
        &context(Some("session-gamma")),
    )
    .await;
    // The strongest alpha hit carries a sequence beyond the supplied bound, so
    // the page is empty rather than widened.
    assert_eq!(bounded, "No prior session matches found.");

    for (key, detail) in [
        ("event_time_from", "event time"),
        ("event_types", "event type"),
        ("event_surfaces", "event surface"),
    ] {
        let error = call_error(
            &tool,
            json!({"query": "PONG", key: []}),
            &context(Some("session-gamma")),
        )
        .await;
        assert_eq!(error.code, "SESSION_QUERY_UNSUPPORTED_FILTER");
        assert_eq!(
            error.message,
            format!(
                "this deployment cannot filter by {detail}: the session index stores no event {detail} metadata ({key})"
            )
        );
    }

    let error = call_error(&tool, json!({"query": "   "}), &context(None)).await;
    assert_eq!(error.code, "SESSION_QUERY_INVALID_QUERY");
    assert_eq!(
        error.message,
        "session-search query must contain non-whitespace text"
    );

    let error = call_error(
        &tool,
        json!({"query": "PONG", "created_at_from": "not-a-time"}),
        &context(None),
    )
    .await;
    assert_eq!(
        error.message,
        "session created_at_from range must be a valid ISO 8601 timestamp"
    );
}

#[test]
fn tool_schemas_are_inside_the_enforced_json_schema_subset() {
    let tools = tools(100);
    let definitions: Vec<Box<dyn Tool>> = vec![
        Box::new(ListWorkspaceTool::new(tools.clone())),
        Box::new(ListSessionTool::new(tools.clone())),
        Box::new(SessionSearchTool::new(tools)),
    ];
    for tool in definitions {
        dsh_tools::assert_supported_json_schema(&tool.parameters())
            .unwrap_or_else(|violations| panic!("{} parameters: {violations:?}", tool.name()));
        dsh_tools::assert_supported_json_schema(&tool.output_schema())
            .unwrap_or_else(|violations| panic!("{} output: {violations:?}", tool.name()));
    }
}
