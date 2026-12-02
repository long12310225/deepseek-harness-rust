//! Restricted-token construction.
//!
//! Ports the restricting-SID allowlist of
//! `packages/sandbox/sandbox-windows-acl/src/token.ts`. Every API result is
//! checked: a failed step throws [`Win32Error`] instead of silently running a
//! child with the full, unrestricted token.
//!
//! # The restricting-SID set
//!
//! - read-only: `[logon SID, EVERYONE]`
//! - workspace-write: `[logon SID, EVERYONE, workspace SID, temp SID]`
//!
//! The logon SID plus EVERYONE keep-alive group is shared by both modes: early
//! DLL initialization dies with `0xC0000142` and CNG (`\Device\CNG`) fails
//! without them. The capability SIDs join only workspace-write, so a standing
//! grant ACE from an earlier workspace-write period stays inert under read-only:
//! the write-restricted pass-2 check grants only what the restricting list
//! carries. `Authenticated Users` is absent from both lists (the WMI namespace
//! check fails and the `C:\` tree-creation escape closes), and
//! `INTERACTIVE`/`LOCAL` are absent from both (the host's `Public` tree grants
//! write to `INTERACTIVE`).
//!
//! The token is also lowered to Low integrity, the level the write grants'
//! mandatory labels are matched against, and its default DACL gains one
//! full-access ACE for a restricting SID so new objects the confined process
//! creates (stdio pipes, sync objects) pass their own write check.

use core::ffi::c_void;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SetEntriesInAclW, TRUSTEE_IS_SID,
    TRUSTEE_IS_UNKNOWN,
};
use windows_sys::Win32::Security::{
    ACL, ACL_REVISION, AddMandatoryAce, CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, GetLengthSid,
    GetTokenInformation, InitializeAcl, IsValidSid, PSID, SID_AND_ATTRIBUTES,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenDefaultDacl, TokenGroups, TokenIntegrityLevel, WRITE_RESTRICTED, WinLowLabelSid,
    WinWorldSid,
};
use windows_sys::Win32::System::SystemServices::{
    SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::identity::{SidBuffer, copy_sid, well_known_sid};
use super::win32::{LocalPtr, OwnedHandle, Win32Error, check_bool, last_error};

/// Rights `CreateRestrictedToken` needs on the current process token.
const CURRENT_TOKEN_ACCESS: u32 =
    TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY;

/// `FILE_ALL_ACCESS`, the mask of the default-DACL grant.
const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

/// The restricting-SID list shape for one mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenMode {
    /// No capability SIDs enter the restricting list.
    ReadOnly,
    /// The workspace and (optional) temp write SIDs join the restricting list.
    WorkspaceWrite,
}

/// Every SID allocation a restricted token needs, owned by the sandbox.
///
/// Kept together because `CreateRestrictedToken` reads the array during the
/// call and the default-DACL grant reads the marker SID afterwards; dropping
/// the set releases the three well-known/logon allocations the token borrowed.
pub(crate) struct SidSet {
    /// The token's logon session SID (`S-1-5-5-x-y`).
    pub(crate) logon: SidBuffer,
    /// `EVERYONE` (`S-1-1-0`), the keep-alive group and default-DACL marker.
    pub(crate) world: SidBuffer,
    /// The Low mandatory integrity SID (`S-1-16-4096`).
    pub(crate) low_label: SidBuffer,
}

impl SidSet {
    /// Build the well-known SIDs and copy the current token's logon SID.
    pub(crate) fn new(current_token: HANDLE) -> Result<Self, Win32Error> {
        Ok(Self {
            logon: find_logon_sid(current_token)?,
            world: well_known_sid(WinWorldSid)?,
            low_label: well_known_sid(WinLowLabelSid)?,
        })
    }
}

/// Open the current process's access token.
pub(crate) fn open_current_process_token() -> Result<OwnedHandle, Win32Error> {
    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), CURRENT_TOKEN_ACCESS, &raw mut token) };
    if ok == 0 {
        return Err(
            Win32Error::new("OpenProcessToken", last_error()).with_detail("current process token")
        );
    }
    if token.is_null() {
        return Err(
            Win32Error::new("OpenProcessToken", last_error()).with_detail("null token handle")
        );
    }
    Ok(OwnedHandle::new(token))
}

/// Find and copy the token's logon session SID (attribute
/// `SE_GROUP_LOGON_ID`).
///
/// The restricted token needs it for `WinSta0`/desktop and other per-logon
/// objects.
pub(crate) fn find_logon_sid(token: HANDLE) -> Result<SidBuffer, Win32Error> {
    let mut needed: u32 = 0;
    unsafe { GetTokenInformation(token, TokenGroups, std::ptr::null_mut(), 0, &raw mut needed) };
    if needed == 0 {
        return Err(Win32Error::new("GetTokenInformation", last_error())
            .with_detail("TokenGroups size query"));
    }
    let groups_offset = std::mem::offset_of!(TOKEN_GROUPS, Groups);
    if (needed as usize) < groups_offset + std::mem::size_of::<SID_AND_ATTRIBUTES>() {
        return Err(Win32Error::new("GetTokenInformation", last_error())
            .with_detail(format!("implausible TokenGroups size {needed}")));
    }
    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenGroups,
            buffer.as_mut_ptr().cast(),
            needed,
            &raw mut needed,
        )
    };
    if ok == 0 {
        return Err(Win32Error::new("GetTokenInformation", last_error()).with_detail("TokenGroups"));
    }
    let group_count = u32::from_ne_bytes(buffer[0..4].try_into().expect("group count"));
    // SID_AND_ATTRIBUTES { PSID Sid; DWORD Attributes; } — the pointer width comes
    // from the target, so the offsets stay correct on a 32-bit build too.
    let entry_size = std::mem::size_of::<SID_AND_ATTRIBUTES>();
    let pointer_size = std::mem::size_of::<usize>();
    let attributes_offset = std::mem::offset_of!(SID_AND_ATTRIBUTES, Attributes);
    for index in 0..group_count as usize {
        let entry = groups_offset + index * entry_size;
        if entry + entry_size > buffer.len() {
            break;
        }
        let sid_ptr = usize::from_ne_bytes(
            buffer[entry..entry + pointer_size]
                .try_into()
                .expect("sid pointer"),
        );
        let attributes = u32::from_ne_bytes(
            buffer[entry + attributes_offset..entry + attributes_offset + 4]
                .try_into()
                .expect("attributes"),
        );
        // `SE_GROUP_LOGON_ID` has bit 31 set, so the flags compare as unsigned.
        if sid_ptr == 0 || (attributes & SE_GROUP_LOGON_ID as u32) != SE_GROUP_LOGON_ID as u32 {
            continue;
        }
        let sid: PSID = std::ptr::with_exposed_provenance_mut(sid_ptr);
        if unsafe { IsValidSid(sid) } == 0 {
            return Err(Win32Error::new("IsValidSid", last_error())
                .with_detail(format!("logon SID group {index}")));
        }
        return copy_sid(sid);
    }
    Err(
        Win32Error::new("CreateRestrictedToken", 0).with_detail(format!(
            "no logon SID found among {group_count} token groups"
        )),
    )
}

/// Create the write-restricted token for one mode.
///
/// `write_sids` are the workspace and optional temp capability SIDs
/// (workspace-write only). Any failure fails closed: no child is ever spawned
/// unrestricted.
pub(crate) fn create_restricted_token(
    current: HANDLE,
    sids: &SidSet,
    write_sids: &[PSID],
    mode: TokenMode,
) -> Result<OwnedHandle, Win32Error> {
    let mut restricting: Vec<SID_AND_ATTRIBUTES> = vec![
        SID_AND_ATTRIBUTES {
            Sid: sids.logon.as_sid(),
            Attributes: 0,
        },
        SID_AND_ATTRIBUTES {
            Sid: sids.world.as_sid(),
            Attributes: 0,
        },
    ];
    if mode == TokenMode::WorkspaceWrite {
        if write_sids.is_empty() {
            return Err(Win32Error::new("CreateRestrictedToken", 0)
                .with_detail("workspace-write restricting list requires at least one write SID"));
        }
        for sid in write_sids {
            restricting.push(SID_AND_ATTRIBUTES {
                Sid: *sid,
                Attributes: 0,
            });
        }
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        CreateRestrictedToken(
            current,
            DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            restricting.len() as u32,
            restricting.as_ptr(),
            &raw mut token,
        )
    };
    if ok == 0 {
        return Err(Win32Error::new("CreateRestrictedToken", last_error())
            .with_detail(format!("restricting SIDs: {}", restricting.len())));
    }
    if token.is_null() {
        return Err(
            Win32Error::new("CreateRestrictedToken", last_error()).with_detail("null token handle")
        );
    }
    Ok(OwnedHandle::new(token))
}

/// Lower the restricted token's integrity level to Low.
///
/// A token left at Medium would ignore the Low no-write-up labels every write
/// grant applies.
pub(crate) fn restrict_token_integrity(token: HANDLE, low_label: PSID) -> Result<(), Win32Error> {
    let sid_length = unsafe { GetLengthSid(low_label) };
    if sid_length == 0 {
        return Err(
            Win32Error::new("GetLengthSid", last_error()).with_detail("Low integrity label SID")
        );
    }
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: low_label,
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    // The oracle sizes this buffer as the label struct plus the SID length while
    // the SID itself stays referenced; keep that exact length.
    let mut buffer = vec![0u8; std::mem::size_of::<TOKEN_MANDATORY_LABEL>() + sid_length as usize];
    let label_bytes = unsafe {
        std::slice::from_raw_parts(
            (&raw const label).cast::<u8>(),
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>(),
        )
    };
    buffer[..label_bytes.len()].copy_from_slice(label_bytes);
    check_bool(
        unsafe {
            SetTokenInformation(
                token,
                TokenIntegrityLevel,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
            )
        },
        "SetTokenInformation",
        Some("TokenIntegrityLevel (Low)"),
    )
}

/// Merge one full-access allow ACE for `sid` into the token's default DACL.
///
/// The DACL every new object the token holder creates takes comes from this
/// default; the inherited one names no restricting SID, so a new anonymous pipe
/// would fail the write pass-2 check at creation and break every piped-stdio
/// grandchild spawn. Object creation itself stays gated by the parent
/// container's DACL, so files outside the granted trees remain uncreatable.
pub(crate) fn set_token_default_dacl_grant(token: HANDLE, sid: PSID) -> Result<(), Win32Error> {
    let mut needed: u32 = 0;
    unsafe {
        GetTokenInformation(
            token,
            TokenDefaultDacl,
            std::ptr::null_mut(),
            0,
            &raw mut needed,
        )
    };
    if needed == 0 {
        return Err(Win32Error::new("GetTokenInformation", last_error())
            .with_detail("TokenDefaultDacl size query"));
    }
    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenDefaultDacl,
            buffer.as_mut_ptr().cast(),
            needed,
            &raw mut needed,
        )
    };
    if ok == 0 {
        return Err(
            Win32Error::new("GetTokenInformation", last_error()).with_detail("TokenDefaultDacl")
        );
    }
    let current_dacl: *mut ACL =
        unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<*mut ACL>()) };
    if current_dacl.is_null() {
        return Err(Win32Error::new("GetTokenInformation", last_error())
            .with_detail("the token carries no default DACL to extend"));
    }
    let entry = explicit_access(
        sid,
        GRANT_ACCESS,
        FILE_ALL_ACCESS,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    );
    let mut new_dacl: *mut ACL = std::ptr::null_mut();
    let status = unsafe { SetEntriesInAclW(1, &raw const entry, current_dacl, &raw mut new_dacl) };
    if status != 0 {
        return Err(Win32Error::new("SetEntriesInAclW", status).with_detail("default DACL merge"));
    }
    let new_dacl = LocalPtr::new(new_dacl);
    if new_dacl.is_null() {
        return Err(
            Win32Error::new("SetEntriesInAclW", status).with_detail("null merged default DACL")
        );
    }
    // TOKEN_DEFAULT_DACL { PACL DefaultDacl; } — the struct is exactly the
    // pointer, and SetTokenInformation copies the ACL before returning.
    let info = (new_dacl.raw() as usize).to_ne_bytes();
    let ok = unsafe {
        SetTokenInformation(
            token,
            TokenDefaultDacl,
            info.as_ptr().cast::<c_void>(),
            info.len() as u32,
        )
    };
    if ok == 0 {
        return Err(
            Win32Error::new("SetTokenInformation", last_error()).with_detail("TokenDefaultDacl")
        );
    }
    Ok(())
}

/// Pack one `EXPLICIT_ACCESS_W` naming `sid` as the trustee.
///
/// The trustee form is a SID pointer (`TRUSTEE_IS_SID`); the access mode is the
/// caller's (`GRANT_ACCESS`, `DENY_ACCESS`, or `REVOKE_ACCESS` with mask 0).
pub(crate) fn explicit_access(
    sid: PSID,
    access_mode: i32,
    permissions: u32,
    inheritance: u32,
) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: permissions,
        grfAccessMode: access_mode,
        grfInheritance: inheritance,
        Trustee: windows_sys::Win32::Security::Authorization::TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast(),
        },
    }
}

/// Build the Low no-write-up mandatory label ACL every write grant applies.
pub(crate) fn build_low_label_acl(low_label: PSID) -> Result<LocalPtr<ACL>, Win32Error> {
    let sid_length = unsafe { GetLengthSid(low_label) };
    if sid_length == 0 {
        return Err(
            Win32Error::new("GetLengthSid", last_error()).with_detail("Low mandatory label SID")
        );
    }
    // ACL header (8) + ACE header/mask (8) + inline SID.
    let acl_length = 8 + 8 + sid_length;
    let memory = unsafe {
        windows_sys::Win32::System::Memory::LocalAlloc(
            windows_sys::Win32::System::Memory::LPTR,
            acl_length as usize,
        )
    };
    if memory.is_null() {
        return Err(
            Win32Error::new("LocalAlloc", last_error()).with_detail("Low mandatory label ACL")
        );
    }
    let acl = LocalPtr::new(memory.cast::<ACL>());
    let ok = unsafe { InitializeAcl(acl.raw(), acl_length, ACL_REVISION) };
    if ok == 0 {
        return Err(
            Win32Error::new("InitializeAcl", last_error()).with_detail("Low mandatory label ACL")
        );
    }
    let ok = unsafe {
        AddMandatoryAce(
            acl.raw(),
            ACL_REVISION,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low_label,
        )
    };
    if ok == 0 {
        return Err(
            Win32Error::new("AddMandatoryAce", last_error()).with_detail("Low mandatory label ACL")
        );
    }
    Ok(acl)
}
