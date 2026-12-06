//! The `schedule` Remote namespace over the `dsh-schedule` domain service.
//!
//! Ports the management half of `packages/schedule/schedule`: catalog, create,
//! list, view, edit, deleteInactive, and deliveryLimits. Manual `run` and
//! delivery `history` need the delivery executor, which this host does not
//! compose yet (D-149).

use std::sync::Arc;

use serde_json::{Map, Value, json};

use dsh_schedule::{
    CatalogEntry, CreateRequest, EditRequest, EditResult, ListRequest, ScheduleError,
    ScheduleInputError, SchedulePatch, ScheduleService, ScheduleTiming, TargetRequest, ViewResult,
};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `schedule` methods this host implements.
pub const SCHEDULE_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "schedule/catalog",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/create",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/deleteInactive",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/deliveryLimits",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/edit",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/history",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/list",
        parameters: &["request"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/run",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "schedule/view",
        parameters: &["request"],
        required: &["request"],
        stream: false,
    },
];

fn input_failure(error: &ScheduleInputError) -> RpcFailure {
    RpcFailure::new(
        "schedule/input-invalid",
        error.message.clone(),
        json!({ "code": error.code }),
    )
}

fn schedule_failure(error: ScheduleError) -> RpcFailure {
    match error {
        ScheduleError::Input(error) => input_failure(&error),
        ScheduleError::Storage(message) | ScheduleError::Closed(message) => {
            RpcFailure::new("gateway/internal", message, json!({}))
        }
    }
}

fn catalog_value(entry: &CatalogEntry) -> Value {
    entry.to_catalog_value()
}

fn parse_create_spec(value: Option<&Value>) -> Result<dsh_schedule::CreateSpec, RpcFailure> {
    let Some(object) = value.and_then(Value::as_object) else {
        return Ok(dsh_schedule::CreateSpec::default());
    };
    Ok(dsh_schedule::CreateSpec {
        cwd: object.get("cwd").and_then(Value::as_str).map(str::to_owned),
        agent_preset: object
            .get("agentPreset")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn parse_target(value: Option<&Value>) -> Result<TargetRequest, RpcFailure> {
    let Some(object) = value.and_then(Value::as_object) else {
        return Ok(TargetRequest::default());
    };
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("new_once");
    match kind {
        "session" => {
            let session_id = object
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RpcFailure::gateway(
                        "gateway/arguments-invalid",
                        "schedule",
                        "target.sessionId must be a string",
                    )
                })?;
            Ok(TargetRequest::Session {
                session_id: session_id.to_owned(),
            })
        }
        "new_once" => Ok(TargetRequest::NewOnce {
            create: parse_create_spec(object.get("create"))?,
        }),
        "new" => Ok(TargetRequest::New {
            create: parse_create_spec(object.get("create"))?,
        }),
        other => Err(RpcFailure::gateway(
            "gateway/arguments-invalid",
            "schedule",
            &format!("unknown schedule target kind {other:?}"),
        )),
    }
}

fn timing_of(request: &Map<String, Value>) -> Result<ScheduleTiming, RpcFailure> {
    let timing = request.get("timing").ok_or_else(|| {
        RpcFailure::gateway(
            "gateway/arguments-invalid",
            "schedule",
            "request.timing is required",
        )
    })?;
    ScheduleTiming::from_value(timing).map_err(|error| input_failure(&error))
}

fn optional_bool(request: &Map<String, Value>, field: &str) -> Option<bool> {
    request.get(field).and_then(Value::as_bool)
}

fn optional_i64(request: &Map<String, Value>, field: &str) -> Option<i64> {
    request.get(field).and_then(Value::as_i64)
}

/// The `schedule` namespace over one host service.
#[derive(Clone, Default)]
pub struct ScheduleApi {
    service: Option<Arc<ScheduleService>>,
    runtime: Option<Arc<dsh_schedule::ScheduleRuntime>>,
}

impl std::fmt::Debug for ScheduleApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScheduleApi")
            .field("composed", &self.service.is_some())
            .field("delivery", &self.runtime.is_some())
            .finish()
    }
}

impl ScheduleApi {
    /// The namespace without a schedule service.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one host service.
    #[must_use]
    pub fn new(service: Arc<ScheduleService>) -> Self {
        Self {
            service: Some(service),
            runtime: None,
        }
    }

    /// Mount the delivery runtime that serves `run` and `history`.
    #[must_use]
    pub fn with_runtime(mut self, runtime: Arc<dsh_schedule::ScheduleRuntime>) -> Self {
        self.runtime = Some(runtime);
        self
    }

    fn service(&self, endpoint: &str) -> Result<&Arc<ScheduleService>, RpcFailure> {
        self.service.as_ref().ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            )
        })
    }

    /// Dispatch one `schedule` endpoint.
    ///
    /// # Errors
    ///
    /// Argument, validation, storage, or unavailable-delivery failures.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        let service = self.service(endpoint)?;
        match endpoint {
            "schedule/deliveryLimits" => Ok(json!({
                "newSessionIntervalSeconds": service.delivery_limits(),
            })),
            "schedule/catalog" => Ok(Value::Array(
                service.catalog().iter().map(catalog_value).collect(),
            )),
            "schedule/create" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request must be an object",
                        )
                    })?;
                let title = request
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let prompt = request
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let timing = timing_of(request)?;
                let target = parse_target(request.get("target"))?;
                let created = service
                    .create(
                        &CreateRequest {
                            title: title.to_owned(),
                            prompt: prompt.to_owned(),
                            timing,
                            target: Some(target),
                        },
                        None,
                        service.now(),
                    )
                    .map_err(schedule_failure)?;
                Ok(catalog_value(&created))
            }
            "schedule/list" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let result = service
                    .list(&ListRequest {
                        active: optional_bool(&request, "active"),
                        limit: optional_i64(&request, "limit"),
                        offset: optional_i64(&request, "offset"),
                    })
                    .map_err(schedule_failure)?;
                Ok(json!({
                    "items": result.items.iter().map(catalog_value).collect::<Vec<_>>(),
                    "shown": result.shown,
                    "total": result.total,
                    "limit": result.limit,
                    "offset": result.offset,
                }))
            }
            "schedule/view" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request must be an object",
                        )
                    })?;
                let id = request
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match service.view(id).map_err(schedule_failure)? {
                    ViewResult::Task(entry) => Ok(catalog_value(&entry)),
                    ViewResult::NotFound { id } => {
                        Ok(json!({ "id": id, "code": "schedule_not_found" }))
                    }
                }
            }
            "schedule/edit" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request must be an object",
                        )
                    })?;
                let id = request
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let expected = request
                    .get("expectedUpdatedAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let action = request
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("update");
                let edit = if action == "delete" {
                    EditRequest::Delete {
                        id,
                        expected_updated_at: expected,
                    }
                } else {
                    let patch =
                        request
                            .get("patch")
                            .and_then(Value::as_object)
                            .ok_or_else(|| {
                                RpcFailure::gateway(
                                    "gateway/arguments-invalid",
                                    endpoint,
                                    "request.patch is required",
                                )
                            })?;
                    EditRequest::Update {
                        id,
                        patch: SchedulePatch {
                            title: patch
                                .get("title")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            prompt: patch
                                .get("prompt")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            timing: patch
                                .get("timing")
                                .map(ScheduleTiming::from_value)
                                .transpose()
                                .map_err(|error| input_failure(&error))?,
                            target: patch
                                .get("target")
                                .map(|target| parse_target(Some(target)))
                                .transpose()?,
                            active: patch.get("active").and_then(Value::as_bool),
                        },
                        expected_updated_at: expected,
                    }
                };
                match service
                    .edit(&edit, None, service.now())
                    .map_err(schedule_failure)?
                {
                    EditResult::Task(entry) => Ok(catalog_value(&entry)),
                    EditResult::Deleted { id } => Ok(json!({ "id": id, "deleted": true })),
                    EditResult::NotFound { id } => {
                        Ok(json!({ "id": id, "code": "schedule_not_found" }))
                    }
                    EditResult::Conflict { id } => {
                        Ok(json!({ "id": id, "code": "schedule_conflict" }))
                    }
                }
            }
            "schedule/deleteInactive" => {
                let deleted = service.delete_inactive().map_err(schedule_failure)?;
                Ok(json!({ "deleted": deleted }))
            }
            "schedule/history" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request must be an object",
                        )
                    })?;
                let id = request
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let limit = match request.get("limit").and_then(Value::as_i64) {
                    Some(limit) if (1..=100).contains(&limit) => limit as usize,
                    _ => {
                        return Err(input_failure(&ScheduleInputError::new(
                            "invalid_rule",
                            "Delivery history limit must be a safe integer from 1 through 100.",
                        )));
                    }
                };
                let before = request.get("before").and_then(Value::as_str);
                self.service(endpoint)?
                    .history(id, limit, before)
                    .map_err(schedule_failure)
            }
            "schedule/run" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request must be an object",
                        )
                    })?;
                let id = request
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request.id must be a string",
                        )
                    })?
                    .to_owned();
                let runtime = self.runtime.as_ref().ok_or_else(|| {
                    RpcFailure::new(
                        "gateway/bad-request",
                        "schedule delivery execution is unavailable: no delivery executor is composed",
                        json!({ "endpoint": endpoint }),
                    )
                })?;
                match runtime.run_now(&id).map_err(schedule_failure)? {
                    Some(entry) => Ok(catalog_value(&entry)),
                    None => Ok(json!({ "id": id, "code": "schedule_not_found" })),
                }
            }
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_schedule::{MemoryStore, ScheduleService};

    struct AllowTargets;

    impl dsh_schedule::TargetSessions for AllowTargets {
        fn session(&self, _session_id: &str) -> Option<dsh_schedule::TargetSession> {
            Some(dsh_schedule::TargetSession {
                delegation_depth: 0,
            })
        }

        fn creation_available(&self) -> bool {
            true
        }
    }

    fn service() -> Arc<ScheduleService> {
        Arc::new(
            ScheduleService::open(Arc::new(MemoryStore::new()), Arc::new(AllowTargets))
                .expect("service"),
        )
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn creates_lists_views_and_edits_tasks() {
        let api = ScheduleApi::new(service());
        let created = api
            .call(
                "schedule/create",
                &args(json!({ "request": {
                    "title": "daily check",
                    "prompt": "run the checks",
                    "timing": { "kind": "every", "every_seconds": 3600 },
                    "target": { "kind": "new" },
                } })),
            )
            .expect("create");
        let id = created["id"].as_str().expect("id").to_owned();
        assert_eq!(created["title"], "daily check");
        assert_eq!(created["status"], "active");

        let catalog = api.call("schedule/catalog", &Map::new()).expect("catalog");
        assert_eq!(catalog.as_array().expect("array").len(), 1);
        let list = api
            .call(
                "schedule/list",
                &args(json!({ "request": { "limit": 10 } })),
            )
            .expect("list");
        assert_eq!(list["total"], 1);
        let view = api
            .call("schedule/view", &args(json!({ "request": { "id": id } })))
            .expect("view");
        assert_eq!(view["prompt"], "run the checks");

        let edited = api
            .call(
                "schedule/edit",
                &args(json!({ "request": {
                    "id": id,
                    "action": "update",
                    "patch": { "title": "renamed" },
                } })),
            )
            .expect("edit");
        assert_eq!(edited["title"], "renamed");

        let deleted = api
            .call(
                "schedule/edit",
                &args(json!({ "request": { "id": id, "action": "delete" } })),
            )
            .expect("delete");
        assert_eq!(deleted["deleted"], true);
        let missing = api
            .call(
                "schedule/view",
                &args(json!({ "request": { "id": "nope" } })),
            )
            .expect("missing");
        assert_eq!(missing["code"], "schedule_not_found");
    }

    #[test]
    fn delivery_limits_and_unavailable_delivery() {
        let api = ScheduleApi::new(service());
        assert_eq!(
            api.call("schedule/deliveryLimits", &Map::new())
                .expect("limits"),
            json!({ "newSessionIntervalSeconds": 60 })
        );
        let run = api
            .call("schedule/run", &args(json!({ "request": { "id": "x" } })))
            .expect_err("unavailable");
        assert_eq!(run.code, "gateway/bad-request");
        let unmounted = ScheduleApi::unavailable();
        let error = unmounted
            .call("schedule/catalog", &Map::new())
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }

    struct RecordingSink;

    impl dsh_schedule::ScheduleSink for RecordingSink {
        fn deliver(
            &self,
            _target: &dsh_schedule::ScheduleTarget,
            _text: &str,
        ) -> Result<dsh_schedule::DeliveredMessage, String> {
            Ok(dsh_schedule::DeliveredMessage {
                session_id: "session-1".to_owned(),
                message_id: "message-1".to_owned(),
            })
        }
    }

    #[test]
    fn run_and_history_use_the_delivery_runtime() {
        let service = service();
        let runtime = Arc::new(dsh_schedule::ScheduleRuntime::new(
            Arc::clone(&service),
            Arc::new(RecordingSink),
        ));
        let api = ScheduleApi::new(service).with_runtime(runtime);
        let created = api
            .call(
                "schedule/create",
                &args(json!({ "request": {
                    "title": "check",
                    "prompt": "run the checks",
                    "timing": { "kind": "every", "every_seconds": 3600 },
                    "target": { "kind": "new_once" },
                } })),
            )
            .expect("create");
        let id = created["id"].as_str().expect("id").to_owned();
        let run = api
            .call("schedule/run", &args(json!({ "request": { "id": id } })))
            .expect("run");
        assert_eq!(run["id"], created["id"]);
        let history = api
            .call(
                "schedule/history",
                &args(json!({ "request": { "id": id, "limit": 10 } })),
            )
            .expect("history");
        assert_eq!(history["records"].as_array().expect("records").len(), 1);
        assert_eq!(history["records"][0]["prompt"], "run the checks");
        let invalid = api
            .call(
                "schedule/history",
                &args(json!({ "request": { "id": id, "limit": 0 } })),
            )
            .expect_err("invalid limit");
        assert_eq!(invalid.code, "schedule/input-invalid");
    }
}
