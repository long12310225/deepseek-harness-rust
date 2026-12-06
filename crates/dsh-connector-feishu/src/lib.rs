//! Feishu connector wire parsing: `lark-cli auth status`, the not-configured
//! refusal, and device-authorization/setup-page events.
//!
//! Ports the parsing half of `packages/connector/feishu/src/account.ts`. The
//! operation controller, CLI download, page presenter, and locales are later
//! units.

#![forbid(unsafe_code)]

mod account;
mod cli;
pub mod locales;
mod perform;
mod presentation;
mod skills;

pub use account::{
    AccountError, AccountState, Check, LoginEvent, config_link, login_accepted, login_event,
    parse_not_configured, parse_status,
};
pub use cli::{InstallRunner, LarkCli, PROGRAM, executable_file_name, parse_json};
pub use perform::{AccountControl, CliStream, CommandResult, FeishuCommand, perform};
pub use presentation::{
    AccountButton, AccountConfirm, AccountCopy, AccountDisplay, AccountFailure, AccountNote,
    AccountOperation, Command, FEISHU_PACKAGE, FeishuOperationKind, FeishuPhase, FeishuTextKey,
    FeishuView, Operation, OperationFailure, OperationOutcome, OperationResult, Variant, copy,
    operations, present_account,
};
pub use skills::{
    FEISHU_ENTRY, FeishuSkillProvider, FeishuSkillRegistration, Installed, PROVIDER,
    register_feishu_skill,
};

#[cfg(test)]
mod tests;
