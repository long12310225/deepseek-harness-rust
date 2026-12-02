//! Native Win32 helpers the ACL rung builds on.
//!
//! Every call site here checks its result: a Win32 failure becomes a
//! [`Win32Error`] naming the API, its exact code, and the subject the call
//! targeted. Nothing in this module lets a child run unrestricted on a failed
//! preparation step, and the error text is the oracle's
//! (`@deepseek-ai/dsh-win32-process`'s `Win32Error`): `Win32Error: <api> failed
//! (Win32 <code>): <detail>`.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::PSID;

/// One checked Win32 failure.
#[derive(Debug)]
pub(crate) struct Win32Error {
    /// The API whose checked result failed.
    pub api: &'static str,
    /// The exact `GetLastError` value or direct API status.
    pub code: u32,
    /// The subject the call targeted, when it has one.
    pub detail: Option<String>,
}

impl Win32Error {
    /// Build a failure for one API and code.
    pub(crate) fn new(api: &'static str, code: u32) -> Self {
        Self {
            api,
            code,
            detail: None,
        }
    }

    /// Attach the subject the failed call targeted.
    pub(crate) fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl std::fmt::Display for Win32Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The oracle renders a thrown `Win32Error` with its class name, so the
        // text embedded in a preparation failure carries that prefix.
        write!(
            formatter,
            "Win32Error: {} failed (Win32 {})",
            self.api, self.code
        )?;
        if let Some(detail) = &self.detail {
            write!(formatter, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Win32Error {}

/// The last-error value for the calling thread.
pub(crate) fn last_error() -> u32 {
    // `GetLastError` is a macro over TEB state in the C headers; the kernel32
    // export windows-sys exposes is the supported binding.
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

/// A checked call that reports `err` when its result is the failure sentinel.
pub(crate) fn check_bool(
    result: i32,
    api: &'static str,
    detail: Option<&str>,
) -> Result<(), Win32Error> {
    if result != 0 {
        return Ok(());
    }
    let mut error = Win32Error::new(api, last_error());
    if let Some(detail) = detail {
        error = error.with_detail(detail);
    }
    Err(error)
}

/// An owned kernel handle, closed on drop.
pub(crate) struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Take ownership of one handle.
    pub(crate) fn new(handle: HANDLE) -> Self {
        Self(handle)
    }

    /// The raw handle.
    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// A pointer the allocator owns (`LocalAlloc`, `CreateWellKnownSid`,
/// `ConvertStringSidToSidW`, `GetNamedSecurityInfoW`, `SetEntriesInAclW`),
/// released with `LocalFree` on drop.
pub(crate) struct LocalPtr<T>(*mut T);

// SAFETY: a `LocalPtr` owns its allocation outright. It is only mutated through
// `&mut` access (the grant that holds it) and is never shared across a thread
// boundary while the pointer moves, so the raw pointer adds no aliasing hazard
// beyond ordinary ownership. The provider stores its grants behind a `Mutex`,
// exactly like the oracle's per-provider maps.
unsafe impl<T> Send for LocalPtr<T> {}

impl<T> LocalPtr<T> {
    /// Take ownership of one allocator-owned pointer.
    pub(crate) fn new(pointer: *mut T) -> Self {
        Self(pointer)
    }

    /// The raw pointer.
    pub(crate) fn raw(&self) -> *mut T {
        self.0
    }

    /// Whether this guard holds nothing.
    pub(crate) fn is_null(&self) -> bool {
        self.0.is_null()
    }

    /// The pointer re-typed to the SID (`c_void`) form.
    pub(crate) fn as_sid(&self) -> PSID {
        self.0.cast()
    }
}

impl<T> Drop for LocalPtr<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0.cast());
            }
        }
    }
}

/// A NUL-terminated UTF-16 buffer for a `PCWSTR` argument.
pub(crate) fn wide(value: &OsStr) -> Vec<u16> {
    let mut units: Vec<u16> = value.encode_wide().collect();
    units.push(0);
    units
}
