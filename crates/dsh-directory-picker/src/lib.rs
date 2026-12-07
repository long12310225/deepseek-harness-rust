//! Directory-picking seam: the native OS chooser, the in-app browse
//! primitives, and the boot-time backend resolution.
//!
//! Ports `packages/host/directory-picker*` and
//! `packages/api/workspace-controller/src/directory-picker.ts` at the pinned
//! oracle. The gateway namespace itself lives in `dsh-web`; this crate is the
//! platform layer both the desktop shell and the web host share, so neither
//! depends on the other.

#![forbid(unsafe_code)]

pub mod browse;
pub mod native;
pub mod resolve;
pub mod types;

pub use browse::{
    Browser, DEFAULT_MAX_ENTRIES, ListingCandidate, ancestry_crumbs, bounded_insert,
    fully_qualified, home_dir, list,
};
pub use native::{
    DIALOG_TITLE, MISSING_CHOOSER, MISSING_WINDOWS_CHOOSER, NativePicker, Picked, WINDOWS_PANEL,
    pick, plan,
};
pub use resolve::{
    DirectoryPickerBackendKind, DirectoryPickerHostFacts, has_linux_chooser_binary,
    is_loopback_host, resolve_directory_picker_backend,
};
pub use types::{DirectoryEntry, DirectoryListing, DirectoryPickerError, DirectoryPickerErrorCode};

/// The host platform in the oracle's `process.platform` spelling.
#[must_use]
pub fn process_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// The native chooser capability one composed picker serves.
pub trait NativeChooser: Send + Sync {
    /// Open the host's OS chooser.
    ///
    /// # Errors
    ///
    /// The platform refusal or the chooser failure.
    fn pick(&self) -> Result<Picked, String>;
}

/// The browse capability one composed picker serves.
pub trait DirectoryBrowser: Send + Sync {
    /// List one directory level.
    ///
    /// # Errors
    ///
    /// The closed browse failures.
    fn list(&self, path: Option<&str>) -> Result<DirectoryListing, DirectoryPickerError>;

    /// Create one child directory.
    ///
    /// # Errors
    ///
    /// The closed browse failures.
    fn create_directory(&self, path: &str, name: &str) -> Result<String, DirectoryPickerError>;
}
