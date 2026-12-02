//! Provider-lifetime write grants.
//!
//! Ports `packages/sandbox/sandbox-windows-acl/src/grant.ts`. The sandbox seam
//! holds one STANDING workspace grant per workspace (its ACEs are the
//! cross-session reuse cache and outlive the provider) and one REVOCABLE temp
//! grant per live session/workspace pair (revoked on dispose, so an inheritable
//! ACE never outlives its session's temp directory).
//!
//! Fail-closed: `add` records the path before granting (a post-apply throw must
//! still revoke it, and revoking an ungranted path is a no-op merge) and
//! `dispose` reports every cleanup failure instead of masking the first.

use core::ffi::c_void;

use std::path::{Path, PathBuf};

use windows_sys::Win32::Security::{PSID, WinLowLabelSid, WinWorldSid};

use super::acl::{grant_write, revoke_write};
use super::identity::{SidBuffer, parse_sid, well_known_sid};
use super::win32::{LocalPtr, Win32Error};

/// One write SID's materialized ACL edits.
pub(crate) struct AclWriteGrant {
    sid: LocalPtr<c_void>,
    low_label: SidBuffer,
    world: SidBuffer,
    revocable: Vec<PathBuf>,
    standing: Vec<PathBuf>,
}

impl AclWriteGrant {
    /// Parse the SID string and build the Low label / world SIDs the grants
    /// name. No ACEs are applied yet.
    pub(crate) fn create(write_sid: &str) -> Result<Self, Win32Error> {
        Ok(Self {
            sid: parse_sid(write_sid)?,
            low_label: well_known_sid(WinLowLabelSid)?,
            world: well_known_sid(WinWorldSid)?,
            revocable: Vec::new(),
            standing: Vec::new(),
        })
    }

    /// The SID pointer the ACL edits name.
    pub(crate) fn sid(&self) -> PSID {
        self.sid.as_sid()
    }

    /// Grant the write ACE, the ambient-delete deny, and the Low label on one
    /// directory.
    ///
    /// `standing` edits outlive this grant (the workspace reuse cache; `dispose`
    /// skips revoking them).
    pub(crate) fn add(&mut self, path: &Path, standing: bool) -> Result<(), Win32Error> {
        if standing {
            self.standing.push(path.to_path_buf());
        } else {
            self.revocable.push(path.to_path_buf());
        }
        grant_write(
            path,
            self.sid.as_sid(),
            self.low_label.as_sid(),
            self.world.as_sid(),
        )
    }

    /// Revoke every revocable grant (standing edits stay) and report every
    /// cleanup failure.
    pub(crate) fn dispose(&mut self) -> Vec<Win32Error> {
        let mut failures = Vec::new();
        let revocable = std::mem::take(&mut self.revocable);
        for path in &revocable {
            if let Err(error) = revoke_write(path, self.sid.as_sid()) {
                failures.push(error);
            }
        }
        self.standing.clear();
        failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_builds_its_sid_and_records_nothing_before_use() {
        let grant = AclWriteGrant::create("S-1-4-1-2").expect("grant");
        assert!(!grant.sid().is_null());
        assert!(grant.revocable.is_empty());
        assert!(grant.standing.is_empty());
    }

    #[test]
    fn a_malformed_write_sid_fails_closed() {
        let error = match AclWriteGrant::create("not-a-sid") {
            Ok(_) => panic!("a malformed SID must be refused"),
            Err(error) => error,
        };
        assert_eq!(error.api, "ConvertStringSidToSidW");
    }
}
