//! Language Server Protocol support: stdio framing and, in later units, the
//! JSON-RPC connection, server host, and translation layers.
//!
//! Ports `packages/lsp/lsp-stdio`. This crate currently holds the base-protocol
//! framing (`Content-Length`-delimited JSON-RPC over bytes).

#![forbid(unsafe_code)]

mod connection;
mod error;
mod framing;
mod instance;
mod process;
mod provider;
mod registry;
mod seam;
mod translate;

pub use connection::{
    ConnectionConfig, DefaultServerRequests, LspConnection, ServerRequestHandler,
};
pub use error::{LSP_ERROR_CODES, LspError};
pub use framing::{MAX_HEADER_BYTES, MessageDecoder, encode_message};
pub use instance::{HostSource, InstanceSpec, LspInstance};
pub use process::{LspProcess, LspProcessSpec};
pub use provider::{
    LocalLspComposition, LocalLspConfig, LocalLspProvider, LocalLspServers, MAX_TIMER_DELAY_MS,
    compose_local_servers, resolve_executable,
};
pub use registry::{LspProvider, LspRegistration, LspRegistry, final_extension};
pub use seam::{
    LspHover, LspLocation, LspOperation, LspPosition, LspProviderQuery, LspQueryRequest,
    LspQueryResult, LspRange,
};
pub use translate::{
    initialize_capabilities, negotiate_position_encoding, normalize_hover, normalize_locations,
    request_method, supports_operation, supports_transient_open,
};

#[cfg(test)]
mod tests;
