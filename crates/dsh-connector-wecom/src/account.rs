//! Check and QR-code binding of the wecom-cli bot that the user's terminal
//! shares.
//!
//! Ports the parsing half of `account.ts`.

use serde::Serialize;

/// The CLI's authorization as the latest `auth show` reported it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum AccountState {
    /// Authorization has not been read yet.
    Unchecked,
    /// The upstream guides are missing and their download did not finish.
    NotInstalled,
    /// No bot is authorized.
    Unauthorized,
    /// A bound bot authorizes the CLI.
    Authorized {
        /// Bound bot id, when the CLI reports one.
        #[serde(rename = "botId", skip_serializing_if = "Option::is_none")]
        bot_id: Option<String>,
    },
}

/// An unreadable `auth show` output.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AccountError(pub String);

/// Read `wecom-cli auth show` output.
///
/// # Errors
///
/// A nonzero exit or an unknown status line.
pub fn parse_auth_show(stdout: &str, exit_code: i32) -> Result<AccountState, AccountError> {
    let status = status_line(stdout);
    if exit_code != 0 || status.is_none() {
        return Err(AccountError(format!(
            "wecom: auth show exited with {exit_code} or printed an unknown status"
        )));
    }
    match status {
        Some("authorized") => Ok(AccountState::Authorized {
            bot_id: bot_line(stdout),
        }),
        _ => Ok(AccountState::Unauthorized),
    }
}

fn status_line(stdout: &str) -> Option<&'static str> {
    for line in stdout.lines() {
        let trimmed = line.trim_end_matches([' ', '\t']);
        if let Some(rest) = trimmed.strip_prefix("Status:") {
            return match rest.trim_matches([' ', '\t']) {
                "authorized" => Some("authorized"),
                "unauthorized" => Some("unauthorized"),
                _ => None,
            };
        }
    }
    None
}

fn bot_line(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim_end_matches([' ', '\t']);
        if let Some(rest) = trimmed.strip_prefix("Bot ID:") {
            let id = rest.trim_matches([' ', '\t']);
            if !id.is_empty() && !id.chars().any(char::is_whitespace) {
                return Some(id.to_owned());
            }
        }
    }
    None
}

/// The first `https://` QR-code page link on a stdout line.
#[must_use]
pub fn authorization_link(line: &str) -> Option<String> {
    let line = line.trim();
    if !line.starts_with("https://") || line.chars().any(char::is_whitespace) {
        return None;
    }
    Some(line.to_owned())
}
