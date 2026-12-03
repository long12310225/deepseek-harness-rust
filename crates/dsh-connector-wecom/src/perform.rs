//! Check and QR-code binding operations over a scripted CLI control.
//!
//! Ports the operation half of `account.ts`.

use crate::account::{AccountError, AccountState, authorization_link, parse_auth_show};
use crate::presentation::{OperationKind, Phase};
use std::future::Future;
use std::pin::Pin;
use tokio_util::sync::CancellationToken;

/// The stream a CLI line arrived on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliStream {
    Stdout,
    Stderr,
}

/// The wecom-cli commands an operation runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WecomCommand {
    AuthInit,
    AuthStatus,
}

/// One finished CLI command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandResult {
    /// Exit code.
    pub exit_code: i32,
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
}

/// The host's CLI account seam.
pub trait AccountControl: Send + Sync {
    /// Move the operation to a phase.
    fn stage(&self, phase: Phase);
    /// Offer the QR-code page; returns whether it was trusted and accepted.
    fn offer(&self, url: String) -> bool;
    /// Publish the authorization the latest check observed.
    fn publish(&self, account: AccountState);
    /// Run one command, streaming each line before returning its result.
    fn run<'a>(
        &'a self,
        command: WecomCommand,
        args: &'a [String],
        cancellation: Option<&'a CancellationToken>,
        on_line: &'a mut (dyn FnMut(CliStream, &str) + Send),
    ) -> Pin<Box<dyn Future<Output = Result<CommandResult, AccountError>> + Send + 'a>>;
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

async fn check(
    control: &dyn AccountControl,
    cancellation: Option<&CancellationToken>,
) -> Result<AccountState, AccountError> {
    let run_args = args(&["auth", "show"]);
    let result = control
        .run(
            WecomCommand::AuthStatus,
            &run_args,
            cancellation,
            &mut |_, _| {},
        )
        .await?;
    let account = parse_auth_show(&result.stdout, result.exit_code)?;
    control.publish(account.clone());
    Ok(account)
}

async fn connect(
    control: &dyn AccountControl,
    cancellation: Option<&CancellationToken>,
) -> Result<(), AccountError> {
    control.stage(Phase::Authorizing);
    let run_args = args(&["auth", "init", "--noninteractive", "--no-browser"]);
    let init = control
        .run(
            WecomCommand::AuthInit,
            &run_args,
            cancellation,
            &mut |stream, line| {
                if stream == CliStream::Stdout
                    && let Some(link) = authorization_link(line)
                {
                    control.offer(link);
                }
            },
        )
        .await?;
    if init.exit_code != 0 {
        return Err(AccountError(format!(
            "wecom: auth init exited with {}",
            init.exit_code
        )));
    }
    control.stage(Phase::Checking);
    let account = check(control, cancellation).await?;
    if !matches!(account, AccountState::Authorized { .. }) {
        return Err(AccountError(
            "wecom: auth init left no authorization".to_owned(),
        ));
    }
    Ok(())
}

/// Carry out one account operation and publish the state each check observes.
///
/// # Errors
///
/// A command failure or an authorization that does not reach the target.
pub async fn perform(
    kind: OperationKind,
    control: &dyn AccountControl,
    cancellation: Option<&CancellationToken>,
) -> Result<(), AccountError> {
    match kind {
        OperationKind::Check => {
            check(control, cancellation).await?;
            Ok(())
        }
        OperationKind::Connect => connect(control, cancellation).await,
    }
}
