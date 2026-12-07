//! Skill provider over the Node sidecar's plugin-registered skills.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use dsh_plugin_bridge::PluginBridge;
use dsh_skill::{
    BUNDLED_SKILL_RANK, SkillCandidate, SkillDefinition, SkillError, SkillInvocationPolicy,
    SkillLocator, SkillLookupOptions, SkillProvider, SkillProviderObservation, SkillResourceBase,
};
use serde_json::Value;

/// Skills the sidecar's `skills` service exposes from loaded plugins.
pub struct SidecarSkills {
    bridge: Arc<PluginBridge>,
}

impl std::fmt::Debug for SidecarSkills {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SidecarSkills")
            .finish_non_exhaustive()
    }
}

impl SidecarSkills {
    /// Read skills through one live sidecar bridge.
    #[must_use]
    pub fn new(bridge: Arc<PluginBridge>) -> Self {
        Self { bridge }
    }
}

fn invocation(value: &Value) -> SkillInvocationPolicy {
    let model = value
        .get("modelInvocable")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let user = value
        .get("userInvocable")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    SkillInvocationPolicy {
        model_invocable: model,
        user_invocable: user,
    }
}

fn resource_base(value: &Value) -> Option<SkillResourceBase> {
    let kind = value.get("kind").and_then(Value::as_str)?;
    match kind {
        "directory" => value
            .get("path")
            .and_then(Value::as_str)
            .map(|path| SkillResourceBase::Directory(PathBuf::from(path))),
        "url" => value
            .get("url")
            .and_then(Value::as_str)
            .map(|url| SkillResourceBase::Url(url.to_owned())),
        _ => Some(SkillResourceBase::Opaque(value.to_string())),
    }
}

fn candidate(value: &Value) -> Option<SkillCandidate> {
    let name = value.get("name")?.as_str()?.to_owned();
    Some(SkillCandidate {
        path: value.get("path").and_then(Value::as_str).map(PathBuf::from),
        name: name.clone(),
        description: value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        when_to_use: value
            .get("whenToUse")
            .and_then(Value::as_str)
            .map(str::to_owned),
        invocation: invocation(value.get("invocation").unwrap_or(&Value::Null)),
        source: value
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("plugin")
            .to_owned(),
        provider: "sidecar".to_owned(),
        resource_base: value.get("resourceBase").and_then(resource_base),
        rank: BUNDLED_SKILL_RANK,
        locator: SkillLocator::Opaque(name),
        metadata: value.get("metadata").cloned(),
    })
}

fn definition(value: &Value) -> Option<SkillDefinition> {
    let name = value.get("name")?.as_str()?.to_owned();
    Some(SkillDefinition {
        path: value.get("path").and_then(Value::as_str).map(PathBuf::from),
        name,
        description: value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        when_to_use: value
            .get("whenToUse")
            .and_then(Value::as_str)
            .map(str::to_owned),
        invocation: invocation(value.get("invocation").unwrap_or(&Value::Null)),
        source: value
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("plugin")
            .to_owned(),
        provider: "sidecar".to_owned(),
        resource_base: value.get("resourceBase").and_then(resource_base),
        content: value.get("content").and_then(Value::as_str)?.to_owned(),
        metadata: value.get("metadata").cloned(),
    })
}

fn read_error(error: dsh_plugin_bridge::BridgeError) -> SkillError {
    SkillError::new("SKILL_READ_FAILED", error.to_string())
}

#[async_trait]
impl SkillProvider for SidecarSkills {
    fn name(&self) -> &str {
        "sidecar"
    }

    async fn list(
        &self,
        _options: &SkillLookupOptions,
    ) -> Result<SkillProviderObservation, SkillError> {
        let capabilities = self.bridge.agent_capabilities().await.map_err(read_error)?;
        Ok(SkillProviderObservation {
            candidates: capabilities.skills.iter().filter_map(candidate).collect(),
            complete: true,
        })
    }

    async fn get(
        &self,
        candidate: &SkillCandidate,
        _options: &SkillLookupOptions,
    ) -> Result<Option<SkillDefinition>, SkillError> {
        let value = self
            .bridge
            .skill(&candidate.name)
            .await
            .map_err(read_error)?;
        if value.is_null() {
            return Ok(None);
        }
        Ok(definition(&value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_a_sideskill_summary_and_definition() {
        let summary = serde_json::json!({
            "name": "tencent-meeting",
            "description": "Tencent Meeting plugin",
            "whenToUse": "When the user mentions Tencent Meeting",
            "path": "/cache/skills/tencent-meeting/SKILL.md",
            "invocation": { "modelInvocable": true, "userInvocable": true },
            "source": "plugin",
            "provider": "upstream-skills",
            "resourceBase": { "kind": "directory", "path": "/cache/skills" },
        });
        let candidate = candidate(&summary).expect("candidate");
        assert_eq!(candidate.name, "tencent-meeting");
        assert!(candidate.invocation.model_invocable);
        assert_eq!(candidate.rank, BUNDLED_SKILL_RANK);
        let mut full = summary;
        full["content"] = serde_json::json!("# Tencent Meeting");
        let definition = definition(&full).expect("definition");
        assert_eq!(definition.content, "# Tencent Meeting");
    }
}
