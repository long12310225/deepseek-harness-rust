//! Check, connection, and sign-out wire facts for the CLI's default Feishu
//! account.
//!
//! Ports `account.ts` up to the operation controller boundary.

use serde::Serialize;
use serde_json::Value;

const SIGNED_OUT_STATUSES: [&str; 3] = ["missing", "not_configured", "needs_refresh"];

/// The CLI's default account as the latest check observed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum AccountState {
    /// The account has not been read yet.
    Unchecked,
    /// lark-cli is missing and its download did not finish.
    NotInstalled,
    /// No app is configured.
    Unconfigured,
    /// An app is configured but no user is signed in.
    SignedOut {
        /// Configured app identity.
        #[serde(rename = "appId")]
        app_id: String,
    },
    /// The user's verification did not pass.
    Unverified {
        /// Configured app identity.
        #[serde(rename = "appId")]
        app_id: String,
    },
    /// A verified user is signed in.
    Connected {
        /// Configured app identity.
        #[serde(rename = "appId")]
        app_id: String,
        /// Display name, when the CLI reports one.
        #[serde(rename = "userName", skip_serializing_if = "Option::is_none")]
        user_name: Option<String>,
    },
}

/// One check's account and the signed-in user's id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Observed account.
    pub account: AccountState,
    /// Open id, when the status reported one.
    pub open_id: Option<String>,
}

/// An event the sign-in stream emits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginEvent {
    /// A device-authorization link to open.
    Link(String),
    /// The authorization completed; `missing` lists ungranted permissions.
    Complete {
        /// Signed-in user's open id.
        user_open_id: String,
        /// Ungranted permissions.
        missing: Vec<String>,
    },
}

/// A wire shape the account parser refuses.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AccountError(pub String);

/// Whether a nonzero `config init` refusal is the "not configured" status.
#[must_use]
pub fn parse_not_configured(stderr: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(stderr) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    object.get("ok") == Some(&Value::Bool(false))
        && object
            .get("error")
            .and_then(Value::as_object)
            .and_then(|error| error.get("subtype"))
            .and_then(Value::as_str)
            == Some("not_configured")
}

/// Read one successful `auth status --verify --json` body.
///
/// # Errors
///
/// `feishu: auth status failed` for a malformed status.
pub fn parse_status(stdout: &str) -> Result<Check, AccountError> {
    let value: Value = serde_json::from_str(stdout)
        .map_err(|_| AccountError("feishu: auth status failed".to_owned()))?;
    let object = value
        .as_object()
        .ok_or_else(|| AccountError("feishu: auth status failed".to_owned()))?;
    let app_id = object
        .get("appId")
        .and_then(Value::as_str)
        .filter(|app| !app.is_empty())
        .ok_or_else(|| AccountError("feishu: auth status failed".to_owned()))?;
    let user = object
        .get("identities")
        .and_then(Value::as_object)
        .and_then(|identities| identities.get("user"))
        .and_then(Value::as_object)
        .ok_or_else(|| AccountError("feishu: auth status failed".to_owned()))?;
    let status = user
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| AccountError("feishu: auth status failed".to_owned()))?;
    let available = user
        .get("available")
        .and_then(Value::as_bool)
        .ok_or_else(|| AccountError("feishu: auth status failed".to_owned()))?;
    let verified = match user.get("verified") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => return Err(AccountError("feishu: auth status failed".to_owned())),
    };
    let user_name = match user.get("userName") {
        None => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => return Err(AccountError("feishu: auth status failed".to_owned())),
    };
    let open_id = match user.get("openId") {
        None => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => return Err(AccountError("feishu: auth status failed".to_owned())),
    };
    let account = if available && verified == Some(true) {
        AccountState::Connected {
            app_id: app_id.to_owned(),
            user_name,
        }
    } else if SIGNED_OUT_STATUSES.contains(&status) {
        AccountState::SignedOut {
            app_id: app_id.to_owned(),
        }
    } else {
        AccountState::Unverified {
            app_id: app_id.to_owned(),
        }
    };
    Ok(Check { account, open_id })
}

/// Parse one sign-in stream line; non-events yield `None`.
///
/// # Errors
///
/// `feishu: auth login did not complete` when a line starts JSON but is
/// malformed.
pub fn login_event(line: &str) -> Result<Option<LoginEvent>, AccountError> {
    if !line.starts_with('{') {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(line)
        .map_err(|_| AccountError("feishu: auth login did not complete".to_owned()))?;
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    match object.get("event").and_then(Value::as_str) {
        Some("device_authorization") => Ok(object
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .map(|link| LoginEvent::Link(link.to_owned()))),
        Some("authorization_complete") => {
            let user_open_id = object
                .get("user_open_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| AccountError("feishu: auth login did not complete".to_owned()))?;
            let missing = match object.get("missing") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(values)) => values
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            AccountError("feishu: auth login did not complete".to_owned())
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => {
                    return Err(AccountError(
                        "feishu: auth login did not complete".to_owned(),
                    ));
                }
            };
            Ok(Some(LoginEvent::Complete {
                user_open_id: user_open_id.to_owned(),
                missing,
            }))
        }
        _ => Ok(None),
    }
}

/// The first `https://` setup-page link on a stderr line, trusted check aside.
#[must_use]
pub fn config_link(line: &str) -> Option<String> {
    let line = line.trim();
    if !line.starts_with("https://") || line.chars().any(char::is_whitespace) {
        return None;
    }
    Some(line.to_owned())
}

/// Whether a finished `auth login` permits proceeding: exit 0, or exit 3 with
/// every requested permission still missing.
#[must_use]
pub fn login_accepted(exit_code: i32, complete: Option<&LoginEvent>) -> bool {
    let Some(LoginEvent::Complete { missing, .. }) = complete else {
        return false;
    };
    exit_code == 0 || (exit_code == 3 && !missing.is_empty())
}
