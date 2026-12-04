//! The `skill` tool over the provider registry.

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};

use crate::error::{SKILL_NOT_FOUND, SKILL_NOT_MODEL_INVOCABLE, SkillError};
use crate::registry::SkillRegistry;
use crate::types::SkillLookupOptions;

/// The `skill` tool: list model-visible skills or load one skill's body.
pub struct SkillTool {
    registry: SkillRegistry,
}

impl SkillTool {
    /// Build the tool over a registry.
    #[must_use]
    pub fn new(registry: SkillRegistry) -> Self {
        Self { registry }
    }

    /// The registry the tool reads.
    #[must_use]
    pub fn registry(&self) -> &SkillRegistry {
        &self.registry
    }
}

#[async_trait::async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }

    fn description(&self) -> &str {
        "List available skills or load one skill's full instructions."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "name",
                json!({"type": "string", "description": "Skill name; omit to list."}),
            )],
            &[],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("name", json!({"type": "string"})),
                ("content", json!({"type": "string"})),
                (
                    "skills",
                    json!({"type": "array", "items": {"type": "string"}}),
                ),
            ],
            &[],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let options = SkillLookupOptions {
            cwd: Some(context.working_dir.clone()),
            signal: Some(context.signal.clone()),
        };
        if let Some(name) = arguments.get("name").and_then(Value::as_str) {
            let definition = self
                .registry
                .get(name, &options)
                .await
                .map_err(tool_error)?
                .ok_or_else(|| ToolError::new(SKILL_NOT_FOUND, format!("unknown skill {name}")))?;
            if !definition.invocation.model_invocable {
                return Err(ToolError::new(
                    SKILL_NOT_MODEL_INVOCABLE,
                    format!("skill {name} is not model-invocable"),
                ));
            }
            return Ok(ToolOutput::new(
                json!({"name": definition.name, "content": definition.content}),
                vec![json!({"type": "text", "text": definition.content})],
            ));
        }
        let listed = self.registry.list(&options).await.map_err(tool_error)?;
        let visible: Vec<_> = listed
            .into_iter()
            .filter(|skill| skill.invocation.model_invocable)
            .collect();
        let names: Vec<String> = visible.iter().map(|skill| skill.name.clone()).collect();
        let text = if visible.is_empty() {
            "No skills available".to_owned()
        } else {
            visible
                .iter()
                .map(|skill| format!("{}: {}", skill.name, skill.description))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(ToolOutput::new(
            json!({"skills": names}),
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

fn tool_error(error: SkillError) -> ToolError {
    ToolError::new(error.code, error.message)
}
