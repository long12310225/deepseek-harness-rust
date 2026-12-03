//! The WeCom authorization section the Plugins page shows for each Host view.
//!
//! Ports `presentation.ts`; locale tables stay host-side.

use crate::account::AccountState;
use serde::Serialize;

/// Copy keys the section needs from the host's WeCom locale table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKey {
    SectionTitle,
    Hint,
    ActivationTitle,
    ActivationBody,
    ActionConnect,
    NoticeConnected,
    StepDownloading,
    StepAuthorizing,
    StepConnecting,
    ActionCancel,
    ActionOpen,
    ActionRetry,
    BadgeConnecting,
    BadgeUnavailable,
    BadgeDisconnected,
    BadgeConnected,
    StatusChecking,
    StatusUnavailable,
    StatusDisconnected,
    StatusConnected,
    DetailAuthorizing,
    DetailMissing,
    DetailUnavailable,
    DetailDisconnected,
    DetailConnected,
    ActionRebind,
    RebindTitle,
    RebindBody,
    BotBound,
    Failed,
}

impl TextKey {
    /// The locale-table token.
    #[must_use]
    pub fn token(self) -> &'static str {
        match self {
            Self::SectionTitle => "section.title",
            Self::Hint => "hint",
            Self::ActivationTitle => "activation.title",
            Self::ActivationBody => "activation.body",
            Self::ActionConnect => "action.connect",
            Self::NoticeConnected => "notice.connected",
            Self::StepDownloading => "step.downloading",
            Self::StepAuthorizing => "step.authorizing",
            Self::StepConnecting => "step.connecting",
            Self::ActionCancel => "action.cancel",
            Self::ActionOpen => "action.open",
            Self::ActionRetry => "action.retry",
            Self::BadgeConnecting => "badge.connecting",
            Self::BadgeUnavailable => "badge.unavailable",
            Self::BadgeDisconnected => "badge.disconnected",
            Self::BadgeConnected => "badge.connected",
            Self::StatusChecking => "status.checking",
            Self::StatusUnavailable => "status.unavailable",
            Self::StatusDisconnected => "status.disconnected",
            Self::StatusConnected => "status.connected",
            Self::DetailAuthorizing => "detail.authorizing",
            Self::DetailMissing => "detail.missing",
            Self::DetailUnavailable => "detail.unavailable",
            Self::DetailDisconnected => "detail.disconnected",
            Self::DetailConnected => "detail.connected",
            Self::ActionRebind => "action.rebind",
            Self::RebindTitle => "rebind.title",
            Self::RebindBody => "rebind.body",
            Self::BotBound => "bot.bound",
            Self::Failed => "failed",
        }
    }
}

/// Writes localized text; `param` carries the bound bot id.
pub type Text<'a> = dyn Fn(TextKey, Option<&str>) -> String + 'a;

/// The account operations the section starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationKind {
    Check,
    Connect,
}

/// One operation's phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Downloading,
    Authorizing,
    Checking,
    Cancelling,
}

/// One button command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Command {
    /// Start an operation.
    Start {
        /// Operation to start.
        operation: OperationKind,
    },
    /// Cancel the running operation.
    Cancel,
    /// Open the QR-code page.
    Open,
}

/// Visual weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    Primary,
    Ghost,
}

/// A destructive confirmation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Confirm {
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Confirm label.
    pub label: String,
}

/// One section button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Button {
    /// Label.
    pub label: String,
    /// Command.
    pub command: Command,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Visual weight.
    pub variant: Option<Variant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Destructive confirmation.
    pub confirm: Option<Confirm>,
}

/// One note row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountNote {
    /// Text.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Optional action.
    pub button: Option<Button>,
}

/// An operation in progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    /// Operation id.
    pub id: Option<String>,
    /// Kind.
    pub kind: OperationKind,
    /// Phase.
    pub phase: Phase,
    /// Whether cancel is offered.
    pub cancellable: bool,
    /// QR-code page.
    pub authorization_url: Option<String>,
}

/// The command and exit code of a failed operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationFailure {
    /// Command.
    pub command: String,
    /// Exit code.
    pub exit_code: i32,
}

/// The last operation's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OperationOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

/// The last operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationResult {
    /// Operation id.
    pub id: String,
    /// Kind.
    pub kind: OperationKind,
    /// Outcome.
    pub outcome: OperationOutcome,
    /// Failure details.
    pub failure: Option<OperationFailure>,
}

/// The complete view the section reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// Authorization state.
    pub account: AccountState,
    /// In-progress operation.
    pub operation: Option<Operation>,
    /// Last result.
    pub result: Option<OperationResult>,
}

/// A failure's guidance and details.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountFailure {
    /// Guidance text.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Command and exit code.
    pub details: Option<Vec<String>>,
}

/// The section state shown for one view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountDisplay {
    /// Phase.
    pub phase: &'static str,
    /// Status line.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Tag.
    pub badge: Option<String>,
    /// Buttons.
    pub buttons: Vec<Button>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Guidance.
    pub detail: Option<String>,
    /// Notes.
    pub notes: Vec<AccountNote>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Primary connect command.
    pub connect: Option<Command>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Failure guidance.
    pub failure: Option<AccountFailure>,
}

/// One declared operation with its browser notice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountOperation {
    /// Kind.
    pub kind: OperationKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Notice after the operation starts.
    pub notice: Option<String>,
}

/// The section's fixed copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountCopy {
    /// Title.
    pub title: String,
    /// Hint.
    pub hint: String,
    /// Activation prompt.
    pub activation: ActivationCopy,
}

/// The bundle's disconnected activation prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActivationCopy {
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Connect label.
    pub connect: String,
}

fn start(kind: OperationKind) -> Command {
    Command::Start { operation: kind }
}

fn cancel_button(text: &Text<'_>) -> Button {
    Button {
        label: text(TextKey::ActionCancel, None),
        command: Command::Cancel,
        variant: Some(Variant::Ghost),
        confirm: None,
    }
}

/// List the operations the section's buttons start.
#[must_use]
pub fn operations(text: &Text<'_>) -> Vec<AccountOperation> {
    vec![
        AccountOperation {
            kind: OperationKind::Check,
            notice: None,
        },
        AccountOperation {
            kind: OperationKind::Connect,
            notice: Some(text(TextKey::NoticeConnected, None)),
        },
    ]
}

/// Write the section's title, hint, and activation prompt.
#[must_use]
pub fn copy(text: &Text<'_>) -> AccountCopy {
    AccountCopy {
        title: text(TextKey::SectionTitle, None),
        hint: text(TextKey::Hint, None),
        activation: ActivationCopy {
            title: text(TextKey::ActivationTitle, None),
            body: text(TextKey::ActivationBody, None),
            connect: text(TextKey::ActionConnect, None),
        },
    }
}

fn failure_of(result: Option<&OperationResult>, text: &Text<'_>) -> Option<AccountFailure> {
    let result = result?;
    if result.outcome != OperationOutcome::Failed {
        return None;
    }
    Some(AccountFailure {
        text: text(TextKey::Failed, None),
        details: result.failure.as_ref().map(|failure| {
            vec![
                failure.command.clone(),
                format!("exit {}", failure.exit_code),
            ]
        }),
    })
}

fn unavailable(missing: bool, failure: Option<AccountFailure>, text: &Text<'_>) -> AccountDisplay {
    AccountDisplay {
        phase: "unavailable",
        status: text(TextKey::StatusUnavailable, None),
        badge: Some(text(TextKey::BadgeUnavailable, None)),
        buttons: vec![Button {
            label: text(TextKey::ActionRetry, None),
            command: start(OperationKind::Check),
            variant: None,
            confirm: None,
        }],
        detail: Some(text(
            if missing {
                TextKey::DetailMissing
            } else {
                TextKey::DetailUnavailable
            },
            None,
        )),
        notes: Vec::new(),
        connect: None,
        failure,
    }
}

/// The authorization section for one Host view.
#[must_use]
pub fn present_account(view: &View, text: &Text<'_>) -> AccountDisplay {
    if let Some(operation) = &view.operation
        && operation.kind == OperationKind::Check
    {
        return AccountDisplay {
            phase: "checking",
            status: text(
                if operation.phase == Phase::Downloading {
                    TextKey::StepDownloading
                } else {
                    TextKey::StatusChecking
                },
                None,
            ),
            badge: None,
            buttons: if operation.cancellable {
                vec![cancel_button(text)]
            } else {
                Vec::new()
            },
            detail: None,
            notes: Vec::new(),
            connect: None,
            failure: None,
        };
    }
    if let Some(operation) = &view.operation {
        let mut buttons = Vec::new();
        if operation.authorization_url.is_some() {
            buttons.push(Button {
                label: text(TextKey::ActionOpen, None),
                command: Command::Open,
                variant: Some(Variant::Primary),
                confirm: None,
            });
        }
        if operation.cancellable {
            buttons.push(cancel_button(text));
        }
        return AccountDisplay {
            phase: "connecting",
            status: text(
                if operation.phase == Phase::Authorizing {
                    TextKey::StepAuthorizing
                } else {
                    TextKey::StepConnecting
                },
                None,
            ),
            badge: Some(text(TextKey::BadgeConnecting, None)),
            buttons,
            detail: operation
                .authorization_url
                .as_ref()
                .map(|_| text(TextKey::DetailAuthorizing, None)),
            notes: Vec::new(),
            connect: None,
            failure: None,
        };
    }
    let failure = failure_of(view.result.as_ref(), text);
    let failed = view
        .result
        .as_ref()
        .is_some_and(|result| result.outcome == OperationOutcome::Failed);
    match &view.account {
        AccountState::Unchecked => {
            if failed {
                unavailable(false, failure, text)
            } else {
                AccountDisplay {
                    phase: "checking",
                    status: text(TextKey::StatusChecking, None),
                    badge: None,
                    buttons: Vec::new(),
                    detail: None,
                    notes: Vec::new(),
                    connect: None,
                    failure: None,
                }
            }
        }
        AccountState::NotInstalled => unavailable(true, failure, text),
        AccountState::Unauthorized => AccountDisplay {
            phase: "disconnected",
            status: text(TextKey::StatusDisconnected, None),
            badge: Some(text(TextKey::BadgeDisconnected, None)),
            buttons: vec![Button {
                label: text(TextKey::ActionConnect, None),
                command: start(OperationKind::Connect),
                variant: Some(Variant::Primary),
                confirm: None,
            }],
            detail: Some(text(TextKey::DetailDisconnected, None)),
            notes: Vec::new(),
            connect: Some(start(OperationKind::Connect)),
            failure,
        },
        AccountState::Authorized { bot_id } => AccountDisplay {
            phase: "connected",
            status: text(TextKey::StatusConnected, None),
            badge: Some(text(TextKey::BadgeConnected, None)),
            buttons: vec![Button {
                label: text(TextKey::ActionRebind, None),
                command: start(OperationKind::Connect),
                variant: None,
                confirm: Some(Confirm {
                    title: text(TextKey::RebindTitle, None),
                    body: text(TextKey::RebindBody, None),
                    label: text(TextKey::ActionRebind, None),
                }),
            }],
            detail: Some(text(TextKey::DetailConnected, None)),
            notes: bot_id
                .as_ref()
                .map(|bot_id| {
                    vec![AccountNote {
                        text: text(TextKey::BotBound, Some(bot_id)),
                        button: None,
                    }]
                })
                .unwrap_or_default(),
            connect: None,
            failure,
        },
    }
}
