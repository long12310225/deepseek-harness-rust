//! `$DSH_HOME` resolution and the files the local store names inside it.
//!
//! Duplicated from `dsh-shell::env::resolve_dsh_home` because no shared utility
//! crate exists yet; both ports follow the oracle's `dsh-home-paths` precedence:
//! the configured path, then a non-blank `$DSH_HOME`, then `~/.dsh`, then the
//! current directory when no home is known.

use std::path::{Path, PathBuf};

/// The environment name that relocates the harness home.
pub const DSH_HOME_KEY: &str = "DSH_HOME";

/// Resolve the harness home directory.
#[must_use]
pub fn resolve_dsh_home(configured: Option<&Path>) -> PathBuf {
    if let Some(configured) = configured {
        return absolute(expand_home(configured)).unwrap_or_else(|| configured.to_path_buf());
    }
    if let Some(from_env) = std::env::var_os(DSH_HOME_KEY) {
        let value = PathBuf::from(from_env);
        if !value.to_string_lossy().trim().is_empty() {
            return absolute(expand_home(&value)).unwrap_or(value);
        }
    }
    match home_dir() {
        Some(home) => home.join(".dsh"),
        None => PathBuf::from("."),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn expand_home(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if text == "~" {
        return home_dir().unwrap_or_else(|| path.to_path_buf());
    }
    for prefix in ["~/", "~\\"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return home_dir().map_or_else(|| path.to_path_buf(), |home| home.join(rest));
        }
    }
    path.to_path_buf()
}

fn absolute(path: PathBuf) -> Option<PathBuf> {
    if path.is_absolute() {
        return Some(path);
    }
    std::env::current_dir().ok().map(|cwd| cwd.join(path))
}
