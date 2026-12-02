//! Path-containment mechanics for the filesystem fence.
//!
//! Ports `packages/fs/fs-sandbox/src/containment.ts`. Canonical spellings take
//! the fast lexical path; filesystem identity supplies the conservative fallback
//! for alias-equivalent roots (a symlinked ancestor, Windows 8.3 names and
//! casing).

use std::path::{Path, PathBuf};

/// Determine whether a canonical target is a writable root or lies beneath it.
///
/// The lexical fast path handles normal canonical spellings. When spellings
/// differ, walk the target's existing ancestors and compare filesystem identity
/// with the root, which recognizes an alias without weakening containment to a
/// textual approximation.
///
/// A missing suffix (a file that does not exist yet) is skipped: the walk starts
/// at the target and moves up until an existing ancestor matches the root.
///
/// # Errors
///
/// A metadata read that fails for any reason other than "missing" (for example a
/// permission error on an ancestor) is returned as the underlying I/O error: the
/// fence cannot prove containment, and guessing either way would be wrong.
///
/// # Platform note
///
/// Identity is device-plus-inode on Unix. On Windows the fallback compares
/// canonical spellings, so 8.3/case aliases are covered while NTFS hard-link
/// aliasing is not; the Windows confinement rung is a later unit (W11.1).
pub fn is_path_under(path: &Path, root: &Path, case_sensitive: bool) -> std::io::Result<bool> {
    if is_lexically_under(path, root, case_sensitive) {
        return Ok(true);
    }
    let Some(root_info) = stat_if_present(root)? else {
        return Ok(false);
    };
    let mut ancestor = path.to_path_buf();
    loop {
        if let Some(ancestor_info) = stat_if_present(&ancestor)?
            && same_identity(&ancestor, &ancestor_info, root, &root_info)
        {
            return Ok(true);
        }
        match ancestor.parent() {
            Some(parent) if parent != ancestor => ancestor = parent.to_path_buf(),
            _ => return Ok(false),
        }
    }
}

/// Resolve a path the way the fence's containment check compares it: symlinks
/// resolved, with a missing suffix re-appended to the deepest existing ancestor.
///
/// The fence re-runs this immediately before delegating a mutation, so a symlink
/// ancestor swapped since the caller resolved its target is caught.
#[must_use]
pub fn resolve_now(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let Some(file_name) = path.file_name() else {
        return path.to_path_buf();
    };
    let mut missing = vec![file_name.to_os_string()];
    let Some(mut ancestor) = path.parent() else {
        return path.to_path_buf();
    };
    loop {
        if let Ok(canonical) = std::fs::canonicalize(ancestor) {
            let mut output = canonical;
            for name in missing.iter().rev() {
                output.push(name);
            }
            return output;
        }
        let Some(name) = ancestor.file_name() else {
            return path.to_path_buf();
        };
        missing.push(name.to_os_string());
        let Some(parent) = ancestor.parent() else {
            return path.to_path_buf();
        };
        ancestor = parent;
    }
}

fn comparable_components(path: &Path, case_sensitive: bool) -> Vec<String> {
    path.components()
        .map(|component| {
            let text = component.as_os_str().to_string_lossy();
            if case_sensitive {
                text.into_owned()
            } else {
                text.to_lowercase()
            }
        })
        .collect()
}

fn is_lexically_under(path: &Path, root: &Path, case_sensitive: bool) -> bool {
    if case_sensitive {
        return path.starts_with(root);
    }
    let target = comparable_components(path, case_sensitive);
    let prefix = comparable_components(root, case_sensitive);
    prefix.len() <= target.len() && target[..prefix.len()] == prefix[..]
}

fn stat_if_present(path: &Path) -> std::io::Result<Option<std::fs::Metadata>> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn same_identity(
    left_path: &Path,
    left: &std::fs::Metadata,
    right_path: &Path,
    right: &std::fs::Metadata,
) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = (left_path, right_path);
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (left, right);
        resolve_now(left_path) == resolve_now(right_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case_sensitive() -> bool {
        !cfg!(windows)
    }

    #[test]
    fn normal_spellings_take_the_lexical_path() {
        let root = Path::new("/ws");
        assert!(is_path_under(Path::new("/ws"), root, true).expect("contained"));
        assert!(is_path_under(Path::new("/ws/a/b.txt"), root, true).expect("contained"));
        assert!(!is_path_under(Path::new("/wsx/a"), root, true).expect("sibling prefix"));
        assert!(!is_path_under(Path::new("/other"), root, true).expect("outside"));
    }

    #[test]
    fn casing_follows_the_host_convention() {
        let root = Path::new("/WorkSpace");
        assert!(!is_path_under(Path::new("/workspace/a"), root, true).expect("case sensitive"));
        assert!(is_path_under(Path::new("/workspace/a"), root, false).expect("case insensitive"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_ancestor_is_recognized_by_identity() {
        let target = tempfile::tempdir().expect("target");
        let link_parent = tempfile::tempdir().expect("link parent");
        let link = link_parent.path().join("root-link");
        std::os::unix::fs::symlink(target.path(), &link).expect("symlink");
        let physical = std::fs::canonicalize(target.path()).expect("canonical");
        // The as-spelled link is not lexically under the physical root, but the
        // walk finds the root's identity through it.
        assert!(is_path_under(&link, &physical, true).expect("identity"));
        // A lexical miss whose ancestors never match stays outside.
        assert!(
            !is_path_under(&link_parent.path().join("elsewhere"), &physical, true)
                .expect("outside")
        );
    }

    #[test]
    fn a_missing_root_is_only_lexically_contained() {
        let directory = tempfile::tempdir().expect("dir");
        let missing = directory.path().join("gone");
        // The lexical fast path answers first, exactly like the oracle: a
        // missing root still "contains" its own spelled descendants.
        assert!(
            is_path_under(&missing.join("a.txt"), &missing, case_sensitive())
                .expect("lexical containment")
        );
        // An alias that is not lexically under a missing root can never be
        // proven contained, so it stays outside.
        assert!(
            !is_path_under(
                &directory.path().join("gone-elsewhere/a.txt"),
                &missing,
                case_sensitive()
            )
            .expect("missing root")
        );
    }

    #[test]
    fn resolve_now_appends_a_missing_suffix_to_the_deepest_existing_ancestor() {
        let directory = tempfile::tempdir().expect("dir");
        let physical = std::fs::canonicalize(directory.path()).expect("canonical");
        let missing = directory.path().join("a").join("b.txt");
        assert_eq!(resolve_now(&missing), physical.join("a").join("b.txt"));
        assert_eq!(
            resolve_now(directory.path()),
            std::fs::canonicalize(directory.path()).expect("canonical")
        );
    }
}
