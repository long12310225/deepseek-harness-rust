//! The `sessionReferenceResolver` Remote namespace.
//!
//! Ports the candidate half of `packages/context/session-reference`:
//! `candidates(agentId, query)` lists other Sessions with a label-backed
//! canonical `@[label](dsh-session:…)` mention, same-workspace first (D-144).

use base64::Engine;
use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};
use crate::sessions::SessionSource;

/// The maximum candidates one discovery call answers.
pub const SESSION_REFERENCE_CANDIDATE_LIMIT: usize = 10;

/// The `sessionReferenceResolver` method this host implements.
pub const SESSION_REFERENCE_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "sessionReferenceResolver/candidates",
    parameters: &["agentId", "query"],
    required: &["agentId"],
    stream: false,
}];

/// The candidate projection.
#[derive(Clone, Debug, Default)]
pub struct SessionReferencesApi;

fn escape_label(label: &str) -> String {
    let mut escaped = String::with_capacity(label.len());
    for character in label.chars() {
        if matches!(character, '\\' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn mention(session_id: &str, label: &str) -> String {
    let encoded = serde_json::to_string(session_id).unwrap_or_else(|_| "\"\"".to_owned());
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(encoded);
    format!("@[{}](dsh-session:{payload})", escape_label(label))
}

fn latest_title(artifact: &dsh_session::SessionArtifact) -> Option<String> {
    artifact
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "session/title")
        .and_then(|event| event.data.get("title"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

impl SessionReferencesApi {
    /// Dispatch one `sessionReferenceResolver` endpoint.
    ///
    /// # Errors
    ///
    /// A malformed request or an unknown agent.
    pub fn call(
        &self,
        sessions: &dyn SessionSource,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        if endpoint != "sessionReferenceResolver/candidates" {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        }
        let agent_id = args.get("agentId").and_then(Value::as_str).ok_or_else(|| {
            RpcFailure::gateway(
                "gateway/arguments-invalid",
                endpoint,
                "args field \"agentId\" must be a string",
            )
        })?;
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        let agent = sessions.artifact(agent_id).map_err(|_| {
            RpcFailure::new(
                "gateway/bad-request",
                format!("session \"{agent_id}\" is not live"),
                json!({ "sessionId": agent_id }),
            )
        })?;
        let agent_cwd = agent.header.cwd.clone();
        let summaries = sessions.list().map_err(RpcFailure::from)?;
        let mut candidates = Vec::new();
        for summary in summaries {
            if summary.session_id == agent_id {
                continue;
            }
            let Ok(artifact) = sessions.artifact(&summary.session_id) else {
                continue;
            };
            let label = latest_title(&artifact).unwrap_or_else(|| summary.session_id.clone());
            let cwd = summary.cwd.clone().or_else(|| artifact.header.cwd.clone());
            if !query.is_empty() {
                let haystack = format!(
                    "{} {} {}",
                    label.to_lowercase(),
                    summary.session_id.to_lowercase(),
                    cwd.as_deref().unwrap_or_default().to_lowercase()
                );
                if !haystack.contains(&query) {
                    continue;
                }
            }
            let same_workspace = cwd.is_some() && cwd == agent_cwd;
            let mut value = json!({
                "sessionId": summary.session_id,
                "label": label,
                "displayTitle": label,
                "sameWorkspace": same_workspace,
                "createdAt": artifact.header.created_at,
                "mention": mention(&summary.session_id, &label),
            });
            if let Some(cwd) = &cwd {
                value["cwd"] = json!(cwd);
            }
            candidates.push(value);
        }
        candidates.sort_by(|left, right| {
            right["sameWorkspace"]
                .as_bool()
                .unwrap_or(false)
                .cmp(&left["sameWorkspace"].as_bool().unwrap_or(false))
                .then_with(|| {
                    left["label"]
                        .as_str()
                        .unwrap_or_default()
                        .cmp(right["label"].as_str().unwrap_or_default())
                })
                .then_with(|| {
                    left["sessionId"]
                        .as_str()
                        .unwrap_or_default()
                        .cmp(right["sessionId"].as_str().unwrap_or_default())
                })
        });
        candidates.truncate(SESSION_REFERENCE_CANDIDATE_LIMIT);
        Ok(Value::Array(candidates))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{CreateSessionRequest, MemorySessions};

    fn sessions() -> (MemorySessions, String, String, String) {
        let sessions = MemorySessions::new();
        let agent = sessions
            .create(&CreateSessionRequest {
                session_id: None,
                cwd: "/work/project".to_owned(),
                agent_preset: None,
            })
            .expect("agent");
        let same = sessions
            .create(&CreateSessionRequest {
                session_id: None,
                cwd: "/work/project".to_owned(),
                agent_preset: None,
            })
            .expect("same");
        sessions
            .rename(&same.session_id, "Same workspace")
            .expect("rename");
        let other = sessions
            .create(&CreateSessionRequest {
                session_id: None,
                cwd: "/work/elsewhere".to_owned(),
                agent_preset: None,
            })
            .expect("other");
        sessions
            .rename(&other.session_id, "Elsewhere")
            .expect("rename");
        (
            sessions,
            agent.session_id,
            same.session_id,
            other.session_id,
        )
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn lists_other_sessions_with_same_workspace_first() {
        let (sessions, agent, same, other) = sessions();
        let value = SessionReferencesApi
            .call(
                &sessions,
                "sessionReferenceResolver/candidates",
                &args(json!({ "agentId": agent })),
            )
            .expect("candidates");
        let ids: Vec<&str> = value
            .as_array()
            .expect("array")
            .iter()
            .filter_map(|candidate| candidate["sessionId"].as_str())
            .collect();
        assert_eq!(ids, vec![same.as_str(), other.as_str()]);
        assert_eq!(value[0]["label"], "Same workspace");
        assert_eq!(value[0]["sameWorkspace"], true);
        assert!(
            value[0]["mention"]
                .as_str()
                .expect("mention")
                .starts_with("@[Same workspace](dsh-session:")
        );
    }

    #[test]
    fn filters_by_query_and_excludes_the_agent() {
        let (sessions, agent, _same, other) = sessions();
        let value = SessionReferencesApi
            .call(
                &sessions,
                "sessionReferenceResolver/candidates",
                &args(json!({ "agentId": agent, "query": "elsewhere" })),
            )
            .expect("candidates");
        assert_eq!(value.as_array().expect("array").len(), 1);
        assert_eq!(value[0]["sessionId"], other);
    }

    #[test]
    fn unknown_agents_are_refused() {
        let (sessions, _agent, _same, _other) = sessions();
        let error = SessionReferencesApi
            .call(
                &sessions,
                "sessionReferenceResolver/candidates",
                &args(json!({ "agentId": "missing" })),
            )
            .expect_err("unknown");
        assert_eq!(error.code, "gateway/bad-request");
    }
}
