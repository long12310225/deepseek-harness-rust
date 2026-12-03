//! Check, connection, and sign-out operations over a scripted CLI control.
//!
//! Ports the operation half of `account.ts` without owning the subprocess.

use crate::account::{
    AccountError, AccountState, Check, LoginEvent, config_link, login_accepted, login_event,
    parse_not_configured, parse_status,
};
use crate::presentation::FeishuPhase;
use std::future::Future;
use std::pin::Pin;
use tokio_util::sync::CancellationToken;

/// The stream a CLI line arrived on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliStream {
    Stdout,
    Stderr,
}

/// The lark-cli commands an operation runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeishuCommand {
    ConfigInit,
    AuthStatus,
    AuthLogin,
    AuthLogout,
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

/// The host's CLI account seam: stage, offer, publish, and run.
pub trait AccountControl: Send + Sync {
    /// Move the operation to a phase.
    fn stage(&self, phase: FeishuPhase);
    /// Offer a URL to the browser; returns whether it was trusted and accepted.
    fn offer(&self, url: String) -> bool;
    /// Publish the account the latest check observed.
    fn publish(&self, account: AccountState);
    /// Run one command, streaming each line before returning its result.
    fn run<'a>(
        &'a self,
        command: FeishuCommand,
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
) -> Result<Check, AccountError> {
    let run_args = args(&["auth", "status", "--verify", "--json"]);
    let result = control
        .run(
            FeishuCommand::AuthStatus,
            &run_args,
            cancellation,
            &mut |_, _| {},
        )
        .await?;
    if result.exit_code != 0 {
        if parse_not_configured(&result.stderr) {
            let account = AccountState::Unconfigured;
            control.publish(account.clone());
            return Ok(Check {
                account,
                open_id: None,
            });
        }
        return Err(AccountError("feishu: auth status failed".to_owned()));
    }
    let check = parse_status(&result.stdout)?;
    control.publish(check.account.clone());
    Ok(check)
}

async fn link_app(
    control: &dyn AccountControl,
    cancellation: Option<&CancellationToken>,
) -> Result<(), AccountError> {
    control.stage(FeishuPhase::Configuring);
    let mut offered = false;
    let run_args = args(&["config", "init", "--new"]);
    let setup = control
        .run(
            FeishuCommand::ConfigInit,
            &run_args,
            cancellation,
            &mut |stream, line| {
                if stream == CliStream::Stderr
                    && !offered
                    && let Some(link) = config_link(line)
                {
                    offered = control.offer(link);
                }
            },
        )
        .await?;
    if setup.exit_code != 0 {
        return Err(AccountError("feishu: config init failed".to_owned()));
    }
    control.stage(FeishuPhase::Checking);
    if check(control, cancellation).await?.account == AccountState::Unconfigured {
        return Err(AccountError("feishu: config init left no app".to_owned()));
    }
    Ok(())
}

async fn sign_in(
    control: &dyn AccountControl,
    cancellation: Option<&CancellationToken>,
) -> Result<(), AccountError> {
    control.stage(FeishuPhase::Authorizing);
    let mut complete: Option<LoginEvent> = None;
    let mut line_error: Option<AccountError> = None;
    let run_args = args(&["auth", "login", "--json"]);
    let login = control
        .run(
            FeishuCommand::AuthLogin,
            &run_args,
            cancellation,
            &mut |stream, line| {
                if stream != CliStream::Stdout || !line.starts_with('{') {
                    return;
                }
                match login_event(line) {
                    Ok(Some(LoginEvent::Link(url))) => {
                        control.offer(url);
                    }
                    Ok(Some(event @ LoginEvent::Complete { .. })) => complete = Some(event),
                    Ok(None) => {}
                    Err(error) => line_error = Some(error),
                }
            },
        )
        .await?;
    if let Some(error) = line_error {
        return Err(error);
    }
    if !login_accepted(login.exit_code, complete.as_ref()) {
        return Err(AccountError(
            "feishu: auth login did not complete".to_owned(),
        ));
    }
    control.stage(FeishuPhase::Verifying);
    let found = check(control, cancellation).await?;
    let expected = match complete {
        Some(LoginEvent::Complete { user_open_id, .. }) => user_open_id,
        _ => {
            return Err(AccountError(
                "feishu: auth login did not complete".to_owned(),
            ));
        }
    };
    if !matches!(found.account, AccountState::Connected { .. })
        || found.open_id.as_deref() != Some(expected.as_str())
    {
        return Err(AccountError("feishu: sign-in did not verify".to_owned()));
    }
    Ok(())
}

async fn sign_out(
    control: &dyn AccountControl,
    cancellation: Option<&CancellationToken>,
) -> Result<(), AccountError> {
    control.stage(FeishuPhase::SigningOut);
    let run_args = args(&["auth", "logout", "--json"]);
    let result = control
        .run(
            FeishuCommand::AuthLogout,
            &run_args,
            cancellation,
            &mut |_, _| {},
        )
        .await?;
    if result.exit_code != 0 {
        return Err(AccountError("feishu: auth logout failed".to_owned()));
    }
    check(control, cancellation).await?;
    Ok(())
}

/// Carry out one account operation and publish the account each check observes.
///
/// # Errors
///
/// A command failure, unexpected JSON, or an account that does not reach the
/// operation's target.
pub async fn perform(
    kind: crate::presentation::FeishuOperationKind,
    control: &dyn AccountControl,
    cancellation: Option<&CancellationToken>,
) -> Result<(), AccountError> {
    match kind {
        crate::presentation::FeishuOperationKind::Check => {
            check(control, cancellation).await?;
            Ok(())
        }
        crate::presentation::FeishuOperationKind::LinkApp => link_app(control, cancellation).await,
        crate::presentation::FeishuOperationKind::SignIn => sign_in(control, cancellation).await,
        crate::presentation::FeishuOperationKind::SignOut => sign_out(control, cancellation).await,
    }
}
