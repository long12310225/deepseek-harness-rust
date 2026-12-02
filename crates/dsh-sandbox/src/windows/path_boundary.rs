//! Canonical directory-boundary checks for the workspace and temp
//! capabilities.
//!
//! Ports `packages/sandbox/sandbox-windows-acl/src/path-boundary.ts`. A private
//! temp directory inside the workspace would inherit the standing workspace
//! grant, and either inheritance direction would merge the two capabilities, so
//! both checks compare canonical spellings.
//!
//! `std::fs::canonicalize` only succeeds for an existing path, so a candidate
//! that does not exist yet (the private temp child the runner is about to create)
//! is resolved through its nearest existing ancestor with the remainder
//! re-appended.

use std::path::{Path, PathBuf};

/// Resolve one path to a canonical spelling, following the nearest existing
/// ancestor for a path that does not exist yet.
fn canonical_spelling(path: &Path) -> Result<PathBuf, String> {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return Ok(resolved);
    }
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path;
    loop {
        let Some(parent) = current.parent() else {
            return Err(format!("cannot resolve {}", path.display()));
        };
        if parent.as_os_str().is_empty() {
            return Err(format!("cannot resolve {}", path.display()));
        }
        if let Some(name) = current.file_name() {
            remainder.push(name.to_os_string());
        }
        if let Ok(mut resolved) = std::fs::canonicalize(parent) {
            for name in remainder.iter().rev() {
                resolved.push(name);
            }
            return Ok(resolved);
        }
        current = parent;
    }
}

/// Whether `candidate` is `root` or lives underneath it.
///
/// # Errors
///
/// The filesystem diagnostic when neither path can be resolved.
pub(crate) fn is_inside(root: &Path, candidate: &Path) -> Result<bool, String> {
    Ok(canonical_spelling(candidate)?.starts_with(canonical_spelling(root)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_and_its_parent_are_inside_each_other_in_one_direction_only() {
        let root = std::env::temp_dir();
        assert!(is_inside(&root, &root.join("dsh-child")).expect("inside"));
        assert!(!is_inside(&root.join("dsh-child"), &root).expect("outside"));
        assert!(is_inside(&root, &root).expect("identity"));
    }
}
