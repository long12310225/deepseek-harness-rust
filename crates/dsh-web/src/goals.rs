//! The `goals` Remote namespace.
//!
//! Ports the durable goal lifecycle of `packages/goal/goal` on top of the
//! `dsh-goal` domain: `goal/change`/`goal/clear` Session events folded with
//! `dsh_goal::fold_goal`, compare-and-set revisions, phases, and the
//! process-local activation derived from the durable phase (D-148).

use serde_json::{Map, Value, json};

use dsh_goal::{
    FoldedGoal, GoalPhase, GoalRef, GoalSnapshot, GoalSnapshotChange, GoalSnapshotOperation,
};

use crate::rpc::{MethodSpec, RpcFailure};
use crate::sessions::SessionSource;

/// The `goals` methods this host implements.
pub const GOALS_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "goals/get",
        parameters: &["agentId"],
        required: &["agentId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "goals/create",
        parameters: &["agentId", "request"],
        required: &["agentId", "request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "goals/edit",
        parameters: &["agentId", "ref", "request"],
        required: &["agentId", "ref", "request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "goals/pause",
        parameters: &["agentId", "ref"],
        required: &["agentId", "ref"],
        stream: false,
    },
    MethodSpec {
        endpoint: "goals/resume",
        parameters: &["agentId", "ref"],
        required: &["agentId", "ref"],
        stream: false,
    },
    MethodSpec {
        endpoint: "goals/complete",
        parameters: &["agentId", "ref"],
        required: &["agentId", "ref"],
        stream: false,
    },
    MethodSpec {
        endpoint: "goals/clear",
        parameters: &["agentId", "ref"],
        required: &["agentId", "ref"],
        stream: false,
    },
];

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

fn goal_not_found() -> RpcFailure {
    RpcFailure::new("goal/not-found", "no current goal exists", json!({}))
}

fn stale_revision() -> RpcFailure {
    RpcFailure::new(
        "goal/stale-revision",
        "the goal ref does not match the current revision",
        json!({}),
    )
}

fn invalid_transition(phase: &str, operation: &str) -> RpcFailure {
    RpcFailure::new(
        "goal/invalid-transition",
        format!("cannot {operation} a goal in phase \"{phase}\""),
        json!({ "phase": phase }),
    )
}

fn fold(sessions: &dyn SessionSource, agent_id: &str) -> Result<FoldedGoal, RpcFailure> {
    let artifact = sessions.artifact(agent_id).map_err(|_| goal_not_found())?;
    dsh_goal::fold_goal(&artifact.events).map_err(|error| {
        RpcFailure::new(
            "gateway/internal",
            format!("goal replay failed: {error:?}"),
            json!({}),
        )
    })
}

fn view(fold: &FoldedGoal, created_at: u64, updated_at: u64) -> Option<Value> {
    let goal = fold.goal.as_ref()?;
    let mut value = goal.to_value();
    value["roundsStarted"] = json!(fold.rounds_started);
    value["createdAt"] = json!(fold.created_at.unwrap_or(created_at));
    value["updatedAt"] = json!(fold.updated_at.unwrap_or(updated_at));
    value["activation"] = json!(if goal.phase == GoalPhase::Active {
        "armed"
    } else {
        "disarmed"
    });
    Some(value)
}

fn ref_of(args: &Map<String, Value>, endpoint: &str) -> Result<GoalRef, RpcFailure> {
    let reference = args.get("ref").and_then(Value::as_object).ok_or_else(|| {
        RpcFailure::gateway(
            "gateway/arguments-invalid",
            endpoint,
            "args field \"ref\" must be a plain object",
        )
    })?;
    let id = reference.get("id").and_then(Value::as_str).ok_or_else(|| {
        RpcFailure::gateway(
            "gateway/arguments-invalid",
            endpoint,
            "ref.id must be a string",
        )
    })?;
    let revision = reference
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                endpoint,
                "ref.revision must be an integer",
            )
        })?;
    Ok(GoalRef::new(id, revision))
}

fn current_or_error(fold: &FoldedGoal) -> Result<&GoalSnapshot, RpcFailure> {
    fold.goal.as_ref().ok_or_else(goal_not_found)
}

fn check_ref(goal: &GoalSnapshot, reference: &GoalRef) -> Result<(), RpcFailure> {
    if goal.id != reference.id || goal.revision != reference.revision {
        return Err(stale_revision());
    }
    Ok(())
}

fn append_change(
    sessions: &dyn SessionSource,
    agent_id: &str,
    operation: GoalSnapshotOperation,
    goal: GoalSnapshot,
    rounds_started: u64,
    created_at: u64,
    updated_at: u64,
) -> Result<Value, RpcFailure> {
    let change = GoalSnapshotChange {
        operation,
        goal: goal.clone(),
        rounds_started,
        created_at,
        updated_at,
    };
    sessions
        .append_event(agent_id, "goal/change", change.to_value())
        .map_err(RpcFailure::from)?;
    let folded = FoldedGoal {
        goal: Some(goal),
        rounds_started,
        created_at: Some(created_at),
        updated_at: Some(updated_at),
        last_ref: None,
    };
    Ok(view(&folded, created_at, updated_at).expect("current goal"))
}

/// The `goals` namespace.
#[derive(Clone, Debug, Default)]
pub struct GoalsApi;

impl GoalsApi {
    /// Dispatch one `goals` endpoint.
    ///
    /// # Errors
    ///
    /// Argument, lifecycle, or revision failures.
    pub fn call(
        &self,
        sessions: &dyn SessionSource,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let agent_id = args.get("agentId").and_then(Value::as_str).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                endpoint,
                "args field \"agentId\" must be a string",
            )
        })?;
        let folded = fold(sessions, agent_id)?;
        match endpoint {
            "goals/get" => Ok(view(&folded, now_millis(), now_millis()).unwrap_or(Value::Null)),
            "goals/create" => {
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "args field \"request\" must be a plain object",
                        )
                    })?;
                let objective = request
                    .get("objective")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|objective| !objective.is_empty())
                    .ok_or_else(|| {
                        RpcFailure::new(
                            "gateway/bad-request",
                            "goal objective must not be blank",
                            json!({}),
                        )
                    })?;
                let max = request
                    .get("maxGoalRounds")
                    .and_then(Value::as_u64)
                    .filter(|rounds| *rounds >= 1 && *rounds <= 10_000)
                    .unwrap_or(dsh_goal::DEFAULT_MAX_GOAL_ROUNDS);
                if let Some(current) = &folded.goal
                    && current.phase != GoalPhase::Complete
                {
                    return Err(RpcFailure::new(
                        "goal/already-current",
                        "a goal is already current; clear or complete it first",
                        json!({}),
                    ));
                }
                let now = now_millis();
                let goal = GoalSnapshot {
                    id: dsh_goal::GoalId::new(uuid::Uuid::new_v4().to_string()),
                    revision: 1,
                    objective: objective.to_owned(),
                    phase: GoalPhase::Active,
                    blocked_reason: None,
                    max_goal_rounds: max,
                };
                let value = append_change(
                    sessions,
                    agent_id,
                    GoalSnapshotOperation::Create,
                    goal,
                    0,
                    now,
                    now,
                )?;
                Ok(json!({ "ref": { "id": value["id"], "revision": value["revision"] } }))
            }
            "goals/edit" => {
                let reference = ref_of(args, endpoint)?;
                let goal = current_or_error(&folded)?;
                check_ref(goal, &reference)?;
                if goal.phase == GoalPhase::Complete {
                    return Err(invalid_transition("complete", "edit"));
                }
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "args field \"request\" must be a plain object",
                        )
                    })?;
                let mut next = goal.clone();
                let mut changed = false;
                if let Some(objective) = request.get("objective").and_then(Value::as_str) {
                    let trimmed = objective.trim();
                    if trimmed.is_empty() {
                        return Err(RpcFailure::new(
                            "gateway/bad-request",
                            "goal objective must not be blank",
                            json!({}),
                        ));
                    }
                    next.objective = trimmed.to_owned();
                    changed = true;
                }
                if let Some(max) = request.get("maxGoalRounds").and_then(Value::as_u64) {
                    if max == 0 || max > 10_000 {
                        return Err(RpcFailure::new(
                            "gateway/bad-request",
                            "maxGoalRounds must be positive",
                            json!({}),
                        ));
                    }
                    next.max_goal_rounds = max;
                    changed = true;
                }
                if !changed {
                    return Err(RpcFailure::new(
                        "gateway/bad-request",
                        "goal edit requires objective and/or maxGoalRounds",
                        json!({}),
                    ));
                }
                next.revision += 1;
                append_change(
                    sessions,
                    agent_id,
                    GoalSnapshotOperation::Edit,
                    next,
                    folded.rounds_started,
                    folded.created_at.unwrap_or_else(now_millis),
                    now_millis(),
                )
            }
            "goals/pause" | "goals/resume" | "goals/complete" | "goals/clear" => {
                let reference = ref_of(args, endpoint)?;
                let goal = current_or_error(&folded)?;
                check_ref(goal, &reference)?;
                let operation = endpoint.trim_start_matches("goals/");
                if operation == "clear" {
                    let cleared = GoalRef::new(goal.id.clone(), goal.revision + 1);
                    let change = dsh_goal::GoalClearChange {
                        cleared: cleared.clone(),
                        cleared_at: now_millis(),
                    };
                    sessions
                        .append_event(agent_id, "goal/change", change.to_value())
                        .map_err(RpcFailure::from)?;
                    return Ok(
                        json!({ "id": cleared.id.to_string(), "revision": cleared.revision }),
                    );
                }
                let next_phase = match (operation, goal.phase) {
                    ("pause", GoalPhase::Active) => GoalPhase::Paused,
                    ("resume", GoalPhase::Active | GoalPhase::Paused | GoalPhase::Blocked) => {
                        GoalPhase::Active
                    }
                    ("complete", GoalPhase::Active | GoalPhase::Paused | GoalPhase::Blocked) => {
                        GoalPhase::Complete
                    }
                    _ => return Err(invalid_transition(goal.phase.as_str(), operation)),
                };
                let operation = GoalSnapshotOperation::parse(operation).ok_or_else(|| {
                    RpcFailure::gateway(
                        "gateway/arguments-invalid",
                        endpoint,
                        "unknown goal operation",
                    )
                })?;
                let mut next = goal.clone();
                next.phase = next_phase;
                next.revision += 1;
                append_change(
                    sessions,
                    agent_id,
                    operation,
                    next,
                    folded.rounds_started,
                    folded.created_at.unwrap_or_else(now_millis),
                    now_millis(),
                )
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
    use crate::sessions::{CreateSessionRequest, MemorySessions};

    fn sessions() -> (MemorySessions, String) {
        let sessions = MemorySessions::new();
        let created = sessions
            .create(&CreateSessionRequest {
                session_id: None,
                cwd: "/tmp".to_owned(),
                agent_preset: None,
            })
            .expect("create");
        (sessions, created.session_id)
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn runs_the_goal_lifecycle_in_the_domain_format() {
        let (sessions, id) = sessions();
        let api = GoalsApi;
        let created = api
            .call(
                &sessions,
                "goals/create",
                &args(json!({ "agentId": id, "request": { "objective": "ship parity", "maxGoalRounds": 3 } })),
            )
            .expect("create");
        let goal_id = created["ref"]["id"].as_str().expect("id").to_owned();
        assert_eq!(created["ref"]["revision"], 1);

        let view = api
            .call(&sessions, "goals/get", &args(json!({ "agentId": id })))
            .expect("get");
        assert_eq!(view["objective"], "ship parity");
        assert_eq!(view["phase"], "active");
        assert_eq!(view["activation"], "armed");
        assert_eq!(view["maxGoalRounds"], 3);

        for (endpoint, phase) in [
            ("goals/pause", "paused"),
            ("goals/resume", "active"),
            ("goals/complete", "complete"),
        ] {
            let revision = api
                .call(&sessions, "goals/get", &args(json!({ "agentId": id })))
                .expect("get")["revision"]
                .as_u64()
                .expect("revision");
            let next = api
                .call(
                    &sessions,
                    endpoint,
                    &args(json!({ "agentId": id, "ref": { "id": goal_id, "revision": revision } })),
                )
                .expect("transition");
            assert_eq!(next["phase"], phase, "{endpoint}");
        }
        let revision = api
            .call(&sessions, "goals/get", &args(json!({ "agentId": id })))
            .expect("get")["revision"]
            .as_u64()
            .expect("revision");
        let cleared = api
            .call(
                &sessions,
                "goals/clear",
                &args(json!({ "agentId": id, "ref": { "id": goal_id, "revision": revision } })),
            )
            .expect("clear");
        assert_eq!(cleared["revision"], revision + 1);
        assert_eq!(
            api.call(&sessions, "goals/get", &args(json!({ "agentId": id })))
                .expect("get"),
            Value::Null
        );
    }

    #[test]
    fn validates_revisions_and_objectives() {
        let (sessions, id) = sessions();
        let api = GoalsApi;
        assert_eq!(
            api.call(&sessions, "goals/get", &args(json!({ "agentId": id })))
                .expect("get"),
            Value::Null
        );
        let blank = api
            .call(
                &sessions,
                "goals/create",
                &args(json!({ "agentId": id, "request": { "objective": "  " } })),
            )
            .expect_err("blank");
        assert_eq!(blank.code, "gateway/bad-request");
        let created = api
            .call(
                &sessions,
                "goals/create",
                &args(json!({ "agentId": id, "request": { "objective": "goal" } })),
            )
            .expect("create");
        let goal_id = created["ref"]["id"].as_str().expect("id").to_owned();
        let stale = api
            .call(
                &sessions,
                "goals/pause",
                &args(json!({ "agentId": id, "ref": { "id": goal_id, "revision": 9 } })),
            )
            .expect_err("stale");
        assert_eq!(stale.code, "goal/stale-revision");
        let artifact = sessions.artifact(&id).expect("artifact");
        assert_eq!(artifact.events[0].data["kind"], "goal/change");
        assert_eq!(
            artifact.events[0].data["version"],
            dsh_goal::GOAL_CHANGE_VERSION
        );
    }
}
