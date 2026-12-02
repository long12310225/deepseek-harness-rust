//! One write-restricted sandbox instance: token, grants, and confined spawn.
//!
//! Ports `packages/sandbox/sandbox-windows-acl/src/index.ts`'s `AclSandbox`.
//! `init` is fail-closed —any Win32 failure revokes the revocable (temp)
//! grants and reports it; `dispose` revokes the temp grants, leaves the standing
//! workspace ACEs in place (the cross-instance reuse cache), and reports every
//! cleanup failure.
//!
//! With [`manage_dacls`](AclSandboxOptions::manage_dacls) false the CALLER owns
//! the DACLs (the sandbox seam's grant reuse): `init` applies none and `dispose`
//! revokes none.

use std::path::{Path, PathBuf};

use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::Environment::SetEnvironmentVariableW;

use super::grant::AclWriteGrant;
use super::identity::{temp_write_sid, workspace_write_sid};
use super::process::{ChildOutcome, run_inherited};
use super::token::{
    SidSet, TokenMode, create_restricted_token, open_current_process_token,
    restrict_token_integrity, set_token_default_dacl_grant,
};
use super::win32::{OwnedHandle, Win32Error, last_error, wide};
use crate::mode::ConfinedSandboxMode;

/// Construction options for one sandbox instance.
#[derive(Clone, Debug)]
pub(crate) struct AclSandboxOptions {
    /// Directories the confined child may write into (must exist and be
    /// caller-owned).
    pub(crate) writable_dirs: Vec<PathBuf>,
    /// The existing private temp directory to grant, or `None` to disable temp
    /// writes. The ambient temp root is never an implicit grant.
    pub(crate) temp_dir: Option<PathBuf>,
    /// The workspace write SID forming the allowlist (workspace-write only).
    pub(crate) write_sid: Option<String>,
    /// The private temp directory's write SID.
    pub(crate) temp_write_sid: Option<String>,
    /// The file-effect mode —the restricted token's restricting-SID list.
    pub(crate) mode: ConfinedSandboxMode,
    /// Whether this instance owns its DACL grants.
    pub(crate) manage_dacls: bool,
}

impl AclSandboxOptions {
    /// Validate the option pairing the way the oracle's constructor does.
    ///
    /// # Errors
    ///
    /// The oracle's exact construction diagnostic for a mismatched pairing.
    pub(crate) fn validate(&self) -> Result<(), String> {
        for directory in &self.writable_dirs {
            if !directory.is_dir() {
                return Err(format!(
                    "AclSandbox writable dir does not exist or is not a directory: {}",
                    directory.display()
                ));
            }
        }
        let workspace_write = self.mode == ConfinedSandboxMode::WorkspaceWrite;
        if workspace_write && self.write_sid.is_none() {
            return Err(
                "AclSandbox workspace-write requires a write SID —derive it from the \
                        workspace via workspaceWriteSid()"
                    .to_owned(),
            );
        }
        if workspace_write && self.temp_dir.is_none() {
            return Err(
                "AclSandbox workspace-write requires an explicit private temp directory or null"
                    .to_owned(),
            );
        }
        if !workspace_write && self.temp_dir.is_some() {
            return Err("AclSandbox read-only does not accept a temp directory".to_owned());
        }
        if !workspace_write && (self.write_sid.is_some() || self.temp_write_sid.is_some()) {
            return Err("AclSandbox read-only does not accept write SIDs".to_owned());
        }
        if workspace_write && self.temp_dir.is_some() && self.temp_write_sid.is_none() {
            return Err(
                "AclSandbox workspace-write with temp requires a temp write SID —derive it \
                        via tempWriteSid()"
                    .to_owned(),
            );
        }
        if self.temp_dir.is_none() && self.temp_write_sid.is_some() {
            return Err("AclSandbox temp write SID requires a temp directory".to_owned());
        }
        if self.write_sid.is_some() && self.write_sid == self.temp_write_sid {
            return Err("AclSandbox workspace and temp write SIDs must be distinct".to_owned());
        }
        Ok(())
    }
}

/// One initialized sandbox: the token plus whatever grants this instance owns.
pub(crate) struct AclSandbox {
    mode: ConfinedSandboxMode,
    writable_dirs: Vec<PathBuf>,
    manage_dacls: bool,
    temp_dir: Option<PathBuf>,
    workspace_grant: Option<AclWriteGrant>,
    temp_grant: Option<AclWriteGrant>,
    token: Option<OwnedHandle>,
    write_sid: Option<String>,
    temp_write_sid: Option<String>,
}

impl AclSandbox {
    /// Build an instance; nothing is granted until [`AclSandbox::init`].
    ///
    /// # Errors
    ///
    /// [`AclSandboxOptions::validate`]'s diagnostic.
    pub(crate) fn new(options: AclSandboxOptions) -> Result<Self, String> {
        options.validate()?;
        let writable = !options.writable_dirs.is_empty();
        let temp_grant = match (&options.temp_dir, &options.temp_write_sid) {
            (Some(_), Some(sid)) => {
                Some(AclWriteGrant::create(sid).map_err(|error| error.to_string())?)
            }
            _ => None,
        };
        Ok(Self {
            mode: options.mode,
            writable_dirs: options.writable_dirs,
            manage_dacls: options.manage_dacls,
            temp_dir: options.temp_dir,
            workspace_grant: if writable {
                Some(
                    AclWriteGrant::create(
                        options.write_sid.as_deref().expect("validated write SID"),
                    )
                    .map_err(|error| error.to_string())?,
                )
            } else {
                None
            },
            temp_grant,
            token: None,
            write_sid: options.write_sid,
            temp_write_sid: options.temp_write_sid,
        })
    }

    /// Create the restricted token and apply the capability-SID grants.
    ///
    /// # Errors
    ///
    /// [`Win32Error`] on any failed step; the failing instance revokes what it
    /// granted before returning.
    pub(crate) fn init(&mut self) -> Result<(), Win32Error> {
        let current = open_current_process_token()?;
        let sids = SidSet::new(current.raw())?;
        let preparing = self.apply_grants(&sids);
        if let Err(error) = preparing {
            self.revoke_revocable();
            return Err(error);
        }
        let workspace_write = self.mode == ConfinedSandboxMode::WorkspaceWrite;
        let write_sids: Vec<windows_sys::Win32::Security::PSID> = [
            self.workspace_grant.as_ref().map(AclWriteGrant::sid),
            self.temp_grant.as_ref().map(AclWriteGrant::sid),
        ]
        .into_iter()
        .flatten()
        .collect();
        let token = create_restricted_token(
            current.raw(),
            &sids,
            &write_sids,
            if workspace_write {
                TokenMode::WorkspaceWrite
            } else {
                TokenMode::ReadOnly
            },
        )?;
        if let Err(error) = restrict_token_integrity(token.raw(), sids.low_label.as_sid()) {
            self.revoke_revocable();
            return Err(error);
        }
        // New objects take their DACL from the token's default DACL, which names
        // no restricting SID. Merge a full-access ACE for the private temp SID
        // when there is one (so one session's default-DACL objects never acquire
        // the shared workspace capability), else the workspace SID, else
        // EVERYONE under read-only.
        let default_dacl_sid = self
            .temp_grant
            .as_ref()
            .map(AclWriteGrant::sid)
            .or_else(|| self.workspace_grant.as_ref().map(AclWriteGrant::sid))
            .unwrap_or_else(|| sids.world.as_sid());
        if let Err(error) = set_token_default_dacl_grant(token.raw(), default_dacl_sid) {
            self.revoke_revocable();
            return Err(error);
        }
        self.token = Some(token);
        Ok(())
    }

    /// Apply this instance's grants (owner mode only).
    fn apply_grants(&mut self, _sids: &SidSet) -> Result<(), Win32Error> {
        if !self.manage_dacls {
            return Ok(());
        }
        let writable = self.writable_dirs.clone();
        if let Some(grant) = self.workspace_grant.as_mut() {
            for path in writable {
                grant.add(&path, true)?;
            }
        }
        if let Some(grant) = self.temp_grant.as_mut()
            && let Some(dir) = self.temp_dir.clone()
        {
            // Record before granting: a post-apply throw must still revoke it.
            grant.add(&dir, false)?;
        }
        Ok(())
    }

    /// Revoke the revocable grants (fail-closed rollback path).
    fn revoke_revocable(&mut self) {
        for grant in [self.temp_grant.as_mut(), self.workspace_grant.as_mut()]
            .into_iter()
            .flatten()
        {
            // The workspace grant holds standing paths, so this revokes nothing
            // for it; calling it keeps one rollback path.
            let _ = grant.dispose();
        }
    }

    /// Rewrite the process environment's TMP/TEMP to the private temp
    /// directory, so the child (which inherits this block) writes there.
    pub(crate) fn rewrite_temp_environment(&self) -> Result<(), Win32Error> {
        let Some(dir) = self.temp_dir.as_deref() else {
            return Ok(());
        };
        let wide_dir = wide(dir.as_os_str());
        for name in ["TMP", "TEMP"] {
            let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let ok = unsafe { SetEnvironmentVariableW(wide_name.as_ptr(), wide_dir.as_ptr()) };
            if ok == 0 {
                return Err(
                    Win32Error::new("SetEnvironmentVariableW", last_error()).with_detail(name)
                );
            }
        }
        Ok(())
    }

    /// Ignore this process's own Ctrl+C.
    ///
    /// The confined child shares the console and keeps handling its own; the
    /// runner must survive to revoke grants and mirror the child's exit code.
    pub(crate) fn ignore_console_interrupt() -> Result<(), Win32Error> {
        if unsafe { SetConsoleCtrlHandler(None, 1) } == 0 {
            return Err(Win32Error::new("SetConsoleCtrlHandler", last_error()));
        }
        Ok(())
    }

    /// Spawn one child under the restricted token and wait for it.
    ///
    /// # Errors
    ///
    /// [`Win32Error`] when the child cannot be created; the child is never
    /// spawned unrestricted.
    pub(crate) fn run(
        &self,
        command: &str,
        args: &[String],
        cwd: &Path,
    ) -> Result<ChildOutcome, Win32Error> {
        let token = self.token.as_ref().ok_or_else(|| {
            Win32Error::new("AclSandbox", 0).with_detail("not initialized: call init() first")
        })?;
        run_inherited(token.raw(), command, args, cwd)
    }

    /// Revoke the revocable grants and report every cleanup failure.
    pub(crate) fn dispose(&mut self) -> Vec<Win32Error> {
        let mut failures = Vec::new();
        if self.manage_dacls
            && let Some(grant) = self.temp_grant.as_mut()
        {
            failures.extend(grant.dispose());
        }
        self.token = None;
        self.write_sid = None;
        self.temp_write_sid = None;
        failures
    }
}

/// The workspace write SID for a canonical workspace path.
pub(crate) fn workspace_sid_for(workspace_root: &Path) -> String {
    workspace_write_sid(&workspace_root.to_string_lossy())
}

/// The temp write SID for a private temp directory.
pub(crate) fn temp_sid_for(temp_dir: &Path) -> String {
    temp_write_sid(&temp_dir.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_options(temp: Option<PathBuf>) -> AclSandboxOptions {
        AclSandboxOptions {
            writable_dirs: vec![std::env::temp_dir()],
            temp_dir: temp.clone(),
            write_sid: Some("S-1-4-11-12".to_owned()),
            temp_write_sid: temp.map(|path| temp_sid_for(&path)),
            mode: ConfinedSandboxMode::WorkspaceWrite,
            manage_dacls: false,
        }
    }

    #[test]
    fn read_only_refuses_every_capability_input() {
        let base = AclSandboxOptions {
            writable_dirs: Vec::new(),
            temp_dir: None,
            write_sid: None,
            temp_write_sid: None,
            mode: ConfinedSandboxMode::ReadOnly,
            manage_dacls: false,
        };
        assert_eq!(base.validate(), Ok(()));
        assert_eq!(
            AclSandboxOptions {
                temp_dir: Some(std::env::temp_dir()),
                ..base.clone()
            }
            .validate()
            .expect_err("temp dir refused"),
            "AclSandbox read-only does not accept a temp directory"
        );
        assert_eq!(
            AclSandboxOptions {
                write_sid: Some("S-1-4-1-2".to_owned()),
                ..base
            }
            .validate()
            .expect_err("write sid refused"),
            "AclSandbox read-only does not accept write SIDs"
        );
    }

    #[test]
    fn workspace_write_requires_its_sid_pairing() {
        let temp = std::env::temp_dir().join("dsh-sandbox-validation-probe");
        assert_eq!(
            AclSandboxOptions {
                write_sid: None,
                ..workspace_options(Some(temp.clone()))
            }
            .validate()
            .expect_err("missing write sid"),
            "AclSandbox workspace-write requires a write SID —derive it from the workspace via \
             workspaceWriteSid()"
        );
        assert_eq!(
            AclSandboxOptions {
                temp_dir: None,
                ..workspace_options(None)
            }
            .validate()
            .expect_err("missing temp dir"),
            "AclSandbox workspace-write requires an explicit private temp directory or null"
        );
        assert_eq!(
            AclSandboxOptions {
                temp_write_sid: None,
                ..workspace_options(Some(temp.clone()))
            }
            .validate()
            .expect_err("missing temp sid"),
            "AclSandbox workspace-write with temp requires a temp write SID —derive it via \
             tempWriteSid()"
        );
        assert_eq!(
            AclSandboxOptions {
                temp_write_sid: Some("S-1-4-11-12".to_owned()),
                ..workspace_options(Some(temp))
            }
            .validate()
            .expect_err("shared sid"),
            "AclSandbox workspace and temp write SIDs must be distinct"
        );
    }

    #[test]
    fn a_missing_writable_directory_is_refused_by_name() {
        let missing = std::env::temp_dir().join("dsh-sandbox-missing-dir-probe");
        let error = AclSandboxOptions {
            writable_dirs: vec![missing.clone()],
            ..workspace_options(None)
        }
        .validate()
        .expect_err("missing dir");
        assert_eq!(
            error,
            format!(
                "AclSandbox writable dir does not exist or is not a directory: {}",
                missing.display()
            )
        );
    }
}
