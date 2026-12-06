//! On-demand tool loading for one MCP server.
//!
//! The oracle keeps an on-demand server's tools out of the tool registry, lists
//! them in a prompt catalog, and registers a `load_tools` loader in the
//! namespace. The loader adds the selected tools to the calling agent's
//! registry. This port shares one [`ToolRegistry`] with the loader, so a tool
//! loaded during a step is visible to the following step.

use crate::error::MCP_TOOL_ERROR;
use crate::naming::public_tool_name;
use crate::registry::McpServer;
use crate::tool::{DiscoveredTool, McpTool};
use async_trait::async_trait;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolRegistry};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

/// Raw name of the loader tool inside the server's `mcp__<serverName>__`
/// namespace.
pub const LOADER_RAW_NAME: &str = "load_tools";

/// Model-facing name of one server's loader.
#[must_use]
pub fn loader_name(server_name: &str) -> String {
    public_tool_name(server_name, LOADER_RAW_NAME)
}

/// Render the system-prompt catalog of the server's current generation.
///
/// Mirrors the oracle's `McpToolLoader.catalog`: the loader is named, every raw
/// tool is listed with the first line of its description, and an empty
/// generation renders nothing.
#[must_use]
pub fn on_demand_catalog(
    server_name: &str,
    tools: &[DiscoveredTool],
    description_max_length: usize,
) -> String {
    let offered: Vec<&DiscoveredTool> = tools
        .iter()
        .filter(|tool| tool.raw_name != LOADER_RAW_NAME)
        .collect();
    if offered.is_empty() {
        return String::new();
    }
    let loader = loader_name(server_name);
    let mut lines: Vec<String> = offered
        .iter()
        .map(|tool| {
            let summary = summary(&tool.description, description_max_length);
            if summary.is_empty() {
                format!("- {}", tool.raw_name)
            } else {
                format!("- {}: {summary}", tool.raw_name)
            }
        })
        .collect();
    lines.sort();
    [
        format!("### On-demand tools from MCP server {server_name}"),
        format!(
            "These tools are not in your tool list. Before calling one, load it with {loader}."
        ),
        lines.join("\n"),
    ]
    .join("\n\n")
}

fn summary(description: &str, max: usize) -> String {
    let first = description.lines().next().unwrap_or("");
    let line = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let keep = max.saturating_sub(3);
    let mut truncated: String = line.chars().take(keep).collect();
    truncated.push_str("...");
    truncated
}

/// One on-demand server's loader tool.
pub struct McpToolLoader {
    name: String,
    description: String,
    server: Arc<McpServer>,
    registry: ToolRegistry,
    loaded: Arc<RwLock<BTreeMap<String, Arc<McpTool>>>>,
}

impl McpToolLoader {
    /// Bind a loader to its server and the registry the calling agent reads.
    #[must_use]
    pub fn new(server: Arc<McpServer>, registry: ToolRegistry) -> Self {
        let server_name = server.name().to_owned();
        Self {
            name: loader_name(&server_name),
            description: format!(
                "Add tools from MCP server {server_name} to your tool list. The system prompt lists them under \"On-demand tools from MCP server {server_name}\"."
            ),
            server,
            registry,
            loaded: Arc::new(RwLock::new(BTreeMap::new())),
        }
    }

    /// Model-facing loader name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    fn offered(&self) -> Vec<DiscoveredTool> {
        self.server
            .discovered_tools()
            .into_iter()
            .filter(|tool| tool.raw_name != LOADER_RAW_NAME)
            .collect()
    }

    fn load(&self, requested: &Value, agent_id: &str) -> Result<String, ToolError> {
        let names = requested
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ToolError::new(
                    MCP_TOOL_ERROR,
                    format!("{} requires a tools array", self.name),
                )
            })?;
        if names.is_empty() {
            return Err(ToolError::new(
                MCP_TOOL_ERROR,
                format!("{} requires at least one tool name", self.name),
            ));
        }
        let offered = self.offered();
        let by_raw: std::collections::BTreeMap<&str, &DiscoveredTool> = offered
            .iter()
            .map(|tool| (tool.raw_name.as_str(), tool))
            .collect();
        let mut unknown: Vec<String> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut ordered: Vec<String> = Vec::new();
        for name in names {
            let Some(name) = name.as_str() else {
                return Err(ToolError::new(
                    MCP_TOOL_ERROR,
                    format!("{} requires tool names as strings", self.name),
                ));
            };
            if !by_raw.contains_key(name) {
                unknown.push(format!("\"{name}\""));
            } else if seen.insert(name.to_owned()) {
                ordered.push(name.to_owned());
            }
        }
        if !unknown.is_empty() {
            return Err(ToolError::new(
                MCP_TOOL_ERROR,
                format!(
                    "MCP server {} does not offer {}; use names from its on-demand tool list",
                    self.server.name(),
                    unknown.join(", ")
                ),
            ));
        }
        let mut loaded: Vec<String> = Vec::new();
        let mut present: Vec<String> = Vec::new();
        for raw in ordered {
            let tool = by_raw
                .get(raw.as_str())
                .copied()
                .expect("requested name was validated");
            if let Some(existing) = self
                .loaded
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&tool.public_name)
                .cloned()
            {
                let added = existing.add_agent(agent_id);
                if added {
                    loaded.push(tool.public_name.clone());
                } else {
                    present.push(tool.public_name.clone());
                }
                continue;
            }
            let agents = Arc::new(RwLock::new(BTreeSet::from([agent_id.to_owned()])));
            let mcp = Arc::new(McpTool::scoped(
                Arc::clone(&self.server),
                tool.clone(),
                Arc::clone(&agents),
            ));
            let definition: Arc<dyn Tool> = Arc::clone(&mcp) as Arc<dyn Tool>;
            self.registry
                .register(definition)
                .map_err(|error| ToolError::new(MCP_TOOL_ERROR, error))?;
            self.loaded
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(tool.public_name.clone(), mcp);
            loaded.push(tool.public_name.clone());
        }
        let mut lines: Vec<String> = Vec::new();
        if !loaded.is_empty() {
            lines.push(format!("Loaded: {}.", loaded.join(", ")));
        }
        if !present.is_empty() {
            lines.push(format!("Already loaded: {}.", present.join(", ")));
        }
        Ok(lines.join("\n"))
    }
}

#[async_trait]
impl Tool for McpToolLoader {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "tools": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Tool names exactly as that list shows them.",
                }
            },
            "required": ["tools"],
            "additionalProperties": false,
        })
    }

    fn output_schema(&self) -> Value {
        json!({"type": "string"})
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let Some(agent_id) = context.agent_id.as_deref() else {
            return Err(ToolError::new(
                MCP_TOOL_ERROR,
                format!("{} requires an agent identity", self.name),
            ));
        };
        let text = self.load(arguments, agent_id)?;
        Ok(ToolOutput {
            value: Value::String(text.clone()),
            content: vec![json!({"type": "text", "text": text})],
            meta: None,
        })
    }
}
