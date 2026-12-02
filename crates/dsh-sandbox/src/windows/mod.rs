//! The Windows ACL restricted-token rung.
//!
//! Ports `packages/sandbox/sandbox-windows-acl` (the write-restricted token, its
//! capability-SID allowlist, the DACL editor, and the argv-prefix runner) and
//! the win32 chain of `packages/sandbox/sandbox-local`.
//!
//! # The model
//!
//! A `WRITE_RESTRICTED` token whose restricting SIDs include distinct workspace
//! and temp write SIDs that the sandbox adds to their owning directories'
//! DACLs: the write-restricted intersection check then allows writes exactly
//! where either capability has a Write ACE. The token is also lowered to Low
//! integrity and every granted directory carries a Low no-write-up label plus a
//! deny of the ambient `FILE_DELETE_CHILD` right, so a granted root cannot be
//! used to delete a sibling's files through its parent directory.
//!
//! # Bound the rung reports
//!
//! Writes are restricted; reads, network, and process visibility are NOT.
//! Console isolation is unavailable (children share the host console). NTFS hard
//! links alias one file object across paths, and a tree another AppContainer tool
//! has ACL'd with a package SID is not readable by the Low-integrity child. The
//! rung therefore reports [`SandboxEnforcement::Partial`], never `Full`.
//!
//! # Fallback
//!
//! Each step fails closed: a token, grant, or spawn failure is an error, and the
//! command does not run. The rung never falls back to an unrestricted spawn.

mod acl;
mod grant;
mod identity;
mod path_boundary;
mod process;
mod provider;
mod runner;
mod sandbox;
mod token;
mod win32;

use std::path::PathBuf;

pub use identity::{temp_write_sid, workspace_write_sid};
pub(crate) use provider::WindowsAclRung;

use crate::mode::SandboxEnforcement;

/// The enforcement completeness this rung reports.
///
/// The oracle's `STATIC_ENFORCEMENT['windows-acl']` is `partial`, and that is the
/// fact this rung reports: `EVERYONE` stays in both restricting lists for process
/// initialization, NTFS hard links still alias a granted workspace file to a path
/// outside it, reads stay unconfined, and an AppContainer-ACL'd tree is
/// unreadable to the child. The rung enforces the remaining ACL-addressable
/// surface and is a real boundary — but not the absolute one `full` promises.
pub const WINDOWS_ACL_ENFORCEMENT: SandboxEnforcement = SandboxEnforcement::Partial;

/// The runner executable beside the current executable.
///
/// The oracle resolves its runner inside its own installation so the ambient
/// `PATH` can never decide which binary confines a process; the port keeps that
/// property by resolving the sibling `windows-acl-run.exe` of the running
/// executable. The executable's parent directory is searched too, which is where
/// a Cargo test binary's `deps` directory finds the workspace output.
#[must_use]
pub fn default_runner_path() -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    let directory = current.parent()?;
    let sibling = directory.join("windows-acl-run.exe");
    if sibling.is_file() {
        return Some(sibling);
    }
    let installed = directory.parent()?.join("windows-acl-run.exe");
    installed.is_file().then_some(installed)
}

/// Run the `windows-acl-run` runner and report the process exit code.
///
/// Every runner-side failure has already printed `windows-acl-run: <detail>` to
/// stderr and returns [`WINDOWS_ACL_RUNNER_FAILURE_EXIT`]; the wrapped child's
/// own exit code is mirrored otherwise.
#[must_use]
pub fn windows_acl_run(args: &[String]) -> i32 {
    match runner::run_runner(args) {
        runner::RunnerOutcome::Ran(code) | runner::RunnerOutcome::Refused(code) => code,
    }
}
