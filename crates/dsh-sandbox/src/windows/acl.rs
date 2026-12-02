//! DACL editing: the capability-SID write grant, its revoke, and the per-path
//! lock that serializes both.
//!
//! Ports `packages/sandbox/sandbox-windows-acl/src/acl.ts`. Each grant applies
//! three edits in ONE `SetNamedSecurityInfoW` call:
//!
//! 1. the capability-SID allow ACE (`GRANT_MASK`: write + delete + delete-child,
//!    without `WRITE_DAC`/`WRITE_OWNER`, so a confined child can never rewrite
//!    the DACL or take ownership to escape the allowlist);
//! 2. a Deny ACE removing the ambient `FILE_DELETE_CHILD` right from `EVERYONE`
//!    —Windows also authorizes a delete through the parent directory's
//!    `FILE_DELETE_CHILD`, which the write-restricted intersection does not
//!    reach, and every granted root carries the Low label that clears the
//!    integrity check;
//! 3. the Low no-write-up mandatory label, inherited by child containers and
//!    objects.
//!
//! The ACE, the deny, and the label together are the idempotent skip: an exact
//! re-grant releases the descriptor instead of re-applying the identical
//! security descriptor across the whole tree (eager inheritance, minutes on a
//! large workspace).
//!
//! A whole get-merge-set sequence runs under an exclusive per-path lock so two
//! sandbox instances cannot clobber each other's ACEs.

use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::Authorization::{
    DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, REVOKE_ACCESS,
    SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, LABEL_SECURITY_INFORMATION,
    PSID, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_DELETE_CHILD, FILE_SHARE_READ, FILE_SHARE_WRITE, LOCKFILE_EXCLUSIVE_LOCK, LockFileEx,
    UnlockFileEx,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::SystemServices::SYSTEM_MANDATORY_LABEL_NO_WRITE_UP;

use super::token::{build_low_label_acl, explicit_access};
use super::win32::{LocalPtr, Win32Error, last_error, wide};

/// `ACCESS_ALLOWED_ACE_TYPE`.
pub(crate) const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
/// `ACCESS_DENIED_ACE_TYPE`, whose `Mask`/`SID` layout matches the allowed ACE's.
pub(crate) const ACCESS_DENIED_ACE_TYPE: u8 = 1;
/// `SYSTEM_MANDATORY_LABEL_ACE_TYPE`.
pub(crate) const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;

/// `FILE_GENERIC_WRITE`.
const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
/// `DELETE`.
const DELETE: u32 = 0x0001_0000;
/// Standard rights excluded from the write capability grant, so the mask never
/// confers `WRITE_DAC`, `WRITE_OWNER`, or `DELETE` on the object itself.
const STANDARD_RIGHTS_WRITE: u32 = 0x0002_0000;

/// Capability-SID access mask: write, delete, and child deletion, without the
/// standard rights that would let the child rewrite the DACL.
pub(crate) const GRANT_MASK: u32 =
    (FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD) & !STANDARD_RIGHTS_WRITE;

/// One directory's current explicit DACL and mandatory label, plus the
/// descriptor allocation that owns both.
struct CurrentSecurity {
    dacl: *mut ACL,
    label: *mut ACL,
    descriptor: LocalPtr<core::ffi::c_void>,
}

/// Read the directory's explicit DACL and mandatory label.
///
/// Allocation contract: the ACL pointers live INSIDE the descriptor allocation,
/// so only the descriptor may be freed, and never before `SetEntriesInAclW` has
/// consumed the ACL. Freeing an ACL pointer directly corrupts the heap.
fn read_current_security(path: &std::path::Path) -> Result<CurrentSecurity, Win32Error> {
    let wide_path = wide(path.as_os_str());
    let mut owner: PSID = std::ptr::null_mut();
    let mut group: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut label: *mut ACL = std::ptr::null_mut();
    let mut descriptor: *mut core::ffi::c_void = std::ptr::null_mut();
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            &raw mut owner,
            &raw mut group,
            &raw mut dacl,
            &raw mut label,
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(Win32Error::new("GetNamedSecurityInfoW", status)
            .with_detail(path.display().to_string()));
    }
    Ok(CurrentSecurity {
        dacl,
        label,
        descriptor: LocalPtr::new(descriptor),
    })
}

/// True when the ACL carries the EXACT entry `(aceType, inheritance, mask, sid)`.
///
/// The ACE's SID is inline (embedded after the 4-byte mask), so it is compared
/// through `EqualSid` against the trustee SID rather than dereferenced. A
/// malformed header answers "no exact entry", so the caller falls back to the
/// merge-apply path, which owns the robust failure handling.
fn has_exact_entry(acl: *mut ACL, ace_type: u8, inheritance: u32, mask: u32, sid: PSID) -> bool {
    let header = acl.cast::<u8>();
    let acl_size = u16::from_ne_bytes(unsafe { *header.add(2).cast::<[u8; 2]>() }) as usize;
    let ace_count = u16::from_ne_bytes(unsafe { *header.add(4).cast::<[u8; 2]>() });
    if acl_size < 8 {
        return false;
    }
    let mut offset = 8usize;
    for _ in 0..ace_count {
        let ace = unsafe { header.add(offset) };
        let ace_size = u16::from_ne_bytes(unsafe { *ace.add(2).cast::<[u8; 2]>() }) as usize;
        if ace_size < 8 || offset + ace_size > acl_size {
            return false;
        }
        let entry_type = unsafe { *ace };
        let entry_flags = unsafe { *ace.add(1) };
        let entry_mask = u32::from_ne_bytes(unsafe { *ace.add(4).cast::<[u8; 4]>() });
        if entry_type == ace_type && u32::from(entry_flags) == inheritance && entry_mask == mask {
            let inline_sid: PSID = unsafe { ace.add(8).cast() };
            if unsafe { EqualSid(inline_sid, sid) } != 0 {
                return true;
            }
        }
        offset += ace_size;
    }
    false
}

/// True when the exact write grant this module would add is already present.
fn has_exact_grant(dacl: *mut ACL, sid: PSID) -> bool {
    has_exact_entry(
        dacl,
        ACCESS_ALLOWED_ACE_TYPE,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        GRANT_MASK,
        sid,
    )
}

/// True when the exact ambient-delete deny is already present.
fn has_exact_deny(dacl: *mut ACL, world: PSID) -> bool {
    has_exact_entry(
        dacl,
        ACCESS_DENIED_ACE_TYPE,
        CONTAINER_INHERIT_ACE,
        FILE_DELETE_CHILD,
        world,
    )
}

/// True when the exact Low label ACE is already present.
fn has_exact_label(label: *mut ACL, low_label: PSID) -> bool {
    has_exact_entry(
        label,
        SYSTEM_MANDATORY_LABEL_ACE_TYPE,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
        low_label,
    )
}

/// True when another capability grant stands on this DACL, so a revoke must
/// leave the shared Low label in place.
fn has_foreign_grant(dacl: *mut ACL, sid: PSID) -> bool {
    let header = dacl.cast::<u8>();
    let acl_size = u16::from_ne_bytes(unsafe { *header.add(2).cast::<[u8; 2]>() }) as usize;
    let ace_count = u16::from_ne_bytes(unsafe { *header.add(4).cast::<[u8; 2]>() });
    if acl_size < 8 {
        return false;
    }
    let mut offset = 8usize;
    for _ in 0..ace_count {
        let ace = unsafe { header.add(offset) };
        let ace_size = u16::from_ne_bytes(unsafe { *ace.add(2).cast::<[u8; 2]>() }) as usize;
        if ace_size < 8 || offset + ace_size > acl_size {
            return false;
        }
        let is_grant = unsafe { *ace } == ACCESS_ALLOWED_ACE_TYPE
            && u32::from_ne_bytes(unsafe { *ace.add(4).cast::<[u8; 4]>() }) == GRANT_MASK;
        if is_grant {
            let inline_sid: PSID = unsafe { ace.add(8).cast() };
            if unsafe { EqualSid(inline_sid, sid) } == 0 {
                return true;
            }
        }
        offset += ace_size;
    }
    false
}

/// The mandatory-label half of an apply.
enum LabelEdit {
    /// Apply a freshly built label ACL.
    Apply(LocalPtr<ACL>),
    /// Clear the label.
    Clear,
    /// Leave the label untouched.
    Keep,
}

/// Shared tail of [`grant_write`] and [`revoke_write`].
fn merge_and_apply(
    path: &std::path::Path,
    entries: &[EXPLICIT_ACCESS_W],
    current: CurrentSecurity,
    label_edit: LabelEdit,
    label: &str,
) -> Result<(), Win32Error> {
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    let merge_status = unsafe {
        SetEntriesInAclW(
            entries.len() as u32,
            entries.as_ptr(),
            current.dacl,
            &raw mut new_acl,
        )
    };
    if merge_status != 0 {
        return Err(Win32Error::new("SetEntriesInAclW", merge_status)
            .with_detail(format!("{label}({})", path.display())));
    }
    let new_acl = LocalPtr::new(new_acl);
    if new_acl.is_null() {
        return Err(Win32Error::new("SetEntriesInAclW", last_error())
            .with_detail(format!("{label}({}): null new ACL", path.display())));
    }
    // The descriptor block (the old DACL included) is dead after the merge.
    drop(current.descriptor);
    let wide_path = wide(path.as_os_str());
    let (security_info, label_acl) = match &label_edit {
        LabelEdit::Apply(acl) => (
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            acl.raw(),
        ),
        LabelEdit::Clear => (
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
        ),
        LabelEdit::Keep => (DACL_SECURITY_INFORMATION, std::ptr::null_mut()),
    };
    let apply_status = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            security_info,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_acl.raw(),
            label_acl,
        )
    };
    if apply_status != 0 {
        return Err(Win32Error::new("SetNamedSecurityInfoW", apply_status)
            .with_detail(format!("{label}({})", path.display())));
    }
    Ok(())
}

/// Grant [`GRANT_MASK`] to the capability SID on `path`, deny `EVERYONE` the
/// ambient `FILE_DELETE_CHILD` right, and apply the Low mandatory label —one
/// merge, idempotent, under the per-path lock.
pub(crate) fn grant_write(
    path: &std::path::Path,
    sid: PSID,
    low_label: PSID,
    world: PSID,
) -> Result<(), Win32Error> {
    with_path_lock(path, || {
        let current = read_current_security(path)?;
        if !current.dacl.is_null()
            && !current.label.is_null()
            && has_exact_grant(current.dacl, sid)
            && has_exact_deny(current.dacl, world)
            && has_exact_label(current.label, low_label)
        {
            // The exact ACE, deny, and label stand: releasing the descriptor is
            // the whole operation.
            drop(current.descriptor);
            return Ok(());
        }
        let label_acl = build_low_label_acl(low_label)?;
        let entries = [
            explicit_access(world, DENY_ACCESS, FILE_DELETE_CHILD, CONTAINER_INHERIT_ACE),
            explicit_access(
                sid,
                GRANT_ACCESS,
                GRANT_MASK,
                SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            ),
        ];
        merge_and_apply(
            path,
            &entries,
            current,
            LabelEdit::Apply(label_acl),
            "grantWrite",
        )
    })
}

/// Remove every ACE for the capability SID from the directory DACL.
///
/// The shared Low label is cleared only when no other capability grant remains
/// on the directory: two grants may target one directory, and the surviving one
/// still needs the label for its child's writes. Returns whether an ACE removal
/// was attempted (false when the directory carries no DACL at all).
pub(crate) fn revoke_write(path: &std::path::Path, sid: PSID) -> Result<bool, Win32Error> {
    with_path_lock(path, || {
        let current = read_current_security(path)?;
        if current.dacl.is_null() {
            drop(current.descriptor);
            return Ok(false);
        }
        let clear = !has_foreign_grant(current.dacl, sid);
        let entries = [explicit_access(
            sid,
            REVOKE_ACCESS,
            0,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        )];
        let label_edit = if clear {
            LabelEdit::Clear
        } else {
            LabelEdit::Keep
        };
        merge_and_apply(path, &entries, current, label_edit, "revokeWrite")?;
        Ok(true)
    })
}

/// The lock file path for one protected directory:
/// `<temp>\dsh-acl-locks\<first 16 hex of sha256(lowercased path)>.lock`.
///
/// The lock root derives from the ambient temp path, never from runner argv or
/// the harness data directory, and lowercasing maps Windows's
/// case-insensitive path spellings onto one lock.
fn lock_file_path(path: &std::path::Path) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(path.to_string_lossy().to_lowercase().as_bytes());
    let mut hex = String::with_capacity(32);
    for byte in &digest[..8] {
        hex.push_str(&format!("{byte:02x}"));
    }
    std::env::temp_dir()
        .join("dsh-acl-locks")
        .join(format!("{hex}.lock"))
}

/// Run `action` holding the per-path exclusive lock.
///
/// `CreateFileW`-equivalent open with share read/write but NOT delete (a
/// deletable lock file could be removed and recreated under the holder), then a
/// one-byte `LockFileEx`, then `UnlockFileEx`. Fail-closed: a lock or unlock
/// failure is an error, while an `action` failure still unlocks and rethrows the
/// original error.
fn with_path_lock<T>(
    path: &std::path::Path,
    action: impl FnOnce() -> Result<T, Win32Error>,
) -> Result<T, Win32Error> {
    let lock_path = lock_file_path(path);
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Win32Error::new("CreateDirectoryW", 0)
                .with_detail(format!("{}: {error}", parent.display()))
        })?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&lock_path)
        .map_err(|error| {
            Win32Error::new("CreateFileW", 0)
                .with_detail(format!("{}: {error}", lock_path.display()))
        })?;
    let handle = file.as_raw_handle() as HANDLE;
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    let locked = unsafe {
        LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK,
            0,
            1,
            0,
            &raw mut overlapped,
        )
    };
    if locked == 0 {
        return Err(Win32Error::new("LockFileEx", last_error())
            .with_detail(lock_path.display().to_string()));
    }
    let outcome = action();
    let unlocked = unsafe { UnlockFileEx(handle, 0, 1, 0, &raw mut overlapped) };
    if unlocked == 0 {
        return Err(Win32Error::new("UnlockFileEx", last_error())
            .with_detail(lock_path.display().to_string()));
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grant_mask_never_confers_dacl_control() {
        // WRITE_DAC (0x40000) and WRITE_OWNER (0x80000) must stay out, or the
        // confined child could rewrite the allowlist it is confined by.
        assert_eq!(GRANT_MASK & 0x0004_0000, 0);
        assert_eq!(GRANT_MASK & 0x0008_0000, 0);
        assert_eq!(GRANT_MASK & STANDARD_RIGHTS_WRITE, 0);
        assert_ne!(GRANT_MASK & DELETE, 0);
    }

    #[test]
    fn the_ace_type_constants_match_the_acl_editor() {
        assert_eq!(ACCESS_ALLOWED_ACE_TYPE, 0);
        assert_eq!(SYSTEM_MANDATORY_LABEL_ACE_TYPE, 0x11);
    }

    #[test]
    fn the_lock_file_is_one_per_case_folded_path() {
        let first = lock_file_path(std::path::Path::new("C:\\Work\\Project"));
        let second = lock_file_path(std::path::Path::new("c:\\work\\project"));
        assert_eq!(first, second);
        assert!(
            first
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".lock"))
        );
        assert_ne!(
            first,
            lock_file_path(std::path::Path::new("C:\\Work\\Other"))
        );
        assert!(
            first
                .parent()
                .and_then(|parent| parent.file_name())
                .is_some_and(|name| name == "dsh-acl-locks")
        );
    }
}
