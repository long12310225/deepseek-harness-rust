//! Path spellings the Host API returns.
//!
//! Windows `canonicalize` returns a `\\?\` verbatim path. The client compares
//! these strings with ordinary absolute paths and renders them in slash-joined
//! browser contexts, so the Host strips the verbatim prefix and, where the wire
//! format is slash-joined, uses `/` separators.

use std::path::{Path, PathBuf};

/// Strip the Windows verbatim prefix from one path, returning a normal path.
#[must_use]
pub(crate) fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

/// Canonicalize one existing path without the Windows verbatim prefix.
#[must_use]
pub(crate) fn canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok().map(strip_windows_verbatim)
}

/// Normalize a path string to `/` separators for browser-facing wire values.
#[must_use]
pub(crate) fn slash(text: &str) -> String {
    text.replace('\\', "/")
}

/// A directory listing's workspace-relative path, always `/`-joined (empty for
/// the root).
#[must_use]
pub(crate) fn relative_slash(root: &Path, target: &Path) -> String {
    let root = canonical(root).unwrap_or_else(|| strip_windows_verbatim(root.to_path_buf()));
    let target = canonical(target).unwrap_or_else(|| strip_windows_verbatim(target.to_path_buf()));
    match target.strip_prefix(&root) {
        Ok(relative) if relative.as_os_str().is_empty() => String::new(),
        Ok(relative) => relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => slash(&target.to_string_lossy()),
    }
}
