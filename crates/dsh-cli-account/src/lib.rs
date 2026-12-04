//! Connector CLI account runtime: one operation at a time, trusted
//! authorization links, credential-free failure reporting, localized text, and
//! runtime-context text.
//!
//! Ports the host-independent parts of
//! `packages/connector/cli-account/src/{runtime,types,text,context}.ts`.

#![forbid(unsafe_code)]

mod context;
mod error;
mod executor;
mod runtime;
mod text;
mod types;

pub use context::{CliPathContext, CliPlatform, cli_path_context_text};
pub use error::{CLI_ACCOUNT_BUSY, CLI_ACCOUNT_CANCELLED, CLI_ACCOUNT_DISPOSED, CliAccountError};
pub use executor::{ProcessExecutor, ProcessExecutorOptions};
pub use runtime::{
    CliAccountRuntime, CliAccountRuntimeConfig, CliOperationControl, failure_details,
};
pub use text::{account_text, fill};
pub use types::{
    CliAccountDictionaries, CliAccountPerform, CliAccountView, CliCommandExecutor,
    CliCommandFailure, CliCommandResult, CliLineSink, CliOperationOutcome, CliOperationResult,
    CliOperationView, CliRunOptions, CliStream,
};

#[cfg(test)]
mod tests;
