//! The provider half of the Windows ACL rung: capability grants and the
//! grant-bearing runner argv.
//!
//! Ports `windowsAclRunnerArgv` and `materializeAclGrant` from
//! `packages/sandbox/sandbox-local/src/index.ts`. The provider owns the DACLs:
//! one STANDING workspace grant per workspace (its ACE is the cross-session
//! reuse cache and outlives the provider) and one REVOCABLE temp grant per live
//! session/workspace pair (revoked on provider dispose).
//!
//! Fail-closed: a half-materialized temp grant is revoked and its directory
//! removed before the error propagates. A temp root inside the workspace reports
//! `SANDBOX_INVALID_TEMP_ROOT` before any ACL change; any other failure reports
//! `SANDBOX_PREPARATION_FAILED` with the platform error as the detail.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::grant::AclWriteGrant;
use super::sandbox::{temp_sid_for, workspace_sid_for};
use super::win32::Win32Error;
use crate::mode::{ConfinedSandboxMode, SandboxEnforcement};
use crate::plan::{
    ConfinedWrap, SandboxPreparationError, WINDOWS_ACL_DENIAL_SIGNATURES,
    WINDOWS_ACL_RUNNER_FAILURE_EXIT, WINDOWS_ACL_RUNNER_SIGNATURE, windows_acl_prefix,
};

/// The workspace's standing grant (or nothing while it is unmaterialized).
struct WorkspaceGrant {
    grant: AclWriteGrant,
}

/// One live session/workspace pair's private temp directory and capability.
struct TempCapability {
    directory: tempfile::TempDir,
    grant: AclWriteGrant,
}

/// The rung's provider-lifetime grant state.
#[derive(Default)]
pub(crate) struct WindowsAclRung {
    state: Mutex<RungState>,
}

#[derive(Default)]
struct RungState {
    /// Standing workspace grants, keyed by canonical workspace root.
    workspaces: HashMap<PathBuf, WorkspaceGrant>,
    /// Revocable temp capabilities, keyed by `(session id, workspace root)`.
    temps: HashMap<(String, PathBuf), TempCapability>,
}

impl WindowsAclRung {
    /// Build an empty rung.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The runner invocation for one policy, materializing the grants it needs.
    ///
    /// A read-only policy and an agent-less call materialize nothing: the runner
    /// receives the ambient temp ROOT and creates its own private child directory
    /// for that one invocation.
    ///
    /// # Errors
    ///
    /// [`SandboxPreparationError`] when a grant cannot be materialized; the
    /// command then does not run.
    pub(crate) fn wrap(
        &self,
        policy: &crate::mode::SandboxPolicy,
        runner: &Path,
    ) -> Result<ConfinedWrap, SandboxPreparationError> {
        let workspace_root = policy.workspace_root.clone();
        let session = policy.session_id.clone();
        let prefix = match (&session, policy.mode) {
            (Some(session_id), ConfinedSandboxMode::WorkspaceWrite) => {
                let (temp_dir, temp_sid) = self.materialize(session_id, &workspace_root)?;
                let write_sid = workspace_sid_for(&workspace_root);
                windows_acl_prefix(runner, policy, &temp_dir, Some(&write_sid), Some(&temp_sid))
            }
            _ => {
                let temp = std::env::temp_dir();
                windows_acl_prefix(runner, policy, &temp, None, None)
            }
        };
        Ok(ConfinedWrap {
            runner: crate::plan::Runner::WindowsAcl,
            prefix,
            enforcement: SandboxEnforcement::Partial,
            denial_signatures: WINDOWS_ACL_DENIAL_SIGNATURES
                .iter()
                .map(|signature| (*signature).to_owned())
                .collect(),
            runner_failure_rules: vec![crate::plan::RunnerFailureRule {
                allowed_exit_codes: vec![WINDOWS_ACL_RUNNER_FAILURE_EXIT],
                fatal_signatures: vec![WINDOWS_ACL_RUNNER_SIGNATURE.to_owned() + ": "],
                informational_lines: Vec::new(),
            }],
        })
    }

    /// Materialize one workspace-write policy's ACEs.
    fn materialize(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> Result<(PathBuf, String), SandboxPreparationError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp_root = std::env::temp_dir();
        let inside = is_inside(workspace_root, &temp_root).map_err(|error| {
            SandboxPreparationError::failed("workspace and temp directory resolution", &error)
        })?;
        if inside {
            return Err(SandboxPreparationError::invalid_temp_root(
                workspace_root,
                &temp_root,
            ));
        }
        let write_sid = workspace_sid_for(workspace_root);
        if !state.workspaces.contains_key(workspace_root) {
            let mut grant = AclWriteGrant::create(&write_sid).map_err(|error| {
                SandboxPreparationError::failed("workspace grant", &error.to_string())
            })?;
            if let Err(error) = grant.add(workspace_root, true) {
                // A standing ACE (if the apply succeeded before a post-apply
                // throw) is the intended end state, not an error artifact.
                let cleanup = grant.dispose();
                let detail = error.to_string();
                return Err(if cleanup.is_empty() {
                    SandboxPreparationError::failed("workspace grant", &detail)
                } else {
                    SandboxPreparationError::failed_with_cleanup(
                        "workspace grant",
                        &format!("{detail}; cleanup: {}", render(&cleanup)),
                    )
                });
            }
            state
                .workspaces
                .insert(workspace_root.to_path_buf(), WorkspaceGrant { grant });
        }
        let key = (session_id.to_owned(), workspace_root.to_path_buf());
        if let Some(capability) = state.temps.get(&key) {
            return Ok((
                capability.directory.path().to_path_buf(),
                temp_sid_for(capability.directory.path()),
            ));
        }
        let directory = tempfile::Builder::new()
            .prefix("dsh-")
            .tempdir_in(&temp_root)
            .map_err(|error| {
                SandboxPreparationError::failed(
                    "private temp directory creation",
                    &format!("Error: {error}"),
                )
            })?;
        let temp_sid = temp_sid_for(directory.path());
        let mut grant = match AclWriteGrant::create(&temp_sid) {
            Ok(grant) => grant,
            Err(error) => {
                return Err(SandboxPreparationError::failed(
                    "temp grant materialization",
                    &error.to_string(),
                ));
            }
        };
        if let Err(error) = grant.add(directory.path(), false) {
            let cleanup = grant.dispose();
            // The TempDir's own drop removes the directory.
            let detail = error.to_string();
            return Err(if cleanup.is_empty() {
                SandboxPreparationError::failed("temp grant materialization", &detail)
            } else {
                SandboxPreparationError::failed_with_cleanup(
                    "temp grant materialization",
                    &format!("{detail}; cleanup: {}", render(&cleanup)),
                )
            });
        }
        let path = directory.path().to_path_buf();
        state.temps.insert(key, TempCapability { directory, grant });
        Ok((path, temp_sid))
    }

    /// Revoke every temp grant and remove the private temp directories; the
    /// standing workspace ACEs stay (the reuse cache).
    pub(crate) fn revoke_all(&self) -> Vec<Win32Error> {
        let mut failures = Vec::new();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (_, mut capability) in state.temps.drain() {
            failures.extend(capability.grant.dispose());
            // `TempDir` removal is best effort by design; a leftover private
            // directory is a hygiene problem, not an authority problem.
            let _ = capability.directory.close();
        }
        // Standing workspace grants keep their ACEs; release their SID
        // allocations only.
        for (_, mut workspace) in state.workspaces.drain() {
            let _ = workspace.grant.dispose();
        }
        failures
    }
}

/// Whether `candidate` is `root` or lives underneath it.
use super::path_boundary::is_inside;

/// Render cleanup failures for one preparation message.
fn render(failures: &[Win32Error]) -> String {
    failures
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<String>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mode::SandboxPolicy;

    #[test]
    fn a_read_only_policy_materializes_no_grants() {
        let rung = WindowsAclRung::new();
        let policy = SandboxPolicy::new(ConfinedSandboxMode::ReadOnly, std::env::temp_dir());
        let wrap = rung
            .wrap(&policy, Path::new("C:\\dsh\\windows-acl-run.exe"))
            .expect("wrap");
        assert_eq!(wrap.runner, crate::plan::Runner::WindowsAcl);
        assert_eq!(wrap.enforcement, SandboxEnforcement::Partial);
        assert!(wrap.prefix.iter().any(|part| part == "read-only"));
        assert!(!wrap.prefix.iter().any(|part| part == "--write-sid"));
        assert_eq!(wrap.denial_signatures.len(), 4);
        assert_eq!(
            wrap.runner_failure_rules[0].allowed_exit_codes,
            vec![WINDOWS_ACL_RUNNER_FAILURE_EXIT]
        );
    }

    #[test]
    fn an_agentless_workspace_write_policy_passes_the_temp_root_only() {
        let rung = WindowsAclRung::new();
        let policy = SandboxPolicy::new(
            ConfinedSandboxMode::WorkspaceWrite,
            std::env::temp_dir().join("dsh-rung-workspace"),
        );
        let wrap = rung
            .wrap(&policy, Path::new("C:\\dsh\\windows-acl-run.exe"))
            .expect("wrap");
        assert!(wrap.prefix.iter().any(|part| part == "workspace-write"));
        assert!(!wrap.prefix.iter().any(|part| part == "--write-sid"));
    }
}
