//! Credential-free connector account views and the CLI command seam.
//!
//! Ports the public shapes of `packages/connector/cli-account/src/{types,executor}.ts`.
//! Kinds, phases, and command identifiers are strings here instead of TypeScript
//! unions (D-044).

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::error::CliAccountError;

/// The last command a failed operation ran and its exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliCommandFailure {
    /// The plugin's identifier for the command.
    pub command: String,
    /// Observed exit code; null when no exit was observed.
    pub exit_code: Option<i32>,
}

impl CliCommandFailure {
    /// Diagnostic items a Plugins page failure shows.
    #[must_use]
    pub fn details(&self) -> Vec<String> {
        match self.exit_code {
            None => vec![self.command.clone()],
            Some(code) => vec![self.command.clone(), format!("exit {code}")],
        }
    }
}

/// Final outcome of one account operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliOperationOutcome {
    /// The operation returned without error.
    Succeeded,
    /// The operation returned an error.
    Failed,
    /// The caller or plugin disposal cancelled the operation.
    Cancelled,
}

/// One active operation as observers see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliOperationView {
    /// Operation identity.
    pub id: String,
    /// Requested operation.
    pub kind: String,
    /// Plugin phase, `checking`, or `cancelling`.
    pub phase: String,
    /// Whether the current phase may be cancelled.
    pub cancellable: bool,
    /// Offered trusted authorization link.
    pub authorization_url: Option<String>,
}

/// The last settled operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliOperationResult {
    /// Operation identity.
    pub id: String,
    /// Requested operation.
    pub kind: String,
    /// Final outcome.
    pub outcome: CliOperationOutcome,
    /// Last command and exit code, when the operation failed after running one.
    pub failure: Option<CliCommandFailure>,
}

/// The account, the active operation, and the last result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliAccountView<Account> {
    /// Credential-free account state.
    pub account: Account,
    /// The operation currently running.
    pub operation: Option<CliOperationView>,
    /// The last settled operation.
    pub result: Option<CliOperationResult>,
}

/// One command that ran to exit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliCommandResult {
    /// Exit code; null when the process ended without one.
    pub exit_code: Option<i32>,
    /// At most 1 MiB of stdout.
    pub stdout: String,
    /// The last 4 KiB of stderr.
    pub stderr: String,
}

/// Receives each output line as the command writes it.
pub type CliLineSink = Arc<dyn Fn(CliStream, &str) + Send + Sync>;

/// Which stream an output line came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// How long one command may run and who observes its output.
#[derive(Clone, Default)]
pub struct CliRunOptions {
    /// Whether the command waits for the user in a browser.
    pub awaits_user: bool,
    /// Receives each output line as the command writes it.
    pub on_line: Option<CliLineSink>,
}

/// A plugin's CLI command runner.
#[async_trait]
pub trait CliCommandExecutor: Send + Sync {
    /// Run one command to process exit and return its output.
    async fn run(
        &self,
        args: &[String],
        signal: &CancellationToken,
        options: CliRunOptions,
    ) -> Result<CliCommandResult, CliAccountError>;

    /// Abort owned commands and refuse later commands.
    async fn dispose(&self);

    /// Name a command for diagnostics.
    fn command_line(&self, args: &[String]) -> String;
}

/// A plugin's account operation body.
#[async_trait]
pub trait CliAccountPerform<Account>: Send + Sync {
    /// Carry out one operation.
    async fn perform(
        &self,
        kind: &str,
        control: &crate::runtime::CliOperationControl<Account>,
        signal: &CancellationToken,
    ) -> Result<(), ()>;
}

/// Localized dictionaries keyed by language, then dictionary key.
pub type CliAccountDictionaries = BTreeMap<String, BTreeMap<String, String>>;
