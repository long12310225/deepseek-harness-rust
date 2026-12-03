//! The Feishu account section the Plugins page shows for each Host view.
//!
//! Ports `presentation.ts`; the locale tables stay host-side and reach this
//! module through the text callback.

use crate::account::AccountState;
use serde::Serialize;

/// The npm package whose bundle page carries the account section.
pub const FEISHU_PACKAGE: &str = "@deepseek-ai/dsh-feishu";

/// Copy keys the section needs from the host's Feishu locale table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeishuTextKey {
    SectionTitle,
    Hint,
    ActivationTitle,
    ActivationBody,
    ActionConnect,
    NoticeAppLinked,
    NoticeConnected,
    NoticeSignedOut,
    StepDownloading,
    StepConfiguring,
    StepAuthorizing,
    StepConnecting,
    StepSigningOut,
    ActionCancel,
    ActionOpen,
    ActionReplaceApp,
    ActionRetry,
    ActionLinkApp,
    ActionSignIn,
    ActionSignOut,
    ReplaceAppTitle,
    ReplaceAppBody,
    BadgeConnecting,
    BadgeUnavailable,
    BadgeDisconnected,
    BadgeConnected,
    StatusChecking,
    StatusUnavailable,
    StatusDisconnected,
    StatusConnected,
    DetailConfiguring,
    DetailAuthorizing,
    DetailMissing,
    DetailUnavailable,
    DetailNoApp,
    DetailSignedOut,
    DetailConnected,
    DetailConnectedAs,
    AppLinked,
    SignOutTitle,
    SignOutBody,
    Failed,
    FailedLinkApp,
}

impl FeishuTextKey {
    /// The locale-table token, used by tests and host adapters.
    #[must_use]
    pub fn token(self) -> &'static str {
        match self {
            Self::SectionTitle => "section.title",
            Self::Hint => "hint",
            Self::ActivationTitle => "activation.title",
            Self::ActivationBody => "activation.body",
            Self::ActionConnect => "action.connect",
            Self::NoticeAppLinked => "notice.app-linked",
            Self::NoticeConnected => "notice.connected",
            Self::NoticeSignedOut => "notice.signed-out",
            Self::StepDownloading => "step.downloading",
            Self::StepConfiguring => "step.configuring",
            Self::StepAuthorizing => "step.authorizing",
            Self::StepConnecting => "step.connecting",
            Self::StepSigningOut => "step.signing-out",
            Self::ActionCancel => "action.cancel",
            Self::ActionOpen => "action.open",
            Self::ActionReplaceApp => "action.replaceApp",
            Self::ActionRetry => "action.retry",
            Self::ActionLinkApp => "action.linkApp",
            Self::ActionSignIn => "action.signIn",
            Self::ActionSignOut => "action.signOut",
            Self::ReplaceAppTitle => "replaceApp.title",
            Self::ReplaceAppBody => "replaceApp.body",
            Self::BadgeConnecting => "badge.connecting",
            Self::BadgeUnavailable => "badge.unavailable",
            Self::BadgeDisconnected => "badge.disconnected",
            Self::BadgeConnected => "badge.connected",
            Self::StatusChecking => "status.checking",
            Self::StatusUnavailable => "status.unavailable",
            Self::StatusDisconnected => "status.disconnected",
            Self::StatusConnected => "status.connected",
            Self::DetailConfiguring => "detail.configuring",
            Self::DetailAuthorizing => "detail.authorizing",
            Self::DetailMissing => "detail.missing",
            Self::DetailUnavailable => "detail.unavailable",
            Self::DetailNoApp => "detail.no-app",
            Self::DetailSignedOut => "detail.signed-out",
            Self::DetailConnected => "detail.connected",
            Self::DetailConnectedAs => "detail.connectedAs",
            Self::AppLinked => "app.linked",
            Self::SignOutTitle => "signOut.title",
            Self::SignOutBody => "signOut.body",
            Self::Failed => "failed",
            Self::FailedLinkApp => "failed.linkApp",
        }
    }
}

/// Writes localized text; `param` carries the app id or user name.
pub type Text<'a> = dyn Fn(FeishuTextKey, Option<&str>) -> String + 'a;

/// The account operations the section starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FeishuOperationKind {
    Check,
    LinkApp,
    SignIn,
    SignOut,
}

/// One operation's phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FeishuPhase {
    Downloading,
    Configuring,
    Authorizing,
    Verifying,
    Checking,
    Cancelling,
    SigningOut,
}

/// One button command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Command {
    /// Start an account operation.
    Start {
        /// Operation to start.
        operation: FeishuOperationKind,
    },
    /// Cancel the running operation.
    Cancel,
    /// Open the authorization page.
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
pub struct AccountConfirm {
    /// Dialog title.
    pub title: String,
    /// Dialog body.
    pub body: String,
    /// Confirm button label.
    pub label: String,
}

/// One section button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountButton {
    /// Label text.
    pub label: String,
    /// Command.
    pub command: Command,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Visual weight.
    pub variant: Option<Variant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Destructive confirmation.
    pub confirm: Option<AccountConfirm>,
}

/// One note row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountNote {
    /// Note text.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Optional action.
    pub button: Option<AccountButton>,
}

/// An operation in progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    /// Operation id.
    pub id: Option<String>,
    /// Operation kind.
    pub kind: FeishuOperationKind,
    /// Phase.
    pub phase: FeishuPhase,
    /// Whether cancel is offered.
    pub cancellable: bool,
    /// Authorization page.
    pub authorization_url: Option<String>,
}

/// The command and exit code of a failed operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationFailure {
    /// Command that failed.
    pub command: String,
    /// Its exit code.
    pub exit_code: i32,
}

/// The last operation's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OperationOutcome {
    Succeeded,
    Failed,
}

/// The last operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationResult {
    /// Operation id.
    pub id: String,
    /// Operation kind.
    pub kind: FeishuOperationKind,
    /// Outcome.
    pub outcome: OperationOutcome,
    /// Failure details.
    pub failure: Option<OperationFailure>,
}

/// The complete view the section reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeishuView {
    /// Latest account observation.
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
    /// Command and exit code.
    pub details: Vec<String>,
}

/// The section state shown for one view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountDisplay {
    /// Section phase.
    pub phase: &'static str,
    /// Status line.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Tag text.
    pub badge: Option<String>,
    /// Buttons.
    pub buttons: Vec<AccountButton>,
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
    pub kind: FeishuOperationKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Notice shown after the operation starts.
    pub notice: Option<String>,
}

/// The section's fixed copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountCopy {
    /// Section title.
    pub title: String,
    /// Section hint.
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

/// List the operations the section's buttons start.
#[must_use]
pub fn operations(text: &Text<'_>) -> Vec<AccountOperation> {
    vec![
        AccountOperation {
            kind: FeishuOperationKind::Check,
            notice: None,
        },
        AccountOperation {
            kind: FeishuOperationKind::LinkApp,
            notice: Some(text(FeishuTextKey::NoticeAppLinked, None)),
        },
        AccountOperation {
            kind: FeishuOperationKind::SignIn,
            notice: Some(text(FeishuTextKey::NoticeConnected, None)),
        },
        AccountOperation {
            kind: FeishuOperationKind::SignOut,
            notice: Some(text(FeishuTextKey::NoticeSignedOut, None)),
        },
    ]
}

/// Write the section's title, hint, and activation prompt.
#[must_use]
pub fn copy(text: &Text<'_>) -> AccountCopy {
    AccountCopy {
        title: text(FeishuTextKey::SectionTitle, None),
        hint: text(FeishuTextKey::Hint, None),
        activation: ActivationCopy {
            title: text(FeishuTextKey::ActivationTitle, None),
            body: text(FeishuTextKey::ActivationBody, None),
            connect: text(FeishuTextKey::ActionConnect, None),
        },
    }
}

fn start(kind: FeishuOperationKind) -> Command {
    Command::Start { operation: kind }
}

fn step(operation: &Operation) -> FeishuTextKey {
    if operation.kind == FeishuOperationKind::SignOut {
        return FeishuTextKey::StepSigningOut;
    }
    match operation.phase {
        FeishuPhase::Downloading => FeishuTextKey::StepDownloading,
        FeishuPhase::Configuring => FeishuTextKey::StepConfiguring,
        FeishuPhase::Authorizing => FeishuTextKey::StepAuthorizing,
        FeishuPhase::SigningOut => FeishuTextKey::StepSigningOut,
        FeishuPhase::Checking | FeishuPhase::Verifying | FeishuPhase::Cancelling => {
            FeishuTextKey::StepConnecting
        }
    }
}

fn cancel_button(text: &Text<'_>) -> AccountButton {
    AccountButton {
        label: text(FeishuTextKey::ActionCancel, None),
        command: Command::Cancel,
        variant: Some(Variant::Ghost),
        confirm: None,
    }
}

fn present_operation(operation: &Operation, text: &Text<'_>) -> AccountDisplay {
    let current = step(operation);
    let mut buttons = Vec::new();
    if operation.authorization_url.is_some() {
        buttons.push(AccountButton {
            label: text(FeishuTextKey::ActionOpen, None),
            command: Command::Open,
            variant: Some(Variant::Primary),
            confirm: None,
        });
    }
    if operation.cancellable {
        buttons.push(cancel_button(text));
    }
    let guidance = if operation.authorization_url.is_none() {
        None
    } else {
        match current {
            FeishuTextKey::StepConfiguring => Some(text(FeishuTextKey::DetailConfiguring, None)),
            FeishuTextKey::StepAuthorizing => Some(text(FeishuTextKey::DetailAuthorizing, None)),
            _ => None,
        }
    };
    AccountDisplay {
        phase: "connecting",
        status: text(current, None),
        badge: Some(text(FeishuTextKey::BadgeConnecting, None)),
        buttons,
        detail: guidance,
        notes: Vec::new(),
        connect: None,
        failure: None,
    }
}

fn app_notes(app_id: &str, text: &Text<'_>) -> Vec<AccountNote> {
    vec![AccountNote {
        text: text(FeishuTextKey::AppLinked, Some(app_id)),
        button: Some(AccountButton {
            label: text(FeishuTextKey::ActionReplaceApp, None),
            command: start(FeishuOperationKind::LinkApp),
            variant: Some(Variant::Ghost),
            confirm: Some(AccountConfirm {
                title: text(FeishuTextKey::ReplaceAppTitle, None),
                body: text(FeishuTextKey::ReplaceAppBody, None),
                label: text(FeishuTextKey::ActionReplaceApp, None),
            }),
        }),
    }]
}

fn failure_of(result: Option<&OperationResult>, text: &Text<'_>) -> Option<AccountFailure> {
    let result = result?;
    if result.outcome != OperationOutcome::Failed {
        return None;
    }
    let failure = result.failure.as_ref();
    Some(AccountFailure {
        text: text(
            if result.kind == FeishuOperationKind::LinkApp {
                FeishuTextKey::FailedLinkApp
            } else {
                FeishuTextKey::Failed
            },
            None,
        ),
        details: failure.map_or_else(Vec::new, |failure| {
            vec![
                failure.command.clone(),
                format!("exit {}", failure.exit_code),
            ]
        }),
    })
}

fn unavailable(
    detail: FeishuTextKey,
    notes: Vec<AccountNote>,
    failure: Option<AccountFailure>,
    text: &Text<'_>,
) -> AccountDisplay {
    AccountDisplay {
        phase: "unavailable",
        status: text(FeishuTextKey::StatusUnavailable, None),
        badge: Some(text(FeishuTextKey::BadgeUnavailable, None)),
        buttons: vec![AccountButton {
            label: text(FeishuTextKey::ActionRetry, None),
            command: start(FeishuOperationKind::Check),
            variant: None,
            confirm: None,
        }],
        detail: Some(text(detail, None)),
        notes,
        connect: None,
        failure,
    }
}

/// The account section for one Host view.
#[must_use]
pub fn present_account(view: &FeishuView, text: &Text<'_>) -> AccountDisplay {
    if let Some(operation) = &view.operation
        && operation.kind == FeishuOperationKind::Check
    {
        return AccountDisplay {
            phase: "checking",
            status: text(
                if operation.phase == FeishuPhase::Downloading {
                    FeishuTextKey::StepDownloading
                } else {
                    FeishuTextKey::StatusChecking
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
        return present_operation(operation, text);
    }
    let failure = failure_of(view.result.as_ref(), text);
    let unavailable_of = |detail, notes| unavailable(detail, notes, failure.clone(), text);
    match &view.account {
        AccountState::Unchecked => {
            if view
                .result
                .as_ref()
                .is_some_and(|result| result.outcome == OperationOutcome::Failed)
            {
                unavailable_of(FeishuTextKey::DetailUnavailable, Vec::new())
            } else {
                AccountDisplay {
                    phase: "checking",
                    status: text(FeishuTextKey::StatusChecking, None),
                    badge: None,
                    buttons: Vec::new(),
                    detail: None,
                    notes: Vec::new(),
                    connect: None,
                    failure: None,
                }
            }
        }
        AccountState::NotInstalled => unavailable_of(FeishuTextKey::DetailMissing, Vec::new()),
        AccountState::Unconfigured => AccountDisplay {
            phase: "disconnected",
            status: text(FeishuTextKey::StatusDisconnected, None),
            badge: Some(text(FeishuTextKey::BadgeDisconnected, None)),
            buttons: vec![AccountButton {
                label: text(FeishuTextKey::ActionLinkApp, None),
                command: start(FeishuOperationKind::LinkApp),
                variant: Some(Variant::Primary),
                confirm: None,
            }],
            detail: Some(text(FeishuTextKey::DetailNoApp, None)),
            notes: Vec::new(),
            connect: Some(start(FeishuOperationKind::LinkApp)),
            failure,
        },
        AccountState::SignedOut { app_id } => AccountDisplay {
            phase: "disconnected",
            status: text(FeishuTextKey::StatusDisconnected, None),
            badge: Some(text(FeishuTextKey::BadgeDisconnected, None)),
            buttons: vec![AccountButton {
                label: text(FeishuTextKey::ActionSignIn, None),
                command: start(FeishuOperationKind::SignIn),
                variant: Some(Variant::Primary),
                confirm: None,
            }],
            detail: Some(text(FeishuTextKey::DetailSignedOut, None)),
            notes: app_notes(app_id, text),
            connect: Some(start(FeishuOperationKind::SignIn)),
            failure,
        },
        AccountState::Unverified { app_id } => {
            unavailable_of(FeishuTextKey::DetailUnavailable, app_notes(app_id, text))
        }
        AccountState::Connected { app_id, user_name } => AccountDisplay {
            phase: "connected",
            status: text(FeishuTextKey::StatusConnected, None),
            badge: Some(text(FeishuTextKey::BadgeConnected, None)),
            buttons: vec![AccountButton {
                label: text(FeishuTextKey::ActionSignOut, None),
                command: start(FeishuOperationKind::SignOut),
                variant: None,
                confirm: Some(AccountConfirm {
                    title: text(FeishuTextKey::SignOutTitle, None),
                    body: text(FeishuTextKey::SignOutBody, None),
                    label: text(FeishuTextKey::ActionSignOut, None),
                }),
            }],
            detail: Some(match user_name {
                Some(name) => text(FeishuTextKey::DetailConnectedAs, Some(name)),
                None => text(FeishuTextKey::DetailConnected, None),
            }),
            notes: app_notes(app_id, text),
            connect: None,
            failure,
        },
    }
}
