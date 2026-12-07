//! Coded failures of the plugin bridge (RULES: errors carry stable codes).

use dsh_tools::ToolError;
use serde_json::Value;

/// Facts about a failed package run that the plugin page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFailureDetails {
    /// Process exit code, when the run ended.
    pub exit_code: Option<i64>,
    /// Whether `output` dropped earlier bytes.
    pub truncated: bool,
    /// Pending `allowBuilds` keys that need explicit approval.
    pub pending_builds: Vec<String>,
}

/// Failure raised while starting, driving, or stopping the sidecar.
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// The sidecar process could not be started.
    #[error("cannot spawn the plugin host {command}: {message}")]
    Spawn {
        /// Executable that was started.
        command: String,
        /// Operating-system diagnostic.
        message: String,
    },
    /// The sidecar is not running (exited, or never started).
    #[error("the plugin host is not running")]
    Closed,
    /// The sidecar exited while the operation was in flight.
    #[error("the plugin host exited: {status}")]
    Crashed {
        /// Exit status text (`code 7`, `signal`, `unknown`).
        status: String,
    },
    /// The sidecar did not answer within the deadline.
    #[error("the plugin host did not answer {method} within {timeout_ms}ms")]
    Timeout {
        /// Method that timed out.
        method: String,
        /// Deadline in milliseconds.
        timeout_ms: u64,
    },
    /// The sidecar answered with a JSON-RPC error.
    #[error("{}", .0.describe())]
    Rpc(Box<RpcFailure>),
    /// The handshake completed with an unusable answer.
    #[error("plugin host handshake failed: {message}")]
    Handshake {
        /// What was wrong.
        message: String,
        /// Startup findings the sidecar reported alongside the failure.
        diagnostics: Vec<String>,
    },
    /// A frame on the wire did not match the contract.
    #[error("the plugin host sent an invalid frame: {message}")]
    Protocol {
        /// What was wrong.
        message: String,
    },
    /// The profile tree could not be composed or mounted.
    #[error("plugin tree failed to load: {message}")]
    Tree {
        /// The sidecar's diagnostic.
        message: String,
        /// Startup findings that explain the failure.
        diagnostics: Vec<String>,
    },
    /// A package-manager operation failed.
    #[error("plugin install failed: {message}")]
    Install {
        /// The sidecar's diagnostic.
        message: String,
        /// Captured package-manager output.
        output: Option<String>,
        /// Management code the sidecar reported (`invalid-spec`, `ambiguous-install`, ...).
        code: Option<String>,
        /// Classified package-manager failure kind (`not-found`, `network`, ...).
        kind: Option<String>,
        /// Exit status, truncation, and pending build approvals.
        details: Box<InstallFailureDetails>,
        /// JSON-RPC error code.
        rpc_code: i64,
    },
    /// Reinstalling the profile failed.
    #[error("plugin repair failed: {message}")]
    Repair {
        /// The sidecar's diagnostic.
        message: String,
        /// Captured package-manager output.
        output: Option<String>,
        /// Management code the sidecar reported.
        code: Option<String>,
        /// Classified package-manager failure kind.
        kind: Option<String>,
        /// JSON-RPC error code.
        rpc_code: i64,
    },
}

/// One JSON-RPC error the sidecar returned.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcFailure {
    /// Method that failed.
    pub method: String,
    /// JSON-RPC error code.
    pub code: i64,
    /// Human-readable message.
    pub message: String,
    /// Structured detail: a plugin failure's code, message, and reason.
    pub data: Option<Value>,
}

impl RpcFailure {
    /// One-line description used as the failure's Display.
    #[must_use]
    pub fn describe(&self) -> String {
        format!("{} failed ({}): {}", self.method, self.code, self.message)
    }
}

impl BridgeError {
    /// Stable machine code for logs, session events, and tool failures.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Spawn { .. } => "PLUGIN_HOST_SPAWN_FAILED",
            Self::Closed => "PLUGIN_HOST_CLOSED",
            Self::Crashed { .. } => "PLUGIN_HOST_CRASHED",
            Self::Timeout { .. } => "PLUGIN_HOST_TIMEOUT",
            Self::Rpc(_) => "PLUGIN_HOST_RPC_FAILED",
            Self::Handshake { .. } => "PLUGIN_HOST_HANDSHAKE_FAILED",
            Self::Protocol { .. } => "PLUGIN_HOST_PROTOCOL",
            Self::Tree { .. } => "PLUGIN_TREE_FAILED",
            Self::Install { .. } => "PLUGIN_INSTALL_FAILED",
            Self::Repair { .. } => "PLUGIN_REPAIR_FAILED",
        }
    }

    /// The JSON-RPC code the sidecar used, when this failure came from a frame.
    #[must_use]
    pub fn rpc_code(&self) -> Option<i64> {
        match self {
            Self::Rpc(failure) => Some(failure.code),
            Self::Install { rpc_code, .. } | Self::Repair { rpc_code, .. } => Some(*rpc_code),
            _ => None,
        }
    }

    /// Startup findings that accompany this failure.
    #[must_use]
    pub fn diagnostics(&self) -> &[String] {
        match self {
            Self::Handshake { diagnostics, .. } | Self::Tree { diagnostics, .. } => diagnostics,
            _ => &[],
        }
    }

    /// Project this failure onto the tool pipeline's error type.
    #[must_use]
    pub fn to_tool_error(&self, operation: &str) -> ToolError {
        ToolError::new(self.code(), format!("{operation}: {self}"))
    }
}

/// One failure a Rust-hosted service returns to a `service/invoke` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceError {
    /// Stable code (`SERVICE_NOT_FOUND`, or a service-specific code).
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

impl ServiceError {
    /// Build one failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// The failure for a service name the host never registered.
    #[must_use]
    pub fn not_found(service: &str) -> Self {
        Self::new(
            "SERVICE_NOT_FOUND",
            format!("no host service named \"{service}\""),
        )
    }
}
