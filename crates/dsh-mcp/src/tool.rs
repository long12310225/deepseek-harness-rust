//! MCP tool bridging: canonical values, ordered content projection, and
//! model-facing failures.
//!
//! The projection text mirrors the oracle package
//! `@deepseek-ai/dsh-mcp-client` (`src/tools.ts`). Images are not admitted to
//! durable model context by this port (no attachment seam yet), so every image
//! projects the oracle's unadmitted-image diagnostic.

use crate::client::McpToolInfo;
use crate::error::{MCP_INVALID_RESULT, MCP_TOOL_ERROR, MCP_UNSUPPORTED_TASK_EXECUTION};
use crate::naming::public_tool_name;
use crate::registry::McpServer;
use async_trait::async_trait;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, assert_supported_json_schema};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

/// One discovered tool with its resolved public name.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredTool {
    /// Upstream name, the only wire name.
    pub raw_name: String,
    /// Model-facing `mcp__<serverName>__<rawName>` name.
    pub public_name: String,
    /// Upstream description.
    pub description: String,
    /// Upstream JSON input schema.
    pub input_schema: Value,
    /// Advertised structured output schema, when present.
    pub output_schema: Option<Value>,
    /// Whether the tool requires the unsupported task execution extension.
    pub task_required: bool,
}

impl DiscoveredTool {
    /// Resolve one advertised tool's public identity.
    #[must_use]
    pub fn from_info(server_name: &str, info: McpToolInfo) -> Self {
        Self {
            public_name: public_tool_name(server_name, &info.name),
            raw_name: info.name,
            description: info.description,
            input_schema: info.input_schema,
            output_schema: info.output_schema,
            task_required: info.task_required,
        }
    }
}

/// The canonical result schema exposed for programmatic callers.
///
/// Mirrors the oracle's `createOutput`: `content` is always required and
/// declared as an unconstrained array; `structuredContent` is declared and
/// required exactly when the advertised output schema is inside the enforced
/// JSON Schema subset (otherwise it falls back to an unconstrained value).
#[must_use]
pub fn canonical_output_schema(structured: Option<&Value>) -> Value {
    let supported = structured.filter(|schema| assert_supported_json_schema(schema).is_ok());
    let structured_schema = supported.cloned().unwrap_or_else(|| json!({}));
    let required = if supported.is_some() {
        json!(["content", "structuredContent"])
    } else {
        json!(["content"])
    };
    json!({
        "type": "object",
        "properties": {
            "content": {"type": "array", "items": {}},
            "structuredContent": structured_schema,
        },
        "required": required,
        "additionalProperties": false,
    })
}

/// Project ordered MCP content blocks into model-facing content blocks.
///
/// Text-like runs are newline-coalesced; an image splits a run at its original
/// position. `image` decides each image block's projection.
pub fn project_content(
    mcp_content: &[Value],
    tool_name: &str,
    image: &mut dyn FnMut(&Value, usize) -> Value,
) -> Vec<Value> {
    let mut projected: Vec<Value> = Vec::new();
    let mut text: Vec<String> = Vec::new();
    for (index, value) in mcp_content.iter().enumerate() {
        let Some(block) = value.as_object() else {
            text.push("[unsupported MCP content block: expected an object]".to_owned());
            continue;
        };
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("undefined");
        match kind {
            "text" => {
                if let Some(value) = block.get("text").and_then(Value::as_str) {
                    text.push(value.to_owned());
                }
            }
            "image" => {
                flush_text(&mut projected, &mut text);
                projected.push(image(value, index));
            }
            "resource_link" => match (
                block.get("name").and_then(Value::as_str),
                block.get("uri").and_then(Value::as_str),
            ) {
                (Some(name), Some(uri)) => text.push(format!("Resource link: {name} ({uri})")),
                _ => text.push(
                    "[resource link unavailable: the MCP block is missing its name or URI]"
                        .to_owned(),
                ),
            },
            "audio" => {
                let media_type = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown media type");
                text.push(format!(
                    "[audio result unsupported: {media_type}; raw audio data remains available to programmatic callers]"
                ));
            }
            "resource" => text.push(
                "[embedded resource unsupported; raw resource data remains available to programmatic callers]"
                    .to_owned(),
            ),
            other => text.push(format!("[unsupported MCP content type: {other}]")),
        }
    }
    flush_text(&mut projected, &mut text);
    if projected.is_empty() {
        vec![json!({
            "type": "text",
            "text": format!("({tool_name} returned no model-visible content)"),
        })]
    } else {
        projected
    }
}

fn flush_text(projected: &mut Vec<Value>, text: &mut Vec<String>) {
    if text.is_empty() {
        return;
    }
    projected.push(json!({
        "type": "text",
        "text": std::mem::take(text).join("\n"),
    }));
}

fn image_diagnostic(block: &Value, reason: &str) -> String {
    let media_type = block
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("unknown media type");
    format!(
        "[image unavailable: {media_type}; {reason}; raw image data remains available to programmatic callers]"
    )
}

/// Extract one text projection from an MCP content array.
///
/// Text blocks join with a newline; images, audio, embedded resources, resource
/// links, and unknown blocks become their stable diagnostics.
#[must_use]
pub fn extract_text(mcp_content: &[Value], tool_name: &str) -> String {
    let mut image = |block: &Value, _index: usize| {
        json!({
            "type": "text",
            "text": image_diagnostic(block, "this result was not admitted to durable model context"),
        })
    };
    let blocks = project_content(mcp_content, tool_name, &mut image);
    blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One registered MCP tool.
///
/// The tool holds its server so a re-sync can replace the generation without
/// renaming tools that survive it.
pub struct McpTool {
    server: Arc<McpServer>,
    discovered: DiscoveredTool,
    agents: Option<Arc<RwLock<BTreeSet<String>>>>,
}

impl McpTool {
    /// Bind one discovered tool to its live connection.
    #[must_use]
    pub fn new(server: Arc<McpServer>, discovered: DiscoveredTool) -> Self {
        Self {
            server,
            discovered,
            agents: None,
        }
    }

    /// Bind one on-demand tool to the agents that loaded it.
    #[must_use]
    pub fn scoped(
        server: Arc<McpServer>,
        discovered: DiscoveredTool,
        agents: Arc<RwLock<BTreeSet<String>>>,
    ) -> Self {
        Self {
            server,
            discovered,
            agents: Some(agents),
        }
    }

    /// Add one agent to this scoped tool's allow-list; returns whether it was new.
    pub fn add_agent(&self, agent_id: &str) -> bool {
        let Some(agents) = &self.agents else {
            return false;
        };
        agents
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(agent_id.to_owned())
    }

    /// The upstream wire name.
    #[must_use]
    pub fn raw_name(&self) -> &str {
        &self.discovered.raw_name
    }

    fn invalid(&self, reason: &str) -> ToolError {
        ToolError::new(
            MCP_INVALID_RESULT,
            format!(
                "Tool \"{}\" returned an invalid MCP result: {reason}",
                self.discovered.raw_name
            ),
        )
    }

    fn check_structured(&self, structured: &Option<Value>) -> Result<(), ToolError> {
        let Some(schema) = &self.discovered.output_schema else {
            return Ok(());
        };
        if assert_supported_json_schema(schema).is_err() {
            // Unsupported MCP vocabulary falls back to an unconstrained value.
            return Ok(());
        }
        let Some(value) = structured else {
            return Err(
                self.invalid("the tool has an output schema but returned no structured content")
            );
        };
        match dsh_tools::validate_json_schema_value(schema, value) {
            Ok(()) => Ok(()),
            Err(violations) => Err(self.invalid(&format!(
                "structured content does not match the output schema: {}",
                violations.join("; ")
            ))),
        }
    }
}

#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.discovered.public_name
    }

    fn description(&self) -> &str {
        &self.discovered.description
    }

    fn visible_to(&self, agent_id: Option<&str>) -> bool {
        let Some(agents) = &self.agents else {
            return true;
        };
        let Some(agent_id) = agent_id else {
            return false;
        };
        agents
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(agent_id)
    }

    fn parameters(&self) -> Value {
        self.discovered.input_schema.clone()
    }

    fn output_schema(&self) -> Value {
        canonical_output_schema(self.discovered.output_schema.as_ref())
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if !self.visible_to(context.agent_id.as_deref()) {
            return Err(ToolError::new(
                MCP_TOOL_ERROR,
                format!(
                    "Tool \"{}\" is not loaded for this agent",
                    self.discovered.raw_name
                ),
            ));
        }
        let raw_name = &self.discovered.raw_name;
        if self.discovered.task_required {
            return Err(ToolError::new(
                MCP_UNSUPPORTED_TASK_EXECUTION,
                format!(
                    "Tool \"{raw_name}\" requires task-based execution, which this bridge does not support"
                ),
            ));
        }
        // The model can produce any JSON value. A non-object falls back to {}
        // so the server produces its own specific "missing required param"
        // error, which the model can learn from.
        let arguments = if arguments.is_object() {
            arguments.clone()
        } else {
            json!({})
        };
        let operation = format!("tool \"{raw_name}\"");
        let outcome = tokio::select! {
            biased;
            () = context.signal.cancelled() => {
                return Err(ToolError::new("ABORTED", "tool call cancelled"));
            }
            outcome = self.server.call_tool(raw_name, &arguments) => outcome,
        };
        let result = outcome.map_err(|error| error.to_tool_error(&operation))?;
        let object = result
            .as_object()
            .ok_or_else(|| self.invalid("the result is not an object"))?;
        let content = object
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| self.invalid("the result has no content array"))?
            .clone();
        let text = extract_text(&content, raw_name);
        if object.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(ToolError::new(MCP_TOOL_ERROR, text));
        }
        let structured = object.get("structuredContent").cloned();
        self.check_structured(&structured)?;
        let mut value = json!({"content": content});
        if let Some(structured) = structured {
            value["structuredContent"] = structured;
        }
        let mut image = |block: &Value, _index: usize| {
            json!({
                "type": "text",
                "text": image_diagnostic(block, "this result was not admitted to durable model context"),
            })
        };
        let projection = project_content(&content, raw_name, &mut image);
        Ok(ToolOutput::new(value, projection))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_matches_the_oracle_diagnostics() {
        let content = vec![
            json!({"type": "text", "text": "one"}),
            json!({"type": "text", "text": "two"}),
            json!({"type": "resource_link", "name": "Design", "uri": "https://example.test/d"}),
            json!({"type": "audio", "mimeType": "audio/mp3"}),
            json!({"type": "resource"}),
            json!({"type": "video"}),
            json!(42),
        ];
        assert_eq!(
            extract_text(&content, "tool"),
            "one\ntwo\nResource link: Design (https://example.test/d)\n\
             [audio result unsupported: audio/mp3; raw audio data remains available to programmatic callers]\n\
             [embedded resource unsupported; raw resource data remains available to programmatic callers]\n\
             [unsupported MCP content type: video]\n\
             [unsupported MCP content block: expected an object]"
        );
    }

    #[test]
    fn image_and_empty_results_use_the_oracle_text() {
        let content = vec![
            json!({"type": "text", "text": "Here is an image:"}),
            json!({"type": "image", "mimeType": "image/png", "data": "AQ=="}),
            json!({"type": "text", "text": "End of image."}),
        ];
        assert_eq!(
            extract_text(&content, "image"),
            "Here is an image:\n\
             [image unavailable: image/png; this result was not admitted to durable model context; raw image data remains available to programmatic callers]\n\
             End of image."
        );
        assert_eq!(
            extract_text(&[], "empty_tool"),
            "(empty_tool returned no model-visible content)"
        );
        assert_eq!(
            extract_text(&[json!({"type": "text"})], "notext"),
            "(notext returned no model-visible content)"
        );
    }

    #[test]
    fn canonical_output_schema_follows_the_advertised_schema() {
        let without = canonical_output_schema(None);
        assert_eq!(without["required"], json!(["content"]));

        let supported = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"answer": {"type": "integer"}},
            "required": ["answer"],
        });
        let with = canonical_output_schema(Some(&supported));
        assert_eq!(with["required"], json!(["content", "structuredContent"]));
        assert_eq!(with["properties"]["structuredContent"], supported);

        let unsupported = json!({"type": "object", "patternProperties": {"^x-": {}}});
        let fallback = canonical_output_schema(Some(&unsupported));
        assert_eq!(fallback["required"], json!(["content"]));
        assert_eq!(fallback["properties"]["structuredContent"], json!({}));
    }
}
