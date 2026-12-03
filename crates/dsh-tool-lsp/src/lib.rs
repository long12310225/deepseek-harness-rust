//! Pure formatting and coordinate conversion for the model-facing `lsp` tool.
//!
//! Ports `packages/lsp/tool-lsp/src/render.ts`: one-based↔zero-based UTF-16
//! cursor conversion, workspace-relative `file:` rendering, result capping, and
//! UI presentation. The tool registration, workspace lookup, and provider query
//! live in the host that mounts this module.

#![forbid(unsafe_code)]

mod render;
mod tool;

pub use render::{
    DEFAULT_MAX_LOCATIONS, DEFAULT_MAX_RESULT_CHARS, GenericCallView, LSP_OPERATIONS, LspToolArgs,
    LspToolError, LspToolInput, PresentLocation, format_hover, format_hover_result,
    format_locations, parse_lsp_args, present_lsp_call, render_uri,
};
pub use tool::{DEFAULT_LSP_TOOL_TIMEOUT_MS, LSP_PROMPT_TEXT, LspTool, LspToolConfig};

#[cfg(test)]
mod tests;
