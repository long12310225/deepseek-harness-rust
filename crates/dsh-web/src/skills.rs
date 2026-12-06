//! The `skills` Remote namespace.
//!
//! Ports the Session-addressed skill catalog (`packages/api/session-controller
//! /skill-catalog.ts`): `list({sessionId})` returns user-invocable skill
//! metadata for the Session's working directory without loading bodies.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::rpc::{MethodSpec, RpcFailure};

/// The `skills` method this host implements.
pub const SKILLS_METHODS: &[MethodSpec] = &[MethodSpec {
    endpoint: "skills/list",
    parameters: &["request"],
    required: &["request"],
    stream: false,
}];

/// One skill-catalog failure.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillFailure {
    /// Stable wire code.
    pub code: String,
    /// Operator-facing message.
    pub message: String,
    /// Structured details.
    pub details: Value,
}

impl SkillFailure {
    /// Build one typed failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }
}

impl From<SkillFailure> for RpcFailure {
    fn from(failure: SkillFailure) -> Self {
        RpcFailure::new(failure.code, failure.message, failure.details)
    }
}

/// The skill catalog behind the namespace.
pub trait SkillsSource: Send + Sync {
    /// User-invocable skill metadata visible to one Session.
    ///
    /// # Errors
    ///
    /// An unknown Session or an unreadable catalog root.
    fn list(&self, session_id: &str) -> Result<Vec<Value>, SkillFailure>;
}

/// The `skills` namespace with no catalog composed.
#[derive(Clone, Default)]
pub struct SkillsApi {
    source: Option<Arc<dyn SkillsSource>>,
}

impl std::fmt::Debug for SkillsApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SkillsApi")
            .field("composed", &self.source.is_some())
            .finish()
    }
}

impl SkillsApi {
    /// The namespace without a catalog.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount one catalog.
    #[must_use]
    pub fn new(source: Arc<dyn SkillsSource>) -> Self {
        Self {
            source: Some(source),
        }
    }

    /// Dispatch `skills/list`.
    ///
    /// # Errors
    ///
    /// The argument, not-mounted, or catalog failure.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        if endpoint != "skills/list" {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        }
        let Some(source) = &self.source else {
            return Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                endpoint,
                "no active Remote method exports this endpoint",
            ));
        };
        let session_id = args
            .get("request")
            .and_then(Value::as_object)
            .and_then(|request| request.get("sessionId"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    endpoint,
                    "request field \"sessionId\" must be a string",
                )
            })?;
        let skills = source.list(session_id).map_err(RpcFailure::from)?;
        Ok(json!({ "skills": skills }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl SkillsSource for Fake {
        fn list(&self, session_id: &str) -> Result<Vec<Value>, SkillFailure> {
            if session_id != "s-1" {
                return Err(SkillFailure::new(
                    "session/not-found",
                    "unknown session",
                    json!({ "sessionId": session_id }),
                ));
            }
            Ok(vec![json!({
                "name": "demo",
                "path": "/tmp/demo/SKILL.md",
                "description": "Demo skill",
                "modelInvocable": true,
            })])
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn lists_user_invocable_skills() {
        let api = SkillsApi::new(Arc::new(Fake));
        let value = api
            .call(
                "skills/list",
                &args(json!({ "request": { "sessionId": "s-1" } })),
            )
            .expect("list");
        assert_eq!(value["skills"][0]["name"], "demo");
        assert_eq!(value["skills"][0]["modelInvocable"], true);
    }

    #[test]
    fn maps_unknown_sessions_and_validates_arguments() {
        let api = SkillsApi::new(Arc::new(Fake));
        let unknown = api
            .call(
                "skills/list",
                &args(json!({ "request": { "sessionId": "x" } })),
            )
            .expect_err("unknown");
        assert_eq!(unknown.code, "session/not-found");
        let missing = api
            .call("skills/list", &args(json!({})))
            .expect_err("missing");
        assert_eq!(missing.code, "gateway/arguments-invalid");
        let unavailable = SkillsApi::unavailable();
        let error = unavailable
            .call(
                "skills/list",
                &args(json!({ "request": { "sessionId": "s-1" } })),
            )
            .expect_err("unavailable");
        assert_eq!(error.code, "gateway/invocation-unavailable");
    }
}
