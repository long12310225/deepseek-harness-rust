//! Shared MCP resource tools: discovery, template listing, reading, and prompt
//! context.
//!
//! The three tools are the oracle package `@deepseek-ai/dsh-mcp-resources`:
//! `list_mcp_resources`, `list_mcp_resource_templates`, and
//! `read_mcp_resource`. Each requires an explicit `server` name; rendering adds
//! server attribution and keeps binary payloads out of model history.

use crate::registry::{McpRegistry, ResourceRequest};
use async_trait::async_trait;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::sync::Arc;

/// Name of the resource listing tool.
pub const LIST_RESOURCES: &str = "list_mcp_resources";

/// Name of the resource template listing tool.
pub const LIST_RESOURCE_TEMPLATES: &str = "list_mcp_resource_templates";

/// Name of the resource read tool.
pub const READ_RESOURCE: &str = "read_mcp_resource";

/// System-prompt section name for the visible resource server names.
pub const RESOURCE_SERVERS_SECTION: &str = "mcp-resource-servers";

/// Retirement notice for the resource server-name section.
pub const RESOURCE_SERVERS_RETIREMENT: &str =
    "The instructions for mcp-resource-servers no longer apply.";

/// Prompt text naming every caller-visible resource server.
///
/// An empty list contributes no section.
#[must_use]
pub fn resource_servers_section(names: &[String]) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let mut sorted = names.to_vec();
    sorted.sort();
    sorted.dedup();
    let rendered = serde_json::to_string(&sorted).unwrap_or_else(|_| "[]".to_owned());
    Some(format!(
        "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or \
         read_mcp_resource with one of these names as the server argument: {rendered}."
    ))
}

/// Render one canonical resource result for the model.
///
/// The first line attributes the configured server; the rest is the returned
/// JSON. A string-valued `blob` becomes a length description, so binary bytes
/// stay available only to programmatic callers.
#[must_use]
pub fn render_resource_result(server: &str, value: &Value) -> String {
    let mut rendered = value.clone();
    replace_blobs(&mut rendered);
    let json = serde_json::to_string(&rendered).unwrap_or_else(|_| "null".to_owned());
    format!("MCP server: {server}\n{json}")
}

fn replace_blobs(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if key == "blob"
                    && let Some(text) = item.as_str()
                {
                    *item = Value::String(format!(
                        "[binary resource: {} base64 characters; available to programmatic callers]",
                        text.chars().count()
                    ));
                    continue;
                }
                replace_blobs(item);
            }
        }
        Value::Array(items) => {
            for item in items {
                replace_blobs(item);
            }
        }
        _ => {}
    }
}

fn list_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "server": {"type": "string", "description": "Configured MCP server name."},
            "cursor": {"type": "string", "description": "Continuation cursor returned by this server."},
        },
        "required": ["server"],
    })
}

fn read_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "server": {"type": "string", "description": "Configured MCP server name."},
            "uri": {"type": "string", "description": "Resource URI to read."},
        },
        "required": ["server", "uri"],
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResourceOperation {
    List,
    Templates,
    Read,
}

/// One of the three shared resource tools.
pub struct McpResourceTool {
    registry: Arc<McpRegistry>,
    operation: ResourceOperation,
}

impl McpResourceTool {
    fn new(registry: Arc<McpRegistry>, operation: ResourceOperation) -> Self {
        Self {
            registry,
            operation,
        }
    }

    fn cursor(arguments: &Value) -> Option<String> {
        arguments
            .get("cursor")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }
}

#[async_trait]
impl Tool for McpResourceTool {
    fn name(&self) -> &str {
        match self.operation {
            ResourceOperation::List => LIST_RESOURCES,
            ResourceOperation::Templates => LIST_RESOURCE_TEMPLATES,
            ResourceOperation::Read => READ_RESOURCE,
        }
    }

    fn description(&self) -> &str {
        match self.operation {
            ResourceOperation::List => "List resources available from an MCP server.",
            ResourceOperation::Templates => {
                "List parameterized resource URI templates from an MCP server."
            }
            ResourceOperation::Read => {
                "Read an MCP resource by URI from the named server. Use a listed URI or an expanded resource template."
            }
        }
    }

    fn parameters(&self) -> Value {
        match self.operation {
            ResourceOperation::List | ResourceOperation::Templates => list_parameters(),
            ResourceOperation::Read => read_parameters(),
        }
    }

    fn output_schema(&self) -> Value {
        // The oracle declares an unconstrained JSON output (`{type:'json'}`);
        // the enforced subset expresses that as an empty schema.
        json!({})
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let server_name = arguments
            .get("server")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(server) = self.registry.server(server_name) else {
            return Err(ToolError::new(
                "INVALID_ARGS",
                format!(
                    "invalid arguments: server: MCP resource server \"{server_name}\" is unavailable in this agent's scope"
                ),
            ));
        };
        let request = match self.operation {
            ResourceOperation::List => ResourceRequest::List {
                cursor: Self::cursor(arguments),
            },
            ResourceOperation::Templates => ResourceRequest::TemplatesList {
                cursor: Self::cursor(arguments),
            },
            ResourceOperation::Read => ResourceRequest::Read {
                uri: arguments
                    .get("uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
        };
        let outcome = tokio::select! {
            biased;
            () = context.signal.cancelled() => {
                return Err(ToolError::new("ABORTED", "tool call cancelled"));
            }
            outcome = server.request_resource(&request) => outcome,
        };
        let value = outcome.map_err(|error| error.to_tool_error(request.operation()))?;
        let text = render_resource_result(server_name, &value);
        Ok(ToolOutput::new(
            value,
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

/// Build the three shared resource tools bound to one registry.
///
/// A caller registers them only while at least one server is configured; with
/// no caller-visible server the oracle offers no resource tools or prompt text.
#[must_use]
pub fn resource_tools(registry: Arc<McpRegistry>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(McpResourceTool::new(
            Arc::clone(&registry),
            ResourceOperation::List,
        )),
        Arc::new(McpResourceTool::new(
            Arc::clone(&registry),
            ResourceOperation::Templates,
        )),
        Arc::new(McpResourceTool::new(registry, ResourceOperation::Read)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_attribution_and_binary_descriptions() {
        let value = json!({
            "contents": [
                {"uri": "docs://text", "mimeType": "text/plain", "text": "Read this guide."},
                {"uri": "docs://binary", "mimeType": "application/octet-stream", "blob": "AQIDBA=="},
            ],
        });
        let text = render_resource_result("docs", &value);
        assert_eq!(
            text,
            "MCP server: docs\n{\"contents\":[{\"uri\":\"docs://text\",\"mimeType\":\"text/plain\",\"text\":\"Read this guide.\"},{\"uri\":\"docs://binary\",\"mimeType\":\"application/octet-stream\",\"blob\":\"[binary resource: 8 base64 characters; available to programmatic callers]\"}]}"
        );
        assert!(!text.contains("AQIDBA=="));
    }

    #[test]
    fn section_is_sorted_and_absent_when_empty() {
        assert_eq!(resource_servers_section(&[]), None);
        assert_eq!(
            resource_servers_section(&["zeta".to_owned(), "alpha".to_owned()]).expect("section"),
            "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or \
             read_mcp_resource with one of these names as the server argument: [\"alpha\",\"zeta\"]."
        );
    }

    #[test]
    fn schemas_match_the_generated_catalog() {
        let registry = Arc::new(McpRegistry::new());
        let tools = resource_tools(registry);
        let names: Vec<&str> = tools.iter().map(|tool| tool.name()).collect();
        assert_eq!(
            names,
            vec![
                "list_mcp_resources",
                "list_mcp_resource_templates",
                "read_mcp_resource"
            ]
        );
        assert_eq!(tools[0].parameters()["required"], json!(["server"]));
        assert_eq!(tools[2].parameters()["required"], json!(["server", "uri"]));
        assert_eq!(
            tools[2].description(),
            "Read an MCP resource by URI from the named server. Use a listed URI or an expanded resource template."
        );
    }
}
