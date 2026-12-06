//! The in-app browse backend: one-level directory listing and child creation.
//!
//! Ports `packages/host/directory-picker-browse/src/index.ts`. Policy decisions
//! from the oracle are kept: hidden rows are flagged but returned, symlinks to
//! directories are followed, and the whole filesystem is in scope. The listing
//! window is bounded by `maxEntries + 1` candidates so an arbitrarily large
//! level cannot exhaust memory.
//!
//! Deviation: names are ordered by Rust string comparison rather than
//! JavaScript's locale-aware `localeCompare`; ASCII levels order identically.
//! Operating-system error text is Rust's rather than Node's.

use std::fs;
use std::path::{Path, PathBuf};

use crate::DirectoryBrowser;
use crate::types::{
    DirectoryEntry, DirectoryListing, DirectoryPickerError, DirectoryPickerErrorCode,
};

/// The default complete-result bound of one listing level (`maxEntries`).
pub const DEFAULT_MAX_ENTRIES: usize = 1000;

/// The host account's home directory.
#[must_use]
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|home| !home.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// True when `path` names one fixed filesystem location regardless of process
/// state: POSIX-absolute on POSIX; drive-qualified or complete UNC on Windows.
#[must_use]
pub fn fully_qualified(path: &str, platform: &str) -> bool {
    if platform == "win32" {
        win32_fully_qualified(path)
    } else {
        path.starts_with('/')
    }
}

fn win32_fully_qualified(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    let is_separator = |byte: u8| byte == b'\\' || byte == b'/';
    if bytes.len() >= 2 && is_separator(bytes[0]) && is_separator(bytes[1]) {
        let mut parts = path[2..].split(['\\', '/']);
        let server = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        return !server.is_empty() && !share.is_empty();
    }
    false
}

/// Ancestor chain from the filesystem root to `target`, inclusive.
#[must_use]
pub fn ancestry_crumbs(target: &Path) -> Vec<DirectoryEntry> {
    let mut crumbs = Vec::new();
    let mut current = target.to_path_buf();
    loop {
        let parent = current.parent();
        let name = match parent {
            Some(parent) if parent != current => current.file_name().map_or_else(
                || current.to_string_lossy().into_owned(),
                |name| name.to_string_lossy().into_owned(),
            ),
            _ => current.to_string_lossy().into_owned(),
        };
        crumbs.insert(
            0,
            DirectoryEntry {
                name,
                path: current.to_string_lossy().into_owned(),
                hidden: false,
            },
        );
        match parent {
            Some(parent) if parent != current => current = parent.to_path_buf(),
            _ => return crumbs,
        }
    }
}

/// One streamed listing candidate: the dirent facts a row needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListingCandidate {
    /// Base name within the streamed level.
    pub name: String,
    /// Dirent says directory (no probe needed).
    pub is_directory: bool,
    /// Dirent says symlink (enterability needs a stat probe).
    pub is_symbolic_link: bool,
}

/// Insert a candidate into the name-sorted bounded window.
///
/// Returns true when an eviction happened, which means the level has candidates
/// beyond the window.
pub fn bounded_insert(
    window: &mut Vec<ListingCandidate>,
    candidate: ListingCandidate,
    keep: usize,
) -> bool {
    if keep == 0 {
        return true;
    }
    if window.len() == keep && candidate.name.as_str() >= window[window.len() - 1].name.as_str() {
        return true;
    }
    let mut low = 0;
    let mut high = window.len();
    while low < high {
        let middle = (low + high) / 2;
        if candidate.name.as_str() < window[middle].name.as_str() {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    window.insert(low, candidate);
    if window.len() <= keep {
        return false;
    }
    window.pop();
    true
}

fn unreadable(path: &Path, error: &std::io::Error) -> DirectoryPickerError {
    DirectoryPickerError::new(
        DirectoryPickerErrorCode::Unreadable,
        path.to_string_lossy().into_owned(),
        format!("cannot list {}: {error}", path.display()),
    )
}

/// List one directory level.
///
/// # Errors
///
/// `directory-unreadable` for a non-fully-qualified or unreadable target.
pub fn list(
    path: Option<&str>,
    home: &Path,
    platform: &str,
    max_entries: usize,
) -> Result<DirectoryListing, DirectoryPickerError> {
    if let Some(path) = path
        && !fully_qualified(path, platform)
    {
        return Err(DirectoryPickerError::new(
            DirectoryPickerErrorCode::Unreadable,
            path,
            format!("cannot list \"{path}\": not a fully qualified path"),
        ));
    }
    let target = path.map_or_else(|| home.to_path_buf(), PathBuf::from);
    let keep = max_entries.max(1) + 1;
    let level = fs::read_dir(&target).map_err(|error| unreadable(&target, &error))?;
    let mut window: Vec<ListingCandidate> = Vec::new();
    let mut evicted = false;
    for entry in level {
        let entry = entry.map_err(|error| unreadable(&target, &error))?;
        let file_type = entry
            .file_type()
            .map_err(|error| unreadable(&target, &error))?;
        let is_directory = file_type.is_dir();
        let is_symbolic_link = file_type.is_symlink();
        if !is_directory && !is_symbolic_link {
            continue;
        }
        if is_symbolic_link {
            match fs::metadata(entry.path()) {
                Ok(metadata) if metadata.is_dir() => {}
                _ => continue,
            }
        }
        let candidate = ListingCandidate {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_directory,
            is_symbolic_link,
        };
        if bounded_insert(&mut window, candidate, keep) {
            evicted = true;
        }
    }
    let mut entries = Vec::new();
    let mut truncated = evicted;
    for candidate in window {
        if entries.len() == max_entries.max(1) {
            truncated = true;
            break;
        }
        entries.push(DirectoryEntry {
            name: candidate.name.clone(),
            path: target.join(&candidate.name).to_string_lossy().into_owned(),
            hidden: candidate.name.starts_with('.'),
        });
    }
    Ok(DirectoryListing {
        path: target.to_string_lossy().into_owned(),
        home: home.to_string_lossy().into_owned(),
        crumbs: ancestry_crumbs(&target),
        entries,
        truncated,
    })
}

/// Create one child directory.
///
/// # Errors
///
/// `directory-create-failed` for a non-fully-qualified parent or a failed
/// creation, and `directory-exists` when the child already exists.
pub fn create_directory(
    path: &str,
    name: &str,
    platform: &str,
) -> Result<String, DirectoryPickerError> {
    if !fully_qualified(path, platform) {
        return Err(DirectoryPickerError::new(
            DirectoryPickerErrorCode::CreateFailed,
            path,
            format!("cannot create under \"{path}\": not a fully qualified parent path"),
        ));
    }
    let parent = Path::new(path);
    let target = parent.join(name);
    if name.trim().is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err(DirectoryPickerError::new(
            DirectoryPickerErrorCode::CreateFailed,
            target.to_string_lossy().into_owned(),
            format!("\"{name}\" is not a single path segment"),
        ));
    }
    match fs::create_dir(&target) {
        Ok(()) => Ok(target.to_string_lossy().into_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(DirectoryPickerError::new(
                DirectoryPickerErrorCode::Exists,
                target.to_string_lossy().into_owned(),
                format!("{} already exists", target.display()),
            ))
        }
        Err(error) => Err(DirectoryPickerError::new(
            DirectoryPickerErrorCode::CreateFailed,
            target.to_string_lossy().into_owned(),
            format!("cannot create {}: {error}", target.display()),
        )),
    }
}

/// The production browse backend over one fixed home, platform, and bound.
#[derive(Clone, Debug)]
pub struct Browser {
    home: PathBuf,
    platform: String,
    max_entries: usize,
}

impl Browser {
    /// Build the browse backend, sampling the host home directory.
    #[must_use]
    pub fn new(platform: impl Into<String>) -> Self {
        Self {
            home: home_dir(),
            platform: platform.into(),
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }

    /// Override the home directory and complete-result bound.
    #[must_use]
    pub fn with_home(mut self, home: impl Into<PathBuf>, max_entries: usize) -> Self {
        self.home = home.into();
        self.max_entries = max_entries.max(1);
        self
    }
}

impl DirectoryBrowser for Browser {
    fn list(&self, path: Option<&str>) -> Result<DirectoryListing, DirectoryPickerError> {
        list(path, &self.home, &self.platform, self.max_entries)
    }

    fn create_directory(&self, path: &str, name: &str) -> Result<String, DirectoryPickerError> {
        create_directory(path, name, &self.platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    fn host_platform() -> &'static str {
        if cfg!(windows) {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        }
    }

    fn candidate(name: &str) -> ListingCandidate {
        ListingCandidate {
            name: name.to_owned(),
            is_directory: true,
            is_symbolic_link: false,
        }
    }

    #[test]
    fn classifies_fully_qualified_paths_per_platform() {
        assert!(fully_qualified("/home/x", "linux"));
        assert!(fully_qualified("/home/x", "darwin"));
        assert!(!fully_qualified("x/y", "darwin"));
        assert!(!fully_qualified("", "linux"));

        assert!(fully_qualified("C:\\projects", "win32"));
        assert!(fully_qualified("C:/projects", "win32"));
        assert!(fully_qualified("\\\\server\\share", "win32"));
        assert!(fully_qualified("//server/share/deep", "win32"));
        assert!(!fully_qualified("\\foo", "win32"));
        assert!(!fully_qualified("/foo", "win32"));
        assert!(!fully_qualified("C:relative", "win32"));
        assert!(!fully_qualified("\\\\", "win32"));
        assert!(!fully_qualified("\\\\server", "win32"));
        assert!(!fully_qualified("\\\\server\\", "win32"));
    }

    #[test]
    fn keeps_the_window_sorted_and_bounded() {
        let mut window = Vec::new();
        assert!(!bounded_insert(&mut window, candidate("m"), 2));
        assert!(!bounded_insert(&mut window, candidate("z"), 2));
        assert!(bounded_insert(&mut window, candidate("a"), 2));
        assert_eq!(
            window
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "m"]
        );
        assert!(bounded_insert(&mut window, candidate("t"), 2));
        assert_eq!(
            window
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "m"]
        );
        assert!(bounded_insert(&mut window, candidate("m"), 2));
        assert_eq!(
            window
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "m"]
        );
    }

    #[test]
    fn reports_the_ancestry_as_jump_target_crumbs() {
        let root = Path::new("/tmp/example");
        let crumbs = ancestry_crumbs(root);
        let first = crumbs.first().expect("root");
        assert_eq!(first.name, first.path);
        let last = crumbs.last().expect("target");
        assert_eq!(last.path, "/tmp/example");
        assert_eq!(last.name, "example");
        assert_eq!(crumbs[crumbs.len() - 2].path, "/tmp");
    }

    #[cfg(unix)]
    #[test]
    fn lists_directories_only_flags_hidden_and_follows_symlinks() {
        let directory = tempfile::tempdir().expect("temp");
        let root = directory.path();
        fs::create_dir_all(root.join("projects/harness")).expect("nested");
        fs::create_dir(root.join(".hidden-dir")).expect("hidden");
        fs::write(root.join("notes.txt"), "not a directory").expect("file");
        symlink(root.join("projects"), root.join("linked")).expect("link");
        symlink(root.join("gone"), root.join("broken")).expect("broken");
        let listing = list(
            Some(&root.to_string_lossy()),
            root,
            host_platform(),
            DEFAULT_MAX_ENTRIES,
        )
        .expect("listing");
        assert_eq!(listing.path, root.to_string_lossy());
        let names: Vec<&str> = listing
            .entries
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(names, vec![".hidden-dir", "linked", "projects"]);
        assert_eq!(
            listing
                .entries
                .iter()
                .map(|row| row.hidden)
                .collect::<Vec<_>>(),
            vec![true, false, false]
        );
        assert!(
            listing
                .entries
                .iter()
                .all(|row| { row.path == root.join(&row.name).to_string_lossy() })
        );
        assert!(!listing.truncated);
    }

    #[test]
    fn cuts_a_level_at_the_bound_and_flags_it() {
        let directory = tempfile::tempdir().expect("temp");
        let root = directory.path();
        fs::create_dir(root.join("a")).expect("a");
        fs::create_dir(root.join("b")).expect("b");
        let text = root.to_string_lossy();
        let cut = list(Some(&text), root, host_platform(), 1).expect("cut");
        assert_eq!(cut.entries.len(), 1);
        assert_eq!(cut.entries[0].name, "a");
        assert!(cut.truncated);

        let exact = tempfile::tempdir().expect("temp");
        fs::create_dir(exact.path().join("only")).expect("only");
        let exact_text = exact.path().to_string_lossy();
        let listing = list(Some(&exact_text), exact.path(), host_platform(), 1).expect("exact");
        assert_eq!(listing.entries.len(), 1);
        assert!(!listing.truncated);
    }

    #[test]
    fn rejects_relative_paths_instead_of_rebasing_them() {
        for relative in ["", "projects", "./projects", ".."] {
            let error = list(Some(relative), Path::new("/tmp"), host_platform(), 10).unwrap_err();
            assert_eq!(error.code, DirectoryPickerErrorCode::Unreadable);
            assert_eq!(error.path, relative);
        }
    }

    #[test]
    fn missing_target_is_unreadable() {
        let directory = tempfile::tempdir().expect("temp");
        let missing = directory.path().join("no-such-dir");
        let error = list(
            Some(&missing.to_string_lossy()),
            directory.path(),
            host_platform(),
            10,
        )
        .unwrap_err();
        assert_eq!(error.code, DirectoryPickerErrorCode::Unreadable);
        assert_eq!(error.path, missing.to_string_lossy());
    }

    #[test]
    fn lists_home_when_no_path_is_given() {
        let directory = tempfile::tempdir().expect("temp");
        let listing = list(None, directory.path(), host_platform(), 10).expect("home");
        assert_eq!(listing.path, directory.path().to_string_lossy());
        assert_eq!(listing.home, directory.path().to_string_lossy());
    }

    #[test]
    fn creates_one_child_and_classifies_failures() {
        let directory = tempfile::tempdir().expect("temp");
        let root = directory.path().to_string_lossy().into_owned();
        let created = create_directory(&root, "fresh", host_platform()).expect("create");
        assert_eq!(created, directory.path().join("fresh").to_string_lossy());
        assert!(directory.path().join("fresh").is_dir());

        let exists = create_directory(&root, "fresh", host_platform()).unwrap_err();
        assert_eq!(exists.code, DirectoryPickerErrorCode::Exists);

        for name in ["", " ", ".", "..", "a/b", "a\\b"] {
            let error = create_directory(&root, name, host_platform()).unwrap_err();
            assert_eq!(error.code, DirectoryPickerErrorCode::CreateFailed);
            assert!(error.message.contains("not a single path segment"));
        }

        let error = create_directory("relative", "x", host_platform()).unwrap_err();
        assert_eq!(error.code, DirectoryPickerErrorCode::CreateFailed);
        assert!(error.message.contains("not a fully qualified parent path"));
    }
}
