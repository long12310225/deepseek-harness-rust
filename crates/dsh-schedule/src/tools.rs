//! Model-facing `schedule_create`, `schedule_list`, `schedule_view`, and
//! `schedule_edit` tools over the Host Schedule service.
//!
//! Ports `@deepseek-ai/dsh-tool-schedule`: the exact tool names, descriptions,
//! parameter and output schemas, the declared error codes, the caller rules
//! (no caller Agent is an internal failure; a delegated subagent is refused),
//! and the deterministic `JSON.stringify` result rendering.

use std::sync::Arc;

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Map, Value, json};

use crate::domain::{
    MAX_TITLE_LENGTH, MIN_EVERY_INTERVAL_SECONDS, ScheduleInputError, ScheduleTiming,
};
use crate::service::{
    CatalogEntry, CreateRequest, EditRequest, EditResult, ListRequest, ListResult, ScheduleError,
    SchedulePatch, ScheduleService, TargetRequest, ViewResult,
};
use crate::store::CreateSpec;

/// Shared management authorization rendered as a system-prompt section while a
/// management tool is visible.
pub const MANAGEMENT_AUTHORIZATION: &str = "Only create or modify scheduled tasks at the user's explicit request; prior explicit user authorization for the running scheduled task remains valid.";

/// The `schedule_create` description.
pub const CREATE_DESCRIPTION: &str = "Create a scheduled task. At each occurrence of rrule, prompt is delivered to the target session as a scheduled message from the user. The result includes the task id and the next occurrence as scheduledAt in UTC and scheduledAtLocal in the zone of rrule. After downtime, only the latest missed occurrence is delivered. Delivery can repeat after a crash.";

/// The `schedule_list` description.
pub const LIST_DESCRIPTION: &str = "List scheduled tasks, including tasks created from other sessions. Active tasks come first, ordered by scheduledAt.";

/// The `schedule_view` description.
pub const VIEW_DESCRIPTION: &str = "View one scheduled task by id.";

/// The `schedule_edit` description.
pub const EDIT_DESCRIPTION: &str = "Update, pause, resume, or delete one scheduled task by id. Deleting does not retract queued messages.";

/// The title parameter help.
#[must_use]
pub fn title_help() -> String {
    format!(
        "Task name of at most {MAX_TITLE_LENGTH} characters in the user's language: action plus object. \
         Omit timing, status, ids, and bracketed suffixes."
    )
}

/// The `rrule` parameter help; the supported RFC 5545 subset with its example.
pub const RRULE_HELP: &str = "Supported RFC 5545 subset: one DTSTART line, a newline, and one RRULE line. \
DTSTART ends in Z for UTC or carries TZID with an IANA time zone; \
a fixed offset such as UTC+5 is Etc/GMT-5, with the sign reversed. \
DTSTART must name an existing local time. A TZID rule keeps local clock time across daylight-saving changes; \
generated nonexistent local times are skipped, and repeated ones occur once, at the earlier instant. \
DTSTART may be in the past; delivery starts with the first occurrence after creation. \
A one-time delivery is RRULE:FREQ=DAILY;COUNT=1. \
No SECONDLY; BYSECOND takes one value. COUNT is at most 1000; use UNTIL for longer rules. \
MINUTELY and HOURLY accept no BY parts, so select clock times with DAILY or WEEKLY plus BYHOUR and BYMINUTE. \
BYMONTHDAY and ordinal BYDAY require MONTHLY or YEARLY; BYYEARDAY and BYWEEKNO require YEARLY. \
Ordinal BYDAY cannot combine with BYWEEKNO. Each FREQ period allows at most 10080 candidates before BYSETPOS, \
which accepts at most 31 values. \
UNTIL is a UTC instant ending in Z. \
Example: \"DTSTART;TZID=Asia/Singapore:20260901T080000\\nRRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1\"";

/// Target choices the model may name.
pub const TARGET_CHOICES: [&str; 3] = ["this_session", "new_once", "new"];

/// The `target` parameter description, naming the configured spacing of `new`
/// deliveries when it exceeds the one-minute spacing of every task.
#[must_use]
pub fn target_help(new_session_interval_seconds: u64) -> String {
    let spacing = if new_session_interval_seconds
        <= u64::try_from(MIN_EVERY_INTERVAL_SECONDS).unwrap_or(60)
    {
        String::new()
    } else if new_session_interval_seconds.is_multiple_of(60) {
        format!(
            ", at most once every {} minutes",
            new_session_interval_seconds / 60
        )
    } else {
        format!(", at most once every {new_session_interval_seconds} seconds")
    };
    "this_session delivers to this session; \
     new_once delivers to the same new session every time, opened at the first delivery; new opens a different \
     new session for every delivery"
        .to_owned()
        + &spacing
        + ". New sessions use this session's working directory and preset. \
           With this_session or new_once, a delivery waits until the previous one finishes, and only the latest occurrence \
           that passed meanwhile is delivered. \
           Use this_session for reminders and for follow-ups to this conversation; use new_once or new for independent work, \
           such as a recurring report, and whenever the user asks for a new conversation."
}

/// One dispatching caller's identity and Session context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleCaller {
    /// Session of the calling Agent.
    pub session_id: String,
    /// Runtime delegation depth of the calling Agent.
    pub delegation_depth: u32,
    /// Working directory captured for a created Session.
    pub cwd: Option<String>,
}

/// Resolve the dispatching caller from one tool context; `None` means no
/// calling Agent.
pub type CallerResolver = Arc<dyn Fn(&ToolContext) -> Option<ScheduleCaller> + Send + Sync>;

/// Read the composed Agent preset of the calling Session, when a roster exists.
pub type PresetProvider = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Stable error for failures not safe to expose.
#[must_use]
pub fn internal_error() -> Value {
    json!({"code": "internal_error", "message": "The schedule operation failed."})
}

fn subagent_error() -> Value {
    json!({
        "code": "subagent_session",
        "message": "A delegated subagent cannot use scheduled tasks."
    })
}

/// Caller errors every tool can return.
const CALLER_ERRORS: [&str; 2] = ["subagent_session", "internal_error"];

/// Errors of a new title, prompt, or recurrence.
const CREATE_ERRORS: [&str; 7] = [
    "invalid_prompt",
    "invalid_rule",
    "invalid_time_zone",
    "not_future",
    "frequency_too_high",
    "subagent_session",
    "internal_error",
];

/// Errors of an invalid page request.
const LIST_ERRORS: [&str; 3] = ["invalid_rule", "subagent_session", "internal_error"];

/// Errors of a changed field or an invalid field combination.
const EDIT_ERRORS: [&str; 8] = [
    "invalid_selector",
    "invalid_prompt",
    "invalid_rule",
    "invalid_time_zone",
    "not_future",
    "frequency_too_high",
    "subagent_session",
    "internal_error",
];

const CREATE_OUTPUT_SCHEMA_ERRORS: [&str; 7] = CREATE_ERRORS;

/// The shared tool state.
pub struct ScheduleTools {
    service: Arc<ScheduleService>,
    resolve_caller: CallerResolver,
    composed_preset: Option<PresetProvider>,
}

impl std::fmt::Debug for ScheduleTools {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScheduleTools")
            .finish_non_exhaustive()
    }
}

impl ScheduleTools {
    /// Build the shared tool state with the default caller resolver.
    #[must_use]
    pub fn new(service: Arc<ScheduleService>) -> Self {
        Self {
            service,
            resolve_caller: Arc::new(default_caller),
            composed_preset: None,
        }
    }

    /// Replace the caller resolver with the deployment's Agent lookup.
    #[must_use]
    pub fn with_caller_resolver(mut self, resolver: CallerResolver) -> Self {
        self.resolve_caller = resolver;
        self
    }

    /// Install the composed-preset reader used by `new` targets.
    #[must_use]
    pub fn with_preset_provider(mut self, provider: PresetProvider) -> Self {
        self.composed_preset = Some(provider);
        self
    }

    /// The service the tools act through.
    #[must_use]
    pub fn service(&self) -> &Arc<ScheduleService> {
        &self.service
    }

    fn caller(&self, context: &ToolContext) -> Result<ScheduleCaller, Value> {
        let Some(caller) = (self.resolve_caller)(context) else {
            return Err(internal_error());
        };
        if caller.delegation_depth > 0 {
            return Err(subagent_error());
        }
        Ok(caller)
    }

    fn create_spec(&self, caller: &ScheduleCaller, target: &str) -> CreateSpec {
        if target == "this_session" {
            return CreateSpec::default();
        }
        CreateSpec {
            cwd: caller.cwd.clone(),
            agent_preset: self
                .composed_preset
                .as_ref()
                .and_then(|provider| provider()),
        }
    }

    fn target_request(
        &self,
        caller: &ScheduleCaller,
        target: &str,
    ) -> Result<TargetRequest, ToolError> {
        match target {
            "this_session" => Ok(TargetRequest::Session {
                session_id: caller.session_id.clone(),
            }),
            "new_once" => Ok(TargetRequest::NewOnce {
                create: self.create_spec(caller, target),
            }),
            "new" => Ok(TargetRequest::New {
                create: self.create_spec(caller, target),
            }),
            other => Err(ToolError::new(
                "INVALID_ARGUMENTS",
                format!(
                    "target must be one of {} (got {other:?})",
                    TARGET_CHOICES.join(", ")
                ),
            )),
        }
    }
}

fn default_caller(context: &ToolContext) -> Option<ScheduleCaller> {
    let session_id = context.session_id.clone()?;
    Some(ScheduleCaller {
        session_id,
        delegation_depth: 0,
        cwd: Some(context.working_dir.to_string_lossy().into_owned()),
    })
}

fn declared_error(value: Value, codes: &[&str]) -> Value {
    match value.get("code").and_then(Value::as_str) {
        Some(code) if codes.contains(&code) => value,
        _ => internal_error(),
    }
}

fn input_error(error: &ScheduleInputError, codes: &[&str]) -> Value {
    declared_error(crate::service::error_value(error), codes)
}

fn service_failure(error: &ScheduleError, codes: &[&str]) -> Value {
    match error {
        ScheduleError::Input(input) => input_error(input, codes),
        ScheduleError::Storage(_) | ScheduleError::Closed(_) => internal_error(),
    }
}

fn text_content(value: &Value) -> Vec<Value> {
    vec![json!({
        "type": "text",
        "text": serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()),
    })]
}

fn output(value: Value) -> Result<ToolOutput, ToolError> {
    let content = text_content(&value);
    Ok(ToolOutput::new(value, content))
}

fn string_argument<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", format!("{key} must be a string")))
}

fn optional_string(arguments: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ToolError::new(
            "INVALID_ARGUMENTS",
            format!("{key} must be a string"),
        )),
    }
}

fn optional_bool(arguments: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(ToolError::new(
            "INVALID_ARGUMENTS",
            format!("{key} must be a boolean"),
        )),
    }
}

fn optional_integer(arguments: &Value, key: &str) -> Result<Option<i64>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number.as_i64().map(Some).ok_or_else(|| {
            ToolError::new("INVALID_ARGUMENTS", format!("{key} must be an integer"))
        }),
        Some(_) => Err(ToolError::new(
            "INVALID_ARGUMENTS",
            format!("{key} must be an integer"),
        )),
    }
}

/// The `schedule_create` tool.
pub struct ScheduleCreateTool {
    tools: Arc<ScheduleTools>,
    description: String,
    parameters: Value,
}

impl ScheduleCreateTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<ScheduleTools>) -> Self {
        let parameters = create_parameters(&target_help(tools.service.delivery_limits()));
        Self {
            tools,
            description: CREATE_DESCRIPTION.to_owned(),
            parameters,
        }
    }
}

#[async_trait::async_trait]
impl Tool for ScheduleCreateTool {
    fn name(&self) -> &str {
        "schedule_create"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        self.parameters.clone()
    }

    fn output_schema(&self) -> Value {
        create_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = match self.tools.caller(context) {
            Ok(caller) => caller,
            Err(value) => return output(value),
        };
        let title = string_argument(arguments, "title")?;
        let prompt = string_argument(arguments, "prompt")?;
        let rrule = string_argument(arguments, "rrule")?;
        let target = string_argument(arguments, "target")?;
        let target_request = self.tools.target_request(&caller, target)?;
        let request = CreateRequest {
            title: title.to_owned(),
            prompt: prompt.to_owned(),
            timing: ScheduleTiming::RRule {
                rrule: rrule.to_owned(),
            },
            target: Some(target_request),
        };
        let now = self.tools.service.now();
        match self
            .tools
            .service
            .create(&request, Some(&caller.session_id), now)
        {
            Ok(entry) => output(entry.to_model_value()),
            Err(error) => output(service_failure(&error, &CREATE_ERRORS)),
        }
    }
}

/// The `schedule_list` tool.
pub struct ScheduleListTool {
    tools: Arc<ScheduleTools>,
    description: String,
}

impl ScheduleListTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<ScheduleTools>) -> Self {
        Self {
            tools,
            description: LIST_DESCRIPTION.to_owned(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for ScheduleListTool {
    fn name(&self) -> &str {
        "schedule_list"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        list_parameters()
    }

    fn output_schema(&self) -> Value {
        list_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = match self.tools.caller(context) {
            Ok(caller) => caller,
            Err(value) => return output(value),
        };
        let request = ListRequest {
            active: optional_bool(arguments, "active")?,
            limit: optional_integer(arguments, "limit")?,
            offset: optional_integer(arguments, "offset")?,
        };
        let _ = caller;
        match self.tools.service.list(&request) {
            Ok(page) => output(list_value(&page)),
            Err(error) => output(service_failure(&error, &LIST_ERRORS)),
        }
    }
}

/// The `schedule_view` tool.
pub struct ScheduleViewTool {
    tools: Arc<ScheduleTools>,
    description: String,
}

impl ScheduleViewTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<ScheduleTools>) -> Self {
        Self {
            tools,
            description: VIEW_DESCRIPTION.to_owned(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for ScheduleViewTool {
    fn name(&self) -> &str {
        "schedule_view"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        view_parameters()
    }

    fn output_schema(&self) -> Value {
        view_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if let Err(value) = self.tools.caller(context) {
            return output(value);
        }
        let id = string_argument(arguments, "id")?;
        match self.tools.service.view(id) {
            Ok(ViewResult::Task(entry)) => output(entry.to_model_value()),
            Ok(ViewResult::NotFound { id }) => {
                output(json!({"id": id, "code": "schedule_not_found"}))
            }
            Err(error) => output(service_failure(&error, &CALLER_ERRORS)),
        }
    }
}

/// The `schedule_edit` tool.
pub struct ScheduleEditTool {
    tools: Arc<ScheduleTools>,
    description: String,
}

impl ScheduleEditTool {
    /// Build the tool over one shared surface.
    #[must_use]
    pub fn new(tools: Arc<ScheduleTools>) -> Self {
        Self {
            tools,
            description: EDIT_DESCRIPTION.to_owned(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for ScheduleEditTool {
    fn name(&self) -> &str {
        "schedule_edit"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        edit_parameters()
    }

    fn output_schema(&self) -> Value {
        edit_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let caller = match self.tools.caller(context) {
            Ok(caller) => caller,
            Err(value) => return output(value),
        };
        let id = string_argument(arguments, "id")?.to_owned();
        let action = string_argument(arguments, "action")?;
        let expected_updated_at = optional_string(arguments, "expectedUpdatedAt")?;
        let request = match action {
            "delete" => {
                if arguments.get("title").is_some()
                    || arguments.get("prompt").is_some()
                    || arguments.get("rrule").is_some()
                    || arguments.get("target").is_some()
                    || arguments.get("active").is_some()
                {
                    return output(crate::service::error_value(&ScheduleInputError::new(
                        "invalid_selector",
                        "delete accepts only id, action, and expectedUpdatedAt.",
                    )));
                }
                EditRequest::Delete {
                    id,
                    expected_updated_at,
                }
            }
            "update" => {
                let title = optional_string(arguments, "title")?;
                let prompt = optional_string(arguments, "prompt")?;
                let rrule = optional_string(arguments, "rrule")?;
                let active = optional_bool(arguments, "active")?;
                let target = match optional_string(arguments, "target")? {
                    Some(target) => Some(self.tools.target_request(&caller, &target)?),
                    None => None,
                };
                let patch = SchedulePatch {
                    title,
                    prompt,
                    timing: rrule.map(|rrule| ScheduleTiming::RRule { rrule }),
                    target,
                    active,
                };
                if patch.is_empty() {
                    return output(crate::service::error_value(&ScheduleInputError::new(
                        "invalid_selector",
                        "update requires at least one of title, prompt, rrule, target, or active.",
                    )));
                }
                EditRequest::Update {
                    id,
                    patch,
                    expected_updated_at,
                }
            }
            other => {
                return Err(ToolError::new(
                    "INVALID_ARGUMENTS",
                    format!("action must be update or delete (got {other:?})"),
                ));
            }
        };
        let now = self.tools.service.now();
        match self
            .tools
            .service
            .edit(&request, Some(&caller.session_id), now)
        {
            Ok(EditResult::Task(entry)) => output(entry.to_model_value()),
            Ok(EditResult::Deleted { id }) => output(json!({"id": id, "deleted": true})),
            Ok(EditResult::NotFound { id }) => {
                output(json!({"id": id, "code": "schedule_not_found"}))
            }
            Ok(EditResult::Conflict { id }) => {
                output(json!({"id": id, "code": "schedule_conflict"}))
            }
            Err(error) => output(service_failure(&error, &EDIT_ERRORS)),
        }
    }
}

fn list_value(page: &ListResult) -> Value {
    let mut object = Map::new();
    object.insert(
        "items".to_owned(),
        Value::Array(
            page.items
                .iter()
                .map(CatalogEntry::to_model_value)
                .collect(),
        ),
    );
    object.insert("shown".to_owned(), json!(page.shown));
    object.insert("total".to_owned(), json!(page.total));
    object.insert("limit".to_owned(), json!(page.limit));
    object.insert("offset".to_owned(), json!(page.offset));
    Value::Object(object)
}

fn session_create_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "cwd": {"type": "string"},
            "agentPreset": {"type": "string"}
        }
    })
}

fn target_schema() -> Value {
    json!({"oneOf": [
        {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "kind": {"type": "string", "const": "session"},
                "sessionId": {"type": "string"}
            },
            "required": ["kind", "sessionId"]
        },
        {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "kind": {"type": "string", "const": "new_once"},
                "sessionId": {"type": "string"},
                "create": session_create_schema()
            },
            "required": ["kind", "sessionId", "create"]
        },
        {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "kind": {"type": "string", "const": "new"},
                "create": session_create_schema()
            },
            "required": ["kind", "create"]
        }
    ]})
}

fn delivery_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "scheduledAt": {"type": "string"},
            "deliveredAt": {"type": "string"},
            "targetSessionId": {"type": "string"}
        },
        "required": ["scheduledAt", "deliveredAt", "targetSessionId"]
    })
}

fn session_status_schema() -> Value {
    json!({"oneOf": [
        {
            "type": "object",
            "additionalProperties": false,
            "properties": {"kind": {"type": "string", "const": "running"}},
            "required": ["kind"]
        }
    ]})
}

fn task_properties() -> Map<String, Value> {
    let mut properties = Map::new();
    properties.insert("id".to_owned(), json!({"type": "string"}));
    properties.insert("title".to_owned(), json!({"type": "string"}));
    properties.insert("prompt".to_owned(), json!({"type": "string"}));
    properties.insert("scheduledAt".to_owned(), json!({"type": "string"}));
    properties.insert("scheduledAtLocal".to_owned(), json!({"type": "string"}));
    properties.insert("target".to_owned(), target_schema());
    properties.insert(
        "status".to_owned(),
        json!({"type": "string", "enum": ["active", "paused", "ended"]}),
    );
    properties.insert("updatedAt".to_owned(), json!({"type": "string"}));
    properties.insert("lastDelivery".to_owned(), delivery_schema());
    properties
}

const TASK_REQUIRED: [&str; 7] = [
    "id",
    "title",
    "prompt",
    "scheduledAt",
    "scheduledAtLocal",
    "target",
    "status",
];

fn task_branch(extra: Map<String, Value>, extra_required: &[&str]) -> Value {
    let mut properties = task_properties();
    for (key, value) in extra {
        properties.insert(key, value);
    }
    let mut required: Vec<&str> = TASK_REQUIRED.to_vec();
    required.extend_from_slice(extra_required);
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
        "required": required
    })
}

fn kind_const(kind: &str) -> Map<String, Value> {
    let mut extra = Map::new();
    extra.insert("kind".to_owned(), json!({"type": "string", "const": kind}));
    extra
}

fn task_schema() -> Value {
    let mut branches = Vec::new();
    {
        let mut extra = kind_const("rrule");
        extra.insert("rrule".to_owned(), json!({"type": "string"}));
        branches.push(task_branch(extra, &["kind", "rrule"]));
    }
    {
        let mut extra = kind_const("cron");
        extra.insert("expression".to_owned(), json!({"type": "string"}));
        extra.insert("timeZone".to_owned(), json!({"type": "string"}));
        branches.push(task_branch(extra, &["kind", "expression", "timeZone"]));
    }
    {
        let mut extra = kind_const("every");
        extra.insert("everySeconds".to_owned(), json!({"type": "integer"}));
        branches.push(task_branch(extra, &["kind", "everySeconds"]));
    }
    {
        let mut extra = kind_const("after");
        extra.insert("afterSeconds".to_owned(), json!({"type": "integer"}));
        branches.push(task_branch(extra, &["kind", "afterSeconds"]));
    }
    branches.push(task_branch(kind_const("at"), &["kind"]));
    {
        let mut extra = kind_const("daily");
        extra.insert("time".to_owned(), json!({"type": "string"}));
        extra.insert("timeZone".to_owned(), json!({"type": "string"}));
        branches.push(task_branch(extra, &["kind", "time", "timeZone"]));
    }
    {
        let mut extra = kind_const("weekly");
        extra.insert("time".to_owned(), json!({"type": "string"}));
        extra.insert("timeZone".to_owned(), json!({"type": "string"}));
        extra.insert(
            "weekdays".to_owned(),
            json!({"type": "array", "items": {"type": "integer"}}),
        );
        branches.push(task_branch(
            extra,
            &["kind", "time", "timeZone", "weekdays"],
        ));
    }
    Value::Array(branches)
        .as_array()
        .map(|branches| json!({"oneOf": branches}))
        .unwrap_or(Value::Null)
}

fn error_schema(codes: &[&str]) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "code": {"type": "string", "enum": codes},
            "message": {"type": "string"}
        },
        "required": ["code", "message"]
    })
}

fn list_page_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "items": {"type": "array", "items": task_schema()},
            "shown": {"type": "integer"},
            "total": {"type": "integer"},
            "limit": {"type": "integer"},
            "offset": {"type": "integer"}
        },
        "required": ["items", "shown", "total", "limit", "offset"]
    })
}

fn code_marker_schema(code: &str) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "id": {"type": "string"},
            "code": {"type": "string", "const": code}
        },
        "required": ["id", "code"]
    })
}

fn create_output_schema() -> Value {
    json!({"oneOf": [task_schema(), error_schema(&CREATE_OUTPUT_SCHEMA_ERRORS)]})
}

fn list_output_schema() -> Value {
    json!({"oneOf": [list_page_schema(), error_schema(&LIST_ERRORS)]})
}

fn view_output_schema() -> Value {
    json!({"oneOf": [
        task_schema(),
        code_marker_schema("schedule_not_found"),
        error_schema(&CALLER_ERRORS)
    ]})
}

fn edit_output_schema() -> Value {
    json!({"oneOf": [
        task_schema(),
        {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "id": {"type": "string"},
                "deleted": {"type": "boolean", "const": true}
            },
            "required": ["id", "deleted"]
        },
        code_marker_schema("schedule_not_found"),
        code_marker_schema("schedule_conflict"),
        error_schema(&EDIT_ERRORS)
    ]})
}

fn parameter_root(properties: Map<String, Value>, required: &[&str]) -> Value {
    let mut root = Map::new();
    root.insert("type".to_owned(), Value::String("object".to_owned()));
    root.insert("properties".to_owned(), Value::Object(properties));
    if !required.is_empty() {
        root.insert(
            "required".to_owned(),
            Value::Array(
                required
                    .iter()
                    .map(|name| Value::String((*name).to_owned()))
                    .collect(),
            ),
        );
    }
    Value::Object(root)
}

fn create_parameters(target_description: &str) -> Value {
    let mut properties = Map::new();
    properties.insert(
        "title".to_owned(),
        json!({"type": "string", "description": title_help()}),
    );
    properties.insert(
        "prompt".to_owned(),
        json!({"type": "string", "description": "Instruction delivered at each occurrence."}),
    );
    properties.insert(
        "rrule".to_owned(),
        json!({"type": "string", "description": RRULE_HELP}),
    );
    properties.insert(
        "target".to_owned(),
        json!({
            "type": "string",
            "enum": TARGET_CHOICES,
            "description": target_description
        }),
    );
    parameter_root(properties, &["title", "prompt", "rrule", "target"])
}

fn list_parameters() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "active".to_owned(),
        json!({
            "type": "boolean",
            "description": "true for active tasks only; false for paused and ended tasks only; omitted for all tasks."
        }),
    );
    properties.insert(
        "limit".to_owned(),
        json!({
            "type": "integer",
            "description": format!("Page size from 1 to {}; defaults to {}.", crate::service::MAX_LIST_LIMIT, crate::service::DEFAULT_LIST_LIMIT)
        }),
    );
    properties.insert(
        "offset".to_owned(),
        json!({"type": "integer", "description": "Number of tasks to skip; defaults to 0."}),
    );
    parameter_root(properties, &[])
}

fn view_parameters() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "id".to_owned(),
        json!({"type": "string", "description": "Task id."}),
    );
    parameter_root(properties, &["id"])
}

fn edit_parameters() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "id".to_owned(),
        json!({"type": "string", "description": "Task id."}),
    );
    properties.insert(
        "action".to_owned(),
        json!({
            "type": "string",
            "enum": ["update", "delete"],
            "description": "update applies the provided fields, at least one; delete removes the task."
        }),
    );
    properties.insert(
        "title".to_owned(),
        json!({"type": "string", "description": title_help()}),
    );
    properties.insert(
        "prompt".to_owned(),
        json!({"type": "string", "description": "New instruction delivered at each occurrence."}),
    );
    properties.insert(
        "rrule".to_owned(),
        json!({"type": "string", "description": "New recurrence in the schedule_create rrule format."}),
    );
    properties.insert(
        "target".to_owned(),
        json!({
            "type": "string",
            "enum": TARGET_CHOICES,
            "description": "Omit to retain the destination and its creation settings. \
                Providing target replaces them; new_once reserves a different Session. New targets capture this Session's \
                working directory and preset. Choices are the same as schedule_create."
        }),
    );
    properties.insert(
        "active".to_owned(),
        json!({
            "type": "boolean",
            "description": "false pauses the task; true resumes only if its timing has a future occurrence. \
                Otherwise provide a new rrule."
        }),
    );
    properties.insert(
        "expectedUpdatedAt".to_owned(),
        json!({
            "type": "string",
            "description": "updatedAt from the latest result that returned this task; \
                if the task changed after that result, the result is schedule_conflict and nothing changes."
        }),
    );
    parameter_root(properties, &["id", "action"])
}

/// The unused session-status shape helper keeps the schema module honest about
/// the shapes it does not emit.
#[allow(dead_code)]
fn unused_status() -> Value {
    session_status_schema()
}
