//! The writable-root derivation shared by every enforcement dialect that
//! expresses a mode as a canonical allow-list.
//!
//! Ports `packages/sandbox/sandbox/src/roots.ts`. `workspace-write` means "the
//! workspace root, explicit extra directories, and platform temp areas", and
//! this module is that meaning's one home: the Seatbelt profile and the
//! in-process filesystem fence both derive their allow-list here, so "the write
//! tool cannot write /tmp but bash can" asymmetries cannot arise between them.
//! The bwrap and Landlock dialects keep their own grant spellings (an ephemeral
//! `/tmp` mount, launcher-owned flags), with parity pinned by test.

use std::path::{Path, PathBuf};

use crate::mode::{SandboxExecutionPolicy, SandboxMode};

/// Code for a root the enforcement layer cannot express.
pub const SANDBOX_INVALID_ROOT: &str = "SANDBOX_INVALID_ROOT";

/// A workspace root or explicit directory grant that cannot be enforced without
/// changing the caller's selected path.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct SandboxInvalidRootError {
    /// Stable machine code.
    pub code: &'static str,
    /// Model-facing explanation naming the rejected path.
    pub message: String,
}

impl SandboxInvalidRootError {
    /// Build a coded root refusal.
    ///
    /// The path is rendered as a JSON string literal, exactly like the oracle's
    /// `JSON.stringify(path)`.
    #[must_use]
    pub fn new(path: &Path, detail: impl Into<String>, subject: &str) -> Self {
        Self {
            code: SANDBOX_INVALID_ROOT,
            message: format!("Invalid {subject} {}: {}", path_json(path), detail.into()),
        }
    }
}

/// Render one string as a JSON string literal (the oracle's `JSON.stringify`).
#[must_use]
pub fn json_string(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            control if (control as u32) < 0x20 => {
                output.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => output.push(other),
        }
    }
    output.push('"');
    output
}

/// Render one path as a JSON string literal.
#[must_use]
pub fn path_json(path: &Path) -> String {
    json_string(&path.to_string_lossy())
}

/// Resolve a granted root to the path the enforcement layer actually compares.
///
/// Canonical (symlinks resolved) because Seatbelt filters and the fence's
/// containment check match resolved paths — `/tmp` IS `/private/tmp` on darwin,
/// and an as-spelled grant would match nothing. A missing or unreadable path is
/// returned as spelled: it matches nothing until it exists, and inventing a
/// fallback would grant a path the caller never named.
#[must_use]
pub fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Resolve an existing directory grant, rejecting aliases that differ under the
/// host's path comparison.
fn additional_root(path: &Path, subject: &str) -> Result<PathBuf, SandboxInvalidRootError> {
    let physical = match std::fs::canonicalize(path) {
        Ok(physical) => physical,
        Err(error) => {
            return Err(SandboxInvalidRootError::new(
                path,
                format!("cannot read the directory: {error}"),
                subject,
            ));
        }
    };
    if !physical.is_dir() {
        return Err(SandboxInvalidRootError::new(
            path,
            "expected an existing directory",
            subject,
        ));
    }
    if physical != path {
        return Err(SandboxInvalidRootError::new(
            path,
            format!(
                "use the physical directory path {}; symlinked grants are not supported",
                path_json(&physical)
            ),
            subject,
        ));
    }
    Ok(physical)
}

/// The workspace-owned writable roots: the policy's workspace root plus its
/// explicit extra directories, as a canonical, deduplicated allow-list.
///
/// Both the workspace and every extra root are included by the filesystem fence
/// and the POSIX process backends. This derivation is separate from each
/// backend's platform temp policy — Seatbelt and the fence use [`writable_roots`];
/// bwrap and Landlock add their own temp grants.
///
/// # Errors
///
/// [`SandboxInvalidRootError`] when an extra root cannot be inspected, is not a
/// directory, or is spelled through a symlink.
pub fn workspace_writable_roots(
    policy: &SandboxExecutionPolicy,
) -> Result<Vec<PathBuf>, SandboxInvalidRootError> {
    if policy.mode != SandboxMode::WorkspaceWrite {
        return Ok(Vec::new());
    }
    let mut roots = vec![canonical_path(&policy.workspace_root)];
    for root in &policy.additional_writable_roots {
        let physical = additional_root(root, "additional writable directory")?;
        if !roots.contains(&physical) {
            roots.push(physical);
        }
    }
    Ok(roots)
}

/// The roots one confined execution may WRITE under: the mode's meaning as a
/// canonical, deduplicated allow-list.
///
/// `read-only` allows nothing; `workspace-write` allows the policy's workspace
/// root, its explicit extra directories, the host `/tmp`, and the per-user
/// platform temp dir — the real temp area for `mkstemp`-family tools, whose
/// omission would deny what the mode promises.
///
/// # Errors
///
/// [`SandboxInvalidRootError`] for an extra root the policy cannot grant.
pub fn writable_roots(
    policy: &SandboxExecutionPolicy,
) -> Result<Vec<PathBuf>, SandboxInvalidRootError> {
    if policy.mode != SandboxMode::WorkspaceWrite {
        return Ok(Vec::new());
    }
    let mut roots = workspace_writable_roots(policy)?;
    for temp in [
        canonical_path(Path::new("/tmp")),
        canonical_path(&std::env::temp_dir()),
    ] {
        if !roots.contains(&temp) {
            roots.push(temp);
        }
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_only() -> SandboxExecutionPolicy {
        SandboxExecutionPolicy::new(SandboxMode::ReadOnly, "/ws")
    }

    fn workspace_write() -> SandboxExecutionPolicy {
        SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, "/ws")
    }

    #[test]
    fn canonical_path_resolves_existing_paths_and_keeps_missing_spellings() {
        let directory = tempfile::tempdir().expect("tempdir");
        let physical = std::fs::canonicalize(directory.path()).expect("canonical");
        assert_eq!(canonical_path(directory.path()), physical);
        // A missing path matches nothing until it exists; the spelling is kept.
        assert_eq!(
            canonical_path(Path::new("/dsh-missing-root/spelling")),
            PathBuf::from("/dsh-missing-root/spelling")
        );
    }

    #[test]
    fn read_only_grants_no_roots() {
        assert_eq!(workspace_writable_roots(&read_only()), Ok(Vec::new()));
        assert_eq!(writable_roots(&read_only()), Ok(Vec::new()));
        // danger-full-access is not a confined mode, but the derivation stays
        // total for callers that resolve the policy before choosing a path.
        let danger = SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, "/ws");
        assert_eq!(workspace_writable_roots(&danger), Ok(Vec::new()));
        assert_eq!(writable_roots(&danger), Ok(Vec::new()));
    }

    #[test]
    fn workspace_write_carries_the_workspace_and_platform_temp_areas() {
        let roots = workspace_writable_roots(&workspace_write()).expect("roots");
        assert_eq!(roots, vec![canonical_path(Path::new("/ws"))]);
        let all = writable_roots(&workspace_write()).expect("roots");
        assert!(all.contains(&canonical_path(Path::new("/ws"))));
        assert!(all.contains(&canonical_path(Path::new("/tmp"))));
        assert!(all.contains(&canonical_path(&std::env::temp_dir())));
        // Deduplicated: no root appears twice even where /tmp IS the temp dir.
        let mut deduped = all.clone();
        deduped.dedup();
        assert_eq!(all, deduped);
    }

    #[test]
    fn explicit_extra_roots_are_granted_once() {
        let extra = tempfile::tempdir().expect("extra");
        let physical = std::fs::canonicalize(extra.path()).expect("canonical");
        let mut policy = workspace_write();
        policy.additional_writable_roots.push(physical.clone());
        policy.additional_writable_roots.push(physical.clone());
        let roots = workspace_writable_roots(&policy).expect("roots");
        assert_eq!(
            roots,
            vec![canonical_path(Path::new("/ws")), physical.clone()]
        );
        assert!(writable_roots(&policy).expect("roots").contains(&physical));
    }

    #[test]
    fn a_missing_extra_root_is_refused_before_the_command_starts() {
        let mut policy = workspace_write();
        policy
            .additional_writable_roots
            .push(PathBuf::from("/dsh-missing-grant"));
        let error = workspace_writable_roots(&policy).expect_err("missing root");
        assert_eq!(error.code, SANDBOX_INVALID_ROOT);
        assert!(
            error
                .message
                .starts_with("Invalid additional writable directory \"/dsh-missing-grant\": cannot read the directory: "),
            "{}",
            error.message
        );
        assert!(writable_roots(&policy).is_err());
    }

    #[test]
    fn a_file_grant_is_not_a_directory() {
        let file = tempfile::NamedTempFile::new().expect("file");
        let path = std::fs::canonicalize(file.path()).expect("canonical");
        let mut policy = workspace_write();
        policy.additional_writable_roots.push(path.clone());
        let error = workspace_writable_roots(&policy).expect_err("file root");
        assert_eq!(
            error.message,
            format!(
                "Invalid additional writable directory {}: expected an existing directory",
                path_json(&path)
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_grant_must_be_respelled_physically() {
        let target = tempfile::tempdir().expect("target");
        let link_dir = tempfile::tempdir().expect("link dir");
        let link = link_dir.path().join("grant");
        std::os::unix::fs::symlink(target.path(), &link).expect("symlink");
        let mut policy = workspace_write();
        policy.additional_writable_roots.push(link.clone());
        let error = workspace_writable_roots(&policy).expect_err("symlinked root");
        let physical = std::fs::canonicalize(target.path()).expect("canonical");
        assert_eq!(
            error.message,
            format!(
                "Invalid additional writable directory {}: use the physical directory path {}; symlinked grants are not supported",
                path_json(&link),
                path_json(&physical)
            )
        );
    }

    #[test]
    fn read_only_ignores_extra_roots_even_when_they_are_invalid() {
        let mut policy = read_only();
        policy
            .additional_writable_roots
            .push(PathBuf::from("/dsh-missing-grant"));
        assert_eq!(workspace_writable_roots(&policy), Ok(Vec::new()));
        assert_eq!(writable_roots(&policy), Ok(Vec::new()));
    }

    #[test]
    fn json_strings_escape_the_way_json_does() {
        assert_eq!(json_string("/ws"), "\"/ws\"");
        assert_eq!(json_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(json_string("a\\b"), "\"a\\\\b\"");
        assert_eq!(json_string("a\nb"), "\"a\\nb\"");
        assert_eq!(json_string("\u{1}"), "\"\\u0001\"");
    }
}
