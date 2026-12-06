//! Client-safe directory-picking seam types.
//!
//! Ports `packages/host/directory-picker/src/types.ts`: one directory row and
//! one browse level with its ancestry.

use serde::{Deserialize, Serialize};

/// One directory row: a listing child or a breadcrumb ancestor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    /// Base name shown in a browser row (a root crumb carries its full path).
    pub name: String,
    /// Absolute host path; clients never join path segments themselves.
    pub path: String,
    /// Hidden by the host platform's convention.
    pub hidden: bool,
}

/// One directory level plus its ancestry, as a browse backend reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryListing {
    /// Absolute path of the listed directory.
    pub path: String,
    /// The host account's home directory.
    pub home: String,
    /// Ancestor chain from the filesystem root to the listed directory,
    /// inclusive.
    pub crumbs: Vec<DirectoryEntry>,
    /// Direct child directories, name-sorted; symlinks to directories included.
    pub entries: Vec<DirectoryEntry>,
    /// True when the backend cut `entries` at its complete-result bound.
    pub truncated: bool,
}

/// The closed failure vocabulary of the browse primitives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DirectoryPickerErrorCode {
    /// The level could not be read.
    Unreadable,
    /// The child already exists.
    Exists,
    /// The child could not be created.
    CreateFailed,
}

/// A browse-primitive rejection: the seam's closed code, the path it is about,
/// and the operator-facing message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryPickerError {
    /// Closed failure code.
    pub code: DirectoryPickerErrorCode,
    /// Path the failure is about.
    pub path: String,
    /// Operator-facing diagnostic.
    pub message: String,
}

impl DirectoryPickerError {
    /// Build one typed failure.
    #[must_use]
    pub fn new(
        code: DirectoryPickerErrorCode,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            path: path.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for DirectoryPickerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for DirectoryPickerError {}
