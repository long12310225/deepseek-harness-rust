//! MCP client, server registry, tool discovery, and resources.
//!
//! This crate ports the pinned oracle packages `@deepseek-ai/dsh-mcp-client`
//! (one connection per configured server, server-qualified tool names, result
//! projection, instructions), `@deepseek-ai/dsh-mcp-resources` (the three
//! shared resource tools and the server-name prompt section), and the
//! configuration surface of `@deepseek-ai/dsh-mcp-manager` (a server name is
//! unique inside one registration scope).
//!
//! Model-facing text that the oracle pins is mirrored byte for byte: tool
//! names (`mcp__<serverName>__<rawName>`), the diagnostic projection of MCP
//! content blocks, `isError` handling, the resource renderer, and the failure
//! messages for disconnects, JSON-RPC errors, timeouts, duplicates, and
//! oversized instructions.
//!
//! Port boundaries are explicit:
//!
//! - Both stdio and streamable HTTP transports are implemented.
//! - On-demand tool loading uses the oracle's `load_tools` loader and prompt
//!   catalog; the loader adds tools to the shared [`dsh_tools::ToolRegistry`].
//! - Automatic reconnect uses the configured backoff; tools from the last
//!   generation stay listed until a new generation publishes.
//! - Images are not admitted to durable model context (there is no attachment
//!   seam in this crate yet), so every image projects the oracle's unadmitted
//!   diagnostic text.
//!
//! # Deployment seam
//!
//! The oracle reads its servers from the Cordis profile, which this port has no
//! source for yet (Wave 7). The Rust binary therefore accepts the same
//! `mcp-client` configuration as JSON: when `DSH_MCP_CONFIG` names a file, the
//! CLI parses it with [`parse_server_configs_json`], connects every server, and
//! registers its tools and the shared resource tools; when the variable is
//! unset it registers nothing and changes nothing else. See `compat/README.md`.

#![forbid(unsafe_code)]

mod client;
mod config;
mod error;
mod http;
mod naming;
mod oauth;
mod registry;
mod resources;
mod tool;
mod tool_loading;

pub use client::{
    CLIENT_PROTOCOL_VERSION, DEFAULT_REQUEST_TIMEOUT_MS, McpClient, McpToolInfo,
    ServerCapabilities, ServerInfo, child_env, scrub_env, should_scrub_env,
};
pub use config::{
    DEFAULT_CATALOG_DESCRIPTION_MAX_LENGTH, DEFAULT_CLOSE_TIMEOUT_MS,
    DEFAULT_MAX_INSTRUCTION_BYTES, DEFAULT_TOOL_CALL_TIMEOUT_MS, MAX_TIMER_DELAY_MS,
    McpServerConfig, McpTransport, ReconnectConfig, ResolvedReconnectPolicy,
    SERVER_NAME_MAX_LENGTH, ToolLoading, is_valid_server_name, parse_server_configs,
    parse_server_configs_json, resolve_reconnect_policy,
};
pub use error::{
    MCP_CONNECTION_CLOSED, MCP_INSTRUCTIONS_TOO_LARGE, MCP_INVALID_RESULT, MCP_REQUEST_FAILED,
    MCP_SERVER_UNAVAILABLE, MCP_TIMEOUT, MCP_TOOL_ERROR, MCP_TOOL_REGISTRATION_FAILED,
    MCP_UNSUPPORTED_TASK_EXECUTION, McpError,
};
pub use http::StreamableHttpTransport;
pub use naming::{MAX_PUBLIC_NAME_LENGTH, public_tool_name};
pub use oauth::OAuthTokenSource;
pub use registry::{
    FailedReason, McpCloseResult, McpRegistry, McpServer, McpServerStatus, ResourceRequest,
    attributed_instructions, instructions_retirement, unregister_tools,
};
pub use resources::{
    LIST_RESOURCE_TEMPLATES, LIST_RESOURCES, McpResourceTool, READ_RESOURCE,
    RESOURCE_SERVERS_RETIREMENT, RESOURCE_SERVERS_SECTION, render_resource_result,
    resource_servers_section, resource_tools,
};
pub use tool::{DiscoveredTool, McpTool, canonical_output_schema, extract_text, project_content};
pub use tool_loading::{LOADER_RAW_NAME, McpToolLoader, loader_name, on_demand_catalog};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    fn node() -> String {
        std::env::var("NODE").unwrap_or_else(|_| "node".to_owned())
    }

    #[tokio::test]
    async fn initializes_lists_and_calls_tools() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("mock-server.mjs");
        let config = McpServerConfig::stdio("mock", node())
            .with_args(vec![script.to_string_lossy().into_owned()]);
        let mut client = McpClient::connect(&config).await.expect("connect");
        let tools = client.list_tools().await.expect("list");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");
        let result = client
            .call_tool("echo", &json!({"text": "hello"}), 60_000)
            .await
            .expect("call");
        assert_eq!(result["content"][0]["text"], "hello");
        assert!(client.close_with_timeout(5_000).await);
    }
}
