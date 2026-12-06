//! Path classification and display forms for changed files.
//!
//! Ports `paths.ts` with a lexical, component-wise relative path so the crate
//! has no Node path built-ins.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Slash-separated form of a native relative path.
#[must_use]
pub fn to_posix(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// Whether `path` is `root` or lies under it.
#[must_use]
pub fn is_inside(root: &Path, path: &Path) -> bool {
    let root = normalize(root);
    let path = normalize(path);
    path == root || path.starts_with(&root)
}

/// Canonical spellings of the temporary directories a workspace-write sandbox
/// grants, each also in its symlink-resolved form.
#[must_use]
pub fn temporary_roots(candidates: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        for root in [candidate.clone(), canonical_path(candidate)] {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

/// The platform temporary roots: `/tmp` and the process temp directory.
#[must_use]
pub fn default_temporary_roots() -> Vec<PathBuf> {
    temporary_roots(&[PathBuf::from("/tmp"), std::env::temp_dir()])
}

/// Symlink-resolved path; a path that does not exist yet is resolved through its
/// nearest existing ancestor.
#[must_use]
pub fn canonical_path(path: &Path) -> PathBuf {
    let mut missing: Vec<OsString> = Vec::new();
    let mut head = path.to_path_buf();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(&head) {
            let mut output = simplify_windows(resolved);
            for name in missing.iter().rev() {
                output.push(name);
            }
            return output;
        }
        let Some(name) = head.file_name().map(|name| name.to_os_string()) else {
            return path.to_path_buf();
        };
        let Some(parent) = head.parent() else {
            return path.to_path_buf();
        };
        if parent == head || parent.parent() == Some(parent) {
            return path.to_path_buf();
        }
        missing.push(name);
        head = parent.to_path_buf();
    }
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

/// Whether a file lives under a temporary root.
#[must_use]
pub fn is_temporary_path(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| is_inside(root, path))
}

/// Sort key and label of a changed file: cwd-relative, repository-relative,
/// `~`-relative, or absolute.
#[must_use]
pub fn display_path_of(absolute: &Path, cwd: &Path, root: &Path, home: &Path) -> String {
    if is_inside(cwd, absolute) || is_inside(root, absolute) {
        return relative_posix(cwd, absolute);
    }
    if !home.as_os_str().is_empty() && is_inside(home, absolute) {
        return format!("~/{}", relative_posix(home, absolute));
    }
    to_posix(absolute)
}

/// The durable `path` field: relative inside the working directory, absolute
/// elsewhere.
#[must_use]
pub fn durable_path_of(absolute: &Path, cwd: &Path) -> String {
    if is_inside(cwd, absolute) {
        relative_posix(cwd, absolute)
    } else {
        absolute.to_string_lossy().into_owned()
    }
}

/// Code-unit order of display paths, placing `../` and absolute paths before
/// letters.
#[must_use]
pub fn compare_display(left: &str, right: &str) -> std::cmp::Ordering {
    left.cmp(right)
}

/// Slash-separated path of `to` relative to `from`, including `..` segments.
#[must_use]
pub fn relative_posix(from: &Path, to: &Path) -> String {
    let from = normalize(from);
    let to = normalize(to);
    let from_parts: Vec<Component<'_>> = from.components().collect();
    let to_parts: Vec<Component<'_>> = to.components().collect();
    let mut common = 0;
    while common < from_parts.len()
        && common < to_parts.len()
        && from_parts[common] == to_parts[common]
    {
        common += 1;
    }
    if common == 0 && (from_parts.first() != to_parts.first()) {
        return to_posix(&to);
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in &from_parts[common..] {
        parts.push("..".to_owned());
    }
    for component in &to_parts[common..] {
        parts.push(component.as_os_str().to_string_lossy().into_owned());
    }
    parts.join("/")
}

fn normalize(path: &Path) -> PathBuf {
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
