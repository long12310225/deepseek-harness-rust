//! Capability-SID identities and well-known SIDs.
//!
//! Ports `packages/sandbox/sandbox-windows-acl/src/workspace-sid.ts` and the
//! SID helpers of `token.ts`/`ffi.ts`. The write identities are derived, never
//! stored: the workspace SID is a function of the canonical workspace path, so
//! the same workspace mints one identity across sessions and server restarts,
//! and each private temp directory mints its own.
//!
//! The SID string is not a secret. Its power comes only from the ACEs that name
//! it, which exist on the granted tree and nowhere else, and from the restricted
//! token that carries it.

use sha2::{Digest, Sha256};

use windows_sys::Win32::Security::{
    CopySid, CreateWellKnownSid, GetLengthSid, IsValidSid, PSID, SECURITY_MAX_SID_SIZE,
};

use super::win32::{LocalPtr, Win32Error, last_error};

/// Sub-authority range the derivation folds into, matching the shape the token
/// and ACE layers carry (`(2^30 - 1)` is the oracle's modulus).
const SUB_AUTHORITY_MODULUS: u32 = (1 << 30) - 1;

/// Storage for one SID. `SECURITY_MAX_SID_SIZE` bytes, word-aligned so every
/// SID-shaped access is aligned; the caller tracks its own valid length.
#[derive(Clone, Copy)]
pub(crate) struct SidBuffer([u32; 17]);

impl SidBuffer {
    /// An empty buffer.
    pub(crate) const fn new() -> Self {
        Self([0; 17])
    }

    /// The buffer as a SID pointer.
    pub(crate) fn as_sid(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }

    /// The buffer size as the Win32 `cbSid` argument.
    pub(crate) fn size_slot() -> u32 {
        SECURITY_MAX_SID_SIZE
    }
}

/// Derive the workspace's write SID (`S-1-4-x-y`) from its canonical path.
///
/// The SID is a deterministic capability, so two spellings of one workspace
/// derive one SID and the workspace-root ACE materializes once per workspace per
/// machine, after which every provision hits the exact-ACE skip.
pub fn workspace_write_sid(workspace_root: &str) -> String {
    let digest = Sha256::digest(workspace_root.as_bytes());
    let first = fold(&digest, 0);
    let second = fold(&digest, 4);
    format!("S-1-4-{first}-{second}")
}

/// Derive one private temp directory's write SID (`S-1-4-x-y-1`).
///
/// The fixed third sub-authority domain-separates temp identities from every
/// two-sub-authority workspace SID, so a workspace capability can never open
/// another session's private temp tree.
pub fn temp_write_sid(temp_dir: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"temp\0");
    hasher.update(temp_dir.as_bytes());
    let digest = hasher.finalize();
    let first = fold(&digest, 0);
    let second = fold(&digest, 4);
    format!("S-1-4-{first}-{second}-1")
}

/// One 30-bit sub-authority from four digest bytes, biased away from zero.
fn fold(digest: &[u8], offset: usize) -> u32 {
    let mut word = [0u8; 4];
    word.copy_from_slice(&digest[offset..offset + 4]);
    (u32::from_le_bytes(word) % SUB_AUTHORITY_MODULUS) + 1
}

/// Parse an SDDL SID string into an allocator-owned SID.
pub(crate) fn parse_sid(sid: &str) -> Result<LocalPtr<core::ffi::c_void>, Win32Error> {
    let wide: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();
    let mut slot: PSID = std::ptr::null_mut();
    let ok = unsafe {
        windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW(
            wide.as_ptr(),
            &raw mut slot,
        )
    };
    if ok == 0 {
        return Err(Win32Error::new("ConvertStringSidToSidW", last_error()).with_detail(sid));
    }
    if slot.is_null() {
        return Err(Win32Error::new("ConvertStringSidToSidW", last_error()).with_detail(sid));
    }
    Ok(LocalPtr::new(slot))
}

/// Create one well-known SID in caller-owned storage.
pub(crate) fn well_known_sid(
    sid_type: windows_sys::Win32::Security::WELL_KNOWN_SID_TYPE,
) -> Result<SidBuffer, Win32Error> {
    let buffer = SidBuffer::new();
    let mut size = SidBuffer::size_slot();
    let ok = unsafe {
        CreateWellKnownSid(
            sid_type,
            std::ptr::null_mut(),
            buffer.as_sid(),
            &raw mut size,
        )
    };
    if ok == 0 {
        return Err(Win32Error::new("CreateWellKnownSid", last_error())
            .with_detail(format!("type {sid_type}")));
    }
    if unsafe { IsValidSid(buffer.as_sid()) } == 0 {
        return Err(Win32Error::new("IsValidSid", last_error())
            .with_detail(format!("CreateWellKnownSid type {sid_type}")));
    }
    Ok(buffer)
}

/// Copy one SID into caller-owned storage, checking every step the way the
/// oracle's logon-SID extraction does.
pub(crate) fn copy_sid(source: PSID) -> Result<SidBuffer, Win32Error> {
    let length = unsafe { GetLengthSid(source) };
    if length == 0 {
        return Err(Win32Error::new("GetLengthSid", last_error()));
    }
    if length > SECURITY_MAX_SID_SIZE {
        return Err(
            Win32Error::new("CopySid", 0).with_detail(format!("implausible SID length {length}"))
        );
    }
    let buffer = SidBuffer::new();
    let ok = unsafe { CopySid(length, buffer.as_sid(), source) };
    if ok == 0 {
        return Err(Win32Error::new("CopySid", last_error()));
    }
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_sid_is_deterministic_per_canonical_path() {
        let first = workspace_write_sid("C:\\work\\project");
        assert_eq!(first, workspace_write_sid("C:\\work\\project"));
        assert_ne!(first, workspace_write_sid("C:\\work\\other"));
        assert!(first.starts_with("S-1-4-"));
        // Two sub-authorities, both inside the 30-bit range and never zero.
        let parts: Vec<u64> = first[6..]
            .split('-')
            .map(|part| part.parse().expect("sub-authority"))
            .collect();
        assert_eq!(parts.len(), 2);
        for part in parts {
            assert!((1..=(1 << 30) - 1).contains(&part), "{part}");
        }
    }

    #[test]
    fn the_temp_sid_is_domain_separated_from_workspace_sids() {
        let temp = temp_write_sid("C:\\temp\\dsh-abc");
        assert!(temp.starts_with("S-1-4-"));
        assert_eq!(temp, temp_write_sid("C:\\temp\\dsh-abc"));
        assert_ne!(temp, temp_write_sid("C:\\temp\\dsh-def"));
        // The trailing `-1` domain separator is what keeps a two-sub-authority
        // workspace identity from ever colliding with a temp identity.
        assert_eq!(temp.split('-').count(), 6);
        assert_ne!(temp, workspace_write_sid("C:\\temp\\dsh-abc"));
    }

    #[test]
    fn a_malformed_sid_string_is_refused() {
        assert!(parse_sid("not-a-sid").is_err());
        assert!(parse_sid("S-1-4-1").is_ok());
    }
}
