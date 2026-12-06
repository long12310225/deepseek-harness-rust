//! Identity validation shared by restoration and removal, and the
//! conservative inspection before a checkout is removed.
//!
//! Ports `packages/experimental/worktree/src/removal.ts`.

use crate::error::WorktreeError;
use crate::process::CommandRunner;
use crate::types::RestoreWorktreeRequest;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

fn canonical_existing(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok().map(simplify_windows)
}

pub(crate) fn simplify_path(path: PathBuf) -> PathBuf {
    simplify_windows(path)
}

#[cfg(windows)]
fn simplify_windows(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

#[cfg(not(windows))]
fn simplify_windows(path: PathBuf) -> PathBuf {
    path
}

/// Resolved canonical locations of a recorded checkout that validation
/// confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckoutIdentity {
    /// Canonical source checkout root.
    pub root: PathBuf,
    /// Canonical worktree pool.
    pub pool: PathBuf,
    /// Canonical checkout directory.
    pub target: PathBuf,
}

/// Confirm that a recorded checkout names a canonical directory inside the
/// configured pool of the source checkout it claims, and that the source is
/// still that repository's top level.
pub(crate) async fn checkout_identity(
    runner: &CommandRunner<'_>,
    directory: &str,
    request: &RestoreWorktreeRequest,
) -> Result<Option<CheckoutIdentity>, WorktreeError> {
    let Some(root) = canonical_existing(&request.repository_root) else {
        return Ok(None);
    };
    if path_text(&root) != path_text(&request.repository_root) {
        return Ok(None);
    }
    let pool = resolve_target(&root.join(directory));
    if !contains(&root, &pool) {
        return Ok(None);
    }
    let target = resolve_target(&request.path);
    if path_text(&target) != path_text(&request.path)
        || !contains(&pool, &target)
        || same_path(&pool, &target)
    {
        return Ok(None);
    }
    let top = runner
        .run(
            &request.repository_root,
            &["rev-parse".to_owned(), "--show-toplevel".to_owned()],
            &[0],
            &std::collections::BTreeMap::new(),
        )
        .await?;
    let actual = resolve_target(Path::new(top.stdout.trim_end_matches(['\r', '\n'])));
    if !same_path(&actual, &root) {
        return Ok(None);
    }
    Ok(Some(CheckoutIdentity { root, pool, target }))
}

/// Find the registration of `target` among the source repository's worktrees.
pub(crate) async fn registration(
    runner: &CommandRunner<'_>,
    repository_root: &Path,
    target: &Path,
) -> Result<Option<Vec<String>>, WorktreeError> {
    let mut entries: Vec<(PathBuf, Vec<String>)> = Vec::new();
    runner
        .scan(
            repository_root,
            &[
                "worktree".to_owned(),
                "list".to_owned(),
                "--porcelain".to_owned(),
                "-z".to_owned(),
            ],
            |field| {
                if let Some(path) = field.strip_prefix("worktree ") {
                    entries.push((PathBuf::from(path), vec![field.to_owned()]));
                } else if !field.is_empty()
                    && let Some((_, fields)) = entries.last_mut()
                {
                    fields.push(field.to_owned());
                }
                true
            },
        )
        .await?;
    for (recorded, fields) in entries {
        let resolved = resolve_target(&recorded);
        if same_path(&resolved, target) {
            return Ok(Some(fields));
        }
    }
    Ok(None)
}

/// Inspect the checkout and report whether it is eligible for a non-force
/// removal: a clean checkout of the configured pool registered on the recorded
/// branch, with no locked or prunable registration and no submodule modules.
pub(crate) async fn inspect_removal(
    runner: &CommandRunner<'_>,
    directory: &str,
    request: &RestoreWorktreeRequest,
) -> Result<bool, WorktreeError> {
    let Some(identity) = checkout_identity(runner, directory, request).await? else {
        return Ok(false);
    };
    if !std::fs::symlink_metadata(&request.path)
        .map(|metadata| metadata.file_type().is_dir())
        .unwrap_or(false)
    {
        return Ok(false);
    }
    let Some(fields) = registration(runner, &request.repository_root, &identity.target).await?
    else {
        return Ok(false);
    };
    let wanted = format!("branch refs/heads/{}", request.branch);
    if !fields.iter().any(|field| field == &wanted)
        || fields.iter().any(|field| {
            field == "detached" || field.starts_with("locked") || field.starts_with("prunable")
        })
    {
        return Ok(false);
    }
    let head = runner
        .run(
            &request.path,
            &["symbolic-ref".to_owned(), "HEAD".to_owned()],
            &[0],
            &std::collections::BTreeMap::new(),
        )
        .await?;
    if head.stdout.trim() != format!("refs/heads/{}", request.branch) {
        return Ok(false);
    }
    let changed = runner
        .scan(
            &request.path,
            &[
                "status".to_owned(),
                "--porcelain=v1".to_owned(),
                "-z".to_owned(),
                "--untracked-files=all".to_owned(),
                "--ignore-submodules=none".to_owned(),
            ],
            |_| false,
        )
        .await?;
    if changed {
        return Ok(false);
    }
    let modules = runner
        .run(
            &request.path,
            &[
                "rev-parse".to_owned(),
                "--git-path".to_owned(),
                "modules".to_owned(),
            ],
            &[0],
            &std::collections::BTreeMap::new(),
        )
        .await?;
    let modules = resolve_against(&request.path, modules.stdout.trim_end_matches(['\r', '\n']));
    Ok(std::fs::symlink_metadata(modules).is_err())
}

/// Remove an inspected and admitted checkout without force; the branch is
/// never deleted.
pub(crate) async fn remove_checkout(
    runner: &CommandRunner<'_>,
    directory: &str,
    request: &RestoreWorktreeRequest,
    admit: impl FnOnce() -> bool,
) -> Result<bool, WorktreeError> {
    if !inspect_removal(runner, directory, request).await? {
        return Ok(false);
    }
    if !admit() {
        return Ok(false);
    }
    runner
        .run(
            &request.repository_root,
            &[
                "worktree".to_owned(),
                "remove".to_owned(),
                "--".to_owned(),
                path_text(&request.path),
            ],
            &[0],
            &std::collections::BTreeMap::new(),
        )
        .await?;
    Ok(true)
}

/// Whether `path` is `root` or lies below it, comparing lexical components so
/// a sibling with the root as a string prefix is not contained.
#[must_use]
pub fn contains(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
}

/// Whether both paths name the same location after lexical normalization.
#[must_use]
pub(crate) fn same_path(left: &Path, right: &Path) -> bool {
    normalize(left) == normalize(right)
}

/// Resolve a path for a target that may not exist, canonicalizing the nearest
/// existing ancestor and re-appending the missing suffix.
pub(crate) fn resolve_target(path: &Path) -> PathBuf {
    if let Some(canonical) = canonical_existing(path) {
        return canonical;
    }
    let mut missing: Vec<OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Some(mut canonical) = canonical_existing(&current) {
            for name in missing.iter().rev() {
                canonical.push(name);
            }
            return canonical;
        }
        let Some(name) = current.file_name() else {
            return normalize(path);
        };
        let Some(parent) = current.parent() else {
            return normalize(path);
        };
        missing.push(name.to_os_string());
        current = parent.to_path_buf();
    }
}

/// Resolve `path` against `cwd`; absolute paths stay as given.
pub(crate) fn resolve_against(cwd: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        normalize(path)
    } else {
        normalize(&cwd.join(path))
    }
}

/// Lexically normalize a path: drop `.` and resolve `..` by parent.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                output.pop();
            }
            other => output.push(other.as_os_str()),
        }
    }
    output
}

/// A path as the oracle's `processPath` spells it.
pub(crate) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
