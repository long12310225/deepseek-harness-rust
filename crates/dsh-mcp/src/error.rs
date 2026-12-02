//! MCP failures and their model-facing codes and text.
//!
//! Codes follow the oracle package `@deepseek-ai/dsh-mcp-client`
//! (`src/diagnostic.ts`): local failures use `MCP_*` local codes and request
//! failures use the tool-error codes. Model-facing messages mirror the oracle
//! where that text is stable.

use dsh_tools::ToolError;

/// The connection generation closed; outcomes of in-flight requests are unknown.
pub const MCP_CONNECTION_CLOSED: &str = "MCP_CONNECTION_CLOSED";
/// A startup, operation, or cleanup budget elapsed.
pub const MCP_TIMEOUT: &str = "MCP_TIMEOUT";
/// Server instructions exceed `maxInstructionBytes`.
pub const MCP_INSTRUCTIONS_TOO_LARGE: &str = "MCP_INSTRUCTIONS_TOO_LARGE";
/// A foreign registration occupies the server's tool namespace.
pub const MCP_TOOL_REGISTRATION_FAILED: &str = "MCP_TOOL_REGISTRATION_FAILED";
/// The server answered the tool call with an `isError` result.
pub const MCP_TOOL_ERROR: &str = "MCP_TOOL_ERROR";
/// The tool requires task-based execution, which this bridge does not support.
pub const MCP_UNSUPPORTED_TASK_EXECUTION: &str = "MCP_UNSUPPORTED_TASK_EXECUTION";
/// The server's result violates the MCP result schema or its advertised output schema.
pub const MCP_INVALID_RESULT: &str = "MCP_INVALID_RESULT";
/// The server was not connected, or refused the request for its session; the tool did not run.
pub const MCP_SERVER_UNAVAILABLE: &str = "MCP_SERVER_UNAVAILABLE";
/// Any other protocol or SDK failure; the message carries the JSON-RPC or SDK code.
pub const MCP_REQUEST_FAILED: &str = "MCP_REQUEST_FAILED";

/// One MCP failure.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// Process launch failed.
    #[error("mcp launch: {0}")]
    Launch(#[from] std::io::Error),
    /// Wire framing, JSON parsing, or an unexpected message failed.
    #[error("mcp wire: {0}")]
    Wire(String),
    /// The server closed the connection mid-request.
    #[error("mcp connection closed")]
    Closed,
    /// The request deadline elapsed; the outcome is unknown.
    #[error("mcp timeout")]
    Timeout,
    /// The server was not connected; the request did not run.
    #[error("{0}")]
    Unavailable(String),
    /// The server returned a JSON-RPC error.
    #[error("mcp server error: {code}: {message}")]
    Server {
        /// JSON-RPC error code.
        code: i64,
        /// JSON-RPC error message.
        message: String,
    },
    /// The server returned a value outside the MCP result schema.
    #[error("mcp invalid result: {0}")]
    InvalidResult(String),
    /// A local failure with an explicit oracle code, such as `MCP_TIMEOUT`.
    #[error("{message}")]
    Local {
        /// One of the local `MCP_*` codes.
        code: &'static str,
        /// Diagnostic text.
        message: String,
    },
    /// A server listed one raw tool name more than once.
    #[error(
        "mcp-client({server}): server listed tool \"{tool}\" more than once — invalid tool list"
    )]
    DuplicateTool {
        /// Server namespace.
        server: String,
        /// Repeated raw name.
        tool: String,
    },
    /// Server instructions exceed the configured byte cap.
    #[error("mcp-client({server}): server instructions exceed maxInstructionBytes ({max})")]
    InstructionsTooLarge {
        /// Server namespace.
        server: String,
        /// Configured cap.
        max: usize,
    },
    /// The configured transport is not implemented by this port.
    #[error("mcp-client({server}): {transport} transport is not implemented in the Rust port")]
    UnsupportedTransport {
        /// Server namespace.
        server: String,
        /// Transport name.
        transport: &'static str,
    },
    /// On-demand tool loading is not implemented by this port.
    #[error("mcp-client({server}): on-demand tool loading is not implemented in the Rust port")]
    UnsupportedToolLoading {
        /// Server namespace.
        server: String,
    },
    /// A configuration field failed validation.
    #[error("{0}")]
    Config(String),
}

impl McpError {
    /// The oracle error code for this failure.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Launch(_) | Self::Wire(_) | Self::Server { .. } => MCP_REQUEST_FAILED,
            Self::Closed => MCP_CONNECTION_CLOSED,
            Self::Timeout => MCP_TIMEOUT,
            Self::Unavailable(_) => MCP_SERVER_UNAVAILABLE,
            Self::InvalidResult(_) => MCP_INVALID_RESULT,
            Self::Local { code, .. } => code,
            Self::DuplicateTool { .. } | Self::Config(_) | Self::UnsupportedToolLoading { .. } => {
                MCP_TOOL_REGISTRATION_FAILED
            }
            Self::InstructionsTooLarge { .. } => MCP_INSTRUCTIONS_TOO_LARGE,
            Self::UnsupportedTransport { .. } => MCP_REQUEST_FAILED,
        }
    }

    /// Whether this failure means the transport is gone, so the client must be dropped.
    #[must_use]
    pub fn is_transport_failure(&self) -> bool {
        matches!(
            self,
            Self::Launch(_) | Self::Wire(_) | Self::Closed | Self::Timeout
        )
    }

    /// The standard "server is disconnected" failure for one server.
    #[must_use]
    pub fn disconnected(server: &str) -> Self {
        Self::Unavailable(format!("mcp-client({server}): server is disconnected"))
    }

    /// Convert this failure into a model-facing tool error.
    ///
    /// `operation` names the request the oracle would report, such as
    /// `tool "echo"` or `resources/read`.
    #[must_use]
    pub fn to_tool_error(&self, operation: &str) -> ToolError {
        match self {
            Self::Unavailable(message) => ToolError::new(MCP_SERVER_UNAVAILABLE, message.clone()),
            Self::Closed => ToolError::new(
                MCP_CONNECTION_CLOSED,
                format!("MCP {operation} failed: CONNECTION_CLOSED: Connection closed"),
            ),
            Self::Timeout => ToolError::new(
                MCP_TIMEOUT,
                format!("MCP {operation} failed: REQUEST_TIMEOUT: Request timed out"),
            ),
            Self::Server { code, message } => ToolError::new(
                MCP_REQUEST_FAILED,
                format!("MCP {operation} failed: JSON-RPC error {code}: {message}"),
            ),
            Self::Wire(detail) => ToolError::new(
                MCP_REQUEST_FAILED,
                format!("MCP {operation} failed: Error: {detail}"),
            ),
            Self::Launch(error) => ToolError::new(
                MCP_REQUEST_FAILED,
                format!("MCP {operation} failed: Error: {error}"),
            ),
            Self::InvalidResult(reason) => ToolError::new(MCP_INVALID_RESULT, reason.clone()),
            Self::Local { code, message } => ToolError::new(*code, message.clone()),
            Self::DuplicateTool { .. }
            | Self::Config(_)
            | Self::UnsupportedTransport { .. }
            | Self::UnsupportedToolLoading { .. } => ToolError::new(self.code(), self.to_string()),
            Self::InstructionsTooLarge { .. } => {
                ToolError::new(MCP_INSTRUCTIONS_TOO_LARGE, self.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_request_failures_like_the_oracle() {
        let json_rpc = McpError::Server {
            code: -32602,
            message: "Invalid params".to_owned(),
        };
        let failure = json_rpc.to_tool_error("tool \"remote\"");
        assert_eq!(failure.code, MCP_REQUEST_FAILED);
        assert_eq!(
            failure.message,
            "MCP tool \"remote\" failed: JSON-RPC error -32602: Invalid params"
        );

        let timeout = McpError::Timeout.to_tool_error("tool \"slow\"");
        assert_eq!(timeout.code, MCP_TIMEOUT);
        assert_eq!(
            timeout.message,
            "MCP tool \"slow\" failed: REQUEST_TIMEOUT: Request timed out"
        );

        let closed = McpError::Closed.to_tool_error("resources/read");
        assert_eq!(closed.code, MCP_CONNECTION_CLOSED);
        assert_eq!(
            closed.message,
            "MCP resources/read failed: CONNECTION_CLOSED: Connection closed"
        );

        let disconnected = McpError::disconnected("srv").to_tool_error("tool \"echo\"");
        assert_eq!(disconnected.code, MCP_SERVER_UNAVAILABLE);
        assert_eq!(
            disconnected.message,
            "mcp-client(srv): server is disconnected"
        );
    }
}
