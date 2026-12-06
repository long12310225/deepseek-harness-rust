//! WeCom connector: managed CLI location, `auth show` parsing, and the
//! authorization section the Plugins page shows.
//!
//! Ports `packages/connector/wecom/src/{directory,account,presentation}.ts` up
//! to the operation-controller boundary; CLI download, locales, and skills are
//! later units.

#![forbid(unsafe_code)]

mod account;
mod directory;
pub mod locales;
mod perform;
mod presentation;
mod skills;

pub use account::{AccountError, AccountState, authorization_link, parse_auth_show};
pub use directory::{DirectoryError, executable_file_name, resolve_cli_executable};
pub use perform::{AccountControl, CliStream, CommandResult, WecomCommand, perform};
pub use presentation::{
    AccountCopy, AccountDisplay, AccountFailure, AccountNote, AccountOperation, Button, Command,
    Confirm, Operation, OperationFailure, OperationKind, OperationOutcome, OperationResult, Phase,
    TextKey, Variant, View, copy, operations, present_account,
};
pub use skills::{PROVIDER, WECOM_ENTRY, register_wecom_skills, wecom_entry, wecom_skill_set};

#[cfg(test)]
mod tests;
