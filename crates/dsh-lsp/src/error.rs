//! Coded LSP failures shared by framing, connection, and the server host.
//!
//! Ports the `LspError` codes from `packages/lsp/lsp/src/index.ts` and the
//! framing module.

/// Every LSP error code this crate currently raises.
pub const LSP_ERROR_CODES: [&str; 19] = [
    "LSP_PROTOCOL_ERROR",
    "LSP_MESSAGE_TOO_LARGE",
    "LSP_SERVER_EXITED",
    "LSP_SERVER_ERROR",
    "LSP_SPAWN_FAILED",
    "LSP_UNSUPPORTED_ENCODING",
    "LSP_MALFORMED_RESPONSE",
    "LSP_UNSUPPORTED_OPERATION",
    "LSP_DISPOSED",
    "CANCELLED",
    "LSP_INVALID_PROVIDER",
    "LSP_CONFLICT",
    "LSP_UNAVAILABLE",
    "LSP_INVALID_CONFIG",
    "LSP_FILE_OUTSIDE_WORKSPACE",
    "FS_NOT_FOUND",
    "FS_NOT_DIRECTORY",
    "FS_TOO_LARGE",
    "FS_INVALID_UTF8",
];

/// A coded LSP failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct LspError {
    /// Stable machine code.
    pub code: &'static str,
    /// Human diagnostic.
    pub message: String,
}

impl LspError {
    /// A protocol violation on the server's byte stream.
    #[must_use]
    pub fn protocol(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_PROTOCOL_ERROR",
            message: message.into(),
        }
    }

    /// A framed body larger than the configured bound.
    #[must_use]
    pub fn too_large(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_MESSAGE_TOO_LARGE",
            message: message.into(),
        }
    }

    /// The server exited or stopped accepting input.
    #[must_use]
    pub fn server_exited(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_SERVER_EXITED",
            message: message.into(),
        }
    }

    /// The server answered a request with a JSON-RPC error.
    #[must_use]
    pub fn server_error(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_SERVER_ERROR",
            message: message.into(),
        }
    }

    /// The server process could not be started.
    #[must_use]
    pub fn spawn_failed(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_SPAWN_FAILED",
            message: message.into(),
        }
    }

    /// The server negotiated a position encoding this host does not support.
    #[must_use]
    pub fn unsupported_encoding(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_UNSUPPORTED_ENCODING",
            message: message.into(),
        }
    }

    /// The server's result payload did not match the protocol shape.
    #[must_use]
    pub fn malformed_response(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_MALFORMED_RESPONSE",
            message: message.into(),
        }
    }

    /// The server does not advertise the requested operation or transient sync.
    #[must_use]
    pub fn unsupported_operation(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_UNSUPPORTED_OPERATION",
            message: message.into(),
        }
    }

    /// The instance was disposed.
    #[must_use]
    pub fn disposed() -> Self {
        Self {
            code: "LSP_DISPOSED",
            message: "LSP instance was disposed".to_owned(),
        }
    }

    /// The caller cancelled the query.
    #[must_use]
    pub fn cancelled(message: impl Into<String>) -> Self {
        Self {
            code: "CANCELLED",
            message: message.into(),
        }
    }

    /// A provider registration was malformed.
    #[must_use]
    pub fn invalid_provider(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_INVALID_PROVIDER",
            message: message.into(),
        }
    }

    /// A provider id or extension is already reserved.
    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_CONFLICT",
            message: message.into(),
        }
    }

    /// No provider handles the queried file.
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_UNAVAILABLE",
            message: message.into(),
        }
    }

    /// A provider or tool configuration value is invalid.
    #[must_use]
    pub fn invalid_config(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_INVALID_CONFIG",
            message: message.into(),
        }
    }

    /// A query source resolves outside its workspace.
    #[must_use]
    pub fn file_outside_workspace(message: impl Into<String>) -> Self {
        Self {
            code: "LSP_FILE_OUTSIDE_WORKSPACE",
            message: message.into(),
        }
    }

    /// Build a failure with any stable code, including the filesystem codes a
    /// host source reports (`FS_NOT_FOUND`, `FS_NOT_DIRECTORY`, `FS_TOO_LARGE`,
    /// `FS_INVALID_UTF8`).
    #[must_use]
    pub fn coded(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
