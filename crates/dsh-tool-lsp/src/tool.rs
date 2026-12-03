//! The model-facing `lsp` tool over `LspRegistry`: argument parsing, the
//! workspace-root query, result shaping, and rendered text.
//!
//! Ports `packages/lsp/tool-lsp/src/index.ts` minus the Cordis registration and
//! prompt-section side effects, which the host owns.

use crate::render::{
    LspToolArgs, LspToolError, format_hover_result, format_locations, parse_lsp_args,
};
use async_trait::async_trait;
use dsh_lsp::{LspError, LspQueryRequest, LspQueryResult, LspRange, LspRegistry};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::sync::Arc;

/// Default tool-call timeout budget in milliseconds.
pub const DEFAULT_LSP_TOOL_TIMEOUT_MS: u64 = 60_000;

/// Stable system-prompt guidance positioning LSP as a precision aid.
pub const LSP_PROMPT_TEXT: &str = "Use search/read for ordinary navigation. Use lsp when textual matches are ambiguous or before a change requires precise definitions, implementations, or references. Positions are one-based line and character (UTF-16) at the cursor; an off-symbol position may return no results. findReferences always includes the declaration.";

const DESCRIPTION: &str = "Query a language server for precise code navigation. operation is one of goToDefinition, findReferences, goToImplementation, hover. line and character are one-based UTF-16 cursor coordinates. findReferences includes the declaration.";

/// Result caps and the timeout budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LspToolConfig {
    /// Largest number of rendered locations before an omission marker.
    pub max_locations: usize,
    /// Largest complete rendered result in UTF-16 code units.
    pub max_result_chars: usize,
    /// Tool-call timeout budget in milliseconds.
    pub timeout_ms: u64,
}

impl Default for LspToolConfig {
    fn default() -> Self {
        Self {
            max_locations: crate::render::DEFAULT_MAX_LOCATIONS,
            max_result_chars: crate::render::DEFAULT_MAX_RESULT_CHARS,
            timeout_ms: DEFAULT_LSP_TOOL_TIMEOUT_MS,
        }
    }
}

impl LspToolConfig {
    /// Validate the caps and timer.
    ///
    /// # Errors
    ///
    /// `LSP_INVALID_CONFIG` with the oracle's `tool-lsp: <field>` message.
    pub fn validate(&self) -> Result<(), LspError> {
        for (name, value) in [
            ("maxLocations", self.max_locations),
            ("maxResultChars", self.max_result_chars),
        ] {
            if value == 0 {
                return Err(LspError::invalid_config(format!(
                    "tool-lsp: {name} must be a positive integer"
                )));
            }
        }
        if !(1..=dsh_lsp::MAX_TIMER_DELAY_MS).contains(&self.timeout_ms) {
            return Err(LspError::invalid_config(format!(
                "tool-lsp: timeoutMs must be a positive integer no greater than {}",
                dsh_lsp::MAX_TIMER_DELAY_MS
            )));
        }
        Ok(())
    }
}

/// The `lsp` tool over one registry.
pub struct LspTool {
    registry: Arc<LspRegistry>,
    config: LspToolConfig,
}

impl std::fmt::Debug for LspTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LspTool")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl LspTool {
    /// Build the tool after validating its configuration.
    ///
    /// # Errors
    ///
    /// `LSP_INVALID_CONFIG` for a non-positive cap or an out-of-range timeout.
    pub fn new(registry: Arc<LspRegistry>, config: LspToolConfig) -> Result<Self, LspError> {
        config.validate()?;
        Ok(Self { registry, config })
    }
}

#[async_trait]
impl Tool for LspTool {
    fn name(&self) -> &str {
        "lsp"
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "operation": {
                    "type": "string",
                    "enum": ["goToDefinition", "findReferences", "goToImplementation", "hover"],
                    "description": "goToDefinition, findReferences, goToImplementation, or hover."
                },
                "file_path": {
                    "type": "string",
                    "description": "The source file to query, relative to the workspace or absolute."
                },
                "line": {"type": "number", "description": "One-based line of the cursor."},
                "character": {"type": "number", "description": "One-based UTF-16 column of the cursor."}
            },
            "required": ["operation", "file_path", "line", "character"]
        })
    }

    fn output_schema(&self) -> Value {
        let position = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "line": {"type": "integer"},
                "character": {"type": "integer"}
            },
            "required": ["line", "character"]
        });
        let range = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"start": position.clone(), "end": position},
            "required": ["start", "end"]
        });
        json!({
            "oneOf": [
                {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "kind": {"type": "string", "enum": ["locations"]},
                        "locations": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "properties": {
                                    "uri": {"type": "string"},
                                    "range": range.clone()
                                },
                                "required": ["uri", "range"]
                            }
                        },
                        "resolvedWorkspaceUri": {"type": "string"}
                    },
                    "required": ["kind", "locations", "resolvedWorkspaceUri"]
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "kind": {"type": "string", "enum": ["hover"]},
                        "hover": {
                            "oneOf": [
                                {"type": "null"},
                                {
                                    "type": "object",
                                    "additionalProperties": false,
                                    "properties": {
                                        "contents": {"type": "string"},
                                        "range": range
                                    },
                                    "required": ["contents"]
                                }
                            ]
                        }
                    },
                    "required": ["kind", "hover"]
                }
            ]
        })
    }

    fn timeout_ms(&self) -> Option<u64> {
        Some(self.config.timeout_ms)
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let raw = LspToolArgs {
            operation: arguments
                .get("operation")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            file_path: arguments
                .get("file_path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            line: arguments
                .get("line")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN),
            character: arguments
                .get("character")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN),
        };
        let input = parse_lsp_args(&raw).map_err(tool_args_error)?;
        let request = LspQueryRequest {
            operation: input.operation,
            file_path: input.file_path,
            position: input.position,
            workspace_root: context.working_dir.to_string_lossy().into_owned(),
        };
        let result = self
            .registry
            .query(&request, Some(&context.signal))
            .await
            .map_err(|error| ToolError::new(error.code, error.message))?;
        let (value, text) = match result {
            LspQueryResult::Locations {
                locations,
                resolved_workspace_uri,
            } => {
                let value = json!({
                    "kind": "locations",
                    "locations": locations
                        .iter()
                        .map(|location| json!({
                            "uri": location.uri,
                            "range": range_value(location.range),
                        }))
                        .collect::<Vec<_>>(),
                    "resolvedWorkspaceUri": resolved_workspace_uri,
                });
                let text = format_locations(
                    &locations,
                    &resolved_workspace_uri,
                    self.config.max_locations,
                    self.config.max_result_chars,
                );
                (value, text)
            }
            LspQueryResult::Hover { hover } => {
                let value = json!({
                    "kind": "hover",
                    "hover": hover.as_ref().map_or(Value::Null, hover_value),
                });
                let text = format_hover_result(hover.as_ref(), self.config.max_result_chars);
                (value, text)
            }
        };
        Ok(ToolOutput::new(
            value,
            vec![json!({"type": "text", "text": text})],
        ))
    }
}

fn tool_args_error(error: LspToolError) -> ToolError {
    ToolError::new("INVALID_ARGS", error.to_string())
}

fn range_value(range: LspRange) -> Value {
    json!({
        "start": {"line": range.start.line, "character": range.start.character},
        "end": {"line": range.end.line, "character": range.end.character},
    })
}

fn hover_value(hover: &dsh_lsp::LspHover) -> Value {
    let mut value = json!({"contents": hover.contents});
    if let Some(range) = hover.range {
        value["range"] = range_value(range);
    }
    value
}
