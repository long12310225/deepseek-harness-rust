//! Filesystem-backed `workspaceFiles` text/list/stat source.
//!
//! A `workspaceFileScopeId` names a Session; its stored header `cwd` is the
//! workspace root (the oracle's `workspaceFileScopeOf`). Paths are absolute or
//! workspace-relative. The oracle additionally enforces its sandbox policy and
//! workspace confinement; this port serves the same wire values without that
//! policy yet (D-110).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use dsh_web::{
    SessionSource, WorkspaceDirectoryEntry, WorkspaceDirectoryListing, WorkspaceEntryType,
    WorkspaceFileChange, WorkspaceFileFailure, WorkspaceFileRange, WorkspaceFileSearchMatch,
    WorkspaceFileSearchRequest, WorkspaceFileSearchResult, WorkspaceFileStat, WorkspaceFileText,
    WorkspaceFileWatch, WorkspaceFileWatchFrame, WorkspaceFilesSource,
};

/// Default cap on one directory listing.
pub const DEFAULT_MAX_ENTRIES: usize = 2000;
/// Default and maximum page size for one text read.
pub const DEFAULT_MAX_LINES: u64 = 5000;
/// Full-file cap for a text read.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Default cap on search matches.
pub const DEFAULT_SEARCH_MAX_RESULTS: usize = 512;
/// Default cap on files one search discovers.
pub const DEFAULT_SEARCH_MAX_ENTRIES: usize = 100_000;

/// One workspace-files source over the host session store.
pub struct LiveWorkspaceFiles {
    sessions: Arc<dyn SessionSource>,
    max_entries: usize,
    max_lines: u64,
    max_file_bytes: u64,
    search_max_results: usize,
    search_max_entries: usize,
}

impl std::fmt::Debug for LiveWorkspaceFiles {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveWorkspaceFiles")
            .field("max_entries", &self.max_entries)
            .field("max_lines", &self.max_lines)
            .field("max_file_bytes", &self.max_file_bytes)
            .finish_non_exhaustive()
    }
}

impl LiveWorkspaceFiles {
    /// Build the source over one session store.
    #[must_use]
    pub fn new(sessions: Arc<dyn SessionSource>) -> Self {
        Self {
            sessions,
            max_entries: DEFAULT_MAX_ENTRIES,
            max_lines: DEFAULT_MAX_LINES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            search_max_results: DEFAULT_SEARCH_MAX_RESULTS,
            search_max_entries: DEFAULT_SEARCH_MAX_ENTRIES,
        }
    }

    /// Override the listing/page/full-file caps.
    #[must_use]
    pub fn with_limits(mut self, max_entries: usize, max_lines: u64, max_file_bytes: u64) -> Self {
        self.max_entries = max_entries.max(1);
        self.max_lines = max_lines.max(1);
        self.max_file_bytes = max_file_bytes.max(1);
        self
    }

    /// Override the search result and discovery caps.
    #[must_use]
    pub fn with_search_limits(mut self, max_results: usize, max_entries: usize) -> Self {
        self.search_max_results = max_results.max(1);
        self.search_max_entries = max_entries.max(1);
        self
    }

    fn scope_root(&self, scope_id: &str) -> Result<PathBuf, WorkspaceFileFailure> {
        let artifact = self.sessions.artifact(scope_id).map_err(|failure| {
            if failure.code == "session/conflict" {
                lookup_not_found()
            } else {
                WorkspaceFileFailure::new(failure.code, failure.message, failure.details)
            }
        })?;
        let Some(cwd) = artifact.header.cwd else {
            return Err(lookup_not_found());
        };
        Ok(PathBuf::from(cwd))
    }

    fn target(root: &Path, path: &str) -> Result<PathBuf, WorkspaceFileFailure> {
        if path.is_empty() {
            return Err(bad_request("path is required"));
        }
        if path.contains('\0') {
            return Err(bad_request("path must not contain NUL"));
        }
        let candidate = Path::new(path);
        Ok(if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            root.join(candidate)
        })
    }

    fn workspace_path(root: &Path, target: &Path) -> String {
        crate::paths::relative_slash(root, target)
    }
}

fn bad_request(message: impl Into<String>) -> WorkspaceFileFailure {
    WorkspaceFileFailure::new("gateway/bad-request", message, json!({}))
}

fn lookup_not_found() -> WorkspaceFileFailure {
    WorkspaceFileFailure::new(
        "gateway/lookup-not-found",
        "lookup provider \"workspaceFileScope\" did not resolve the requested identity",
        json!({ "field": "workspaceFileScopeId" }),
    )
}

fn not_found(path: &str) -> WorkspaceFileFailure {
    WorkspaceFileFailure::new(
        "workspace-file/not-found",
        format!("no entry at \"{path}\""),
        json!({ "path": path }),
    )
}

fn metadata_version(metadata: &std::fs::Metadata) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos());
    format!("{}:{}", metadata.len(), modified)
}

fn absolute_path(path: &Path) -> String {
    crate::paths::canonical(path)
        .unwrap_or_else(|| crate::paths::strip_windows_verbatim(path.to_path_buf()))
        .to_string_lossy()
        .into_owned()
}

fn stat_of(
    path: &Path,
    display: &str,
    absolute: String,
) -> Result<WorkspaceFileStat, WorkspaceFileFailure> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            not_found(display)
        } else {
            WorkspaceFileFailure::new(
                "workspace-file/not-found",
                format!("cannot stat \"{display}\": {error}"),
                json!({ "path": display }),
            )
        }
    })?;
    Ok(WorkspaceFileStat {
        absolute_path: absolute,
        version: metadata_version(&metadata),
        bytes: Some(metadata.len()),
    })
}

/// The browser-facing absolute path: the native root plus a `/`-joined
/// workspace-relative target, or the native absolute request unchanged.
fn host_absolute(root: &Path, target: &Path, request: &str) -> String {
    if Path::new(request).is_absolute() {
        return absolute_path(target);
    }
    let root_display = crate::paths::canonical(root)
        .unwrap_or_else(|| crate::paths::strip_windows_verbatim(root.to_path_buf()))
        .to_string_lossy()
        .into_owned();
    let relative = crate::paths::relative_slash(root, target);
    if relative.is_empty() {
        root_display
    } else {
        format!("{root_display}/{relative}")
    }
}

/// Split complete lines with the oracle's final-newline rule.
fn text_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
}

impl WorkspaceFilesSource for LiveWorkspaceFiles {
    fn list(
        &self,
        scope_id: &str,
        path: &str,
    ) -> Result<WorkspaceDirectoryListing, WorkspaceFileFailure> {
        let root = self.scope_root(scope_id)?;
        let target = Self::target(&root, path)?;
        let metadata = std::fs::metadata(&target).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                not_found(path)
            } else {
                WorkspaceFileFailure::new(
                    "workspace-file/not-found",
                    format!("cannot list \"{path}\": {error}"),
                    json!({ "path": path }),
                )
            }
        })?;
        if !metadata.is_dir() {
            return Err(WorkspaceFileFailure::new(
                "workspace-file/not-directory",
                format!("\"{path}\" is not a directory"),
                json!({ "path": path, "kind": "file" }),
            ));
        }
        let level = std::fs::read_dir(&target).map_err(|error| {
            WorkspaceFileFailure::new(
                "workspace-file/not-found",
                format!("cannot list \"{path}\": {error}"),
                json!({ "path": path }),
            )
        })?;
        let mut entries = Vec::new();
        for entry in level.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let resolved = std::fs::metadata(entry.path());
            let (entry_type, size) = match resolved {
                Ok(metadata) if metadata.is_dir() => (WorkspaceEntryType::Directory, None),
                Ok(metadata) if metadata.is_file() => {
                    (WorkspaceEntryType::File, Some(metadata.len()))
                }
                Ok(_) => (WorkspaceEntryType::Other, None),
                Err(_) => (WorkspaceEntryType::Other, None),
            };
            entries.push(WorkspaceDirectoryEntry {
                name,
                entry_type,
                size,
            });
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        let truncated = entries.len() > self.max_entries;
        entries.truncate(self.max_entries);
        Ok(WorkspaceDirectoryListing {
            path: Self::workspace_path(&root, &target),
            entries,
            truncated,
        })
    }

    fn stat(&self, scope_id: &str, path: &str) -> Result<WorkspaceFileStat, WorkspaceFileFailure> {
        let root = self.scope_root(scope_id)?;
        let target = Self::target(&root, path)?;
        let absolute = host_absolute(&root, &target, path);
        stat_of(&target, path, absolute)
    }

    fn read(
        &self,
        scope_id: &str,
        path: &str,
        range: WorkspaceFileRange,
    ) -> Result<WorkspaceFileText, WorkspaceFileFailure> {
        let root = self.scope_root(scope_id)?;
        let target = Self::target(&root, path)?;
        let absolute = host_absolute(&root, &target, path);
        let stat = stat_of(&target, path, absolute)?;
        let size = stat.bytes.unwrap_or(0);
        if size > self.max_file_bytes {
            return Err(WorkspaceFileFailure::new(
                "workspace-file/too-large",
                format!(
                    "\"{path}\" exceeds the {} byte full-file cap",
                    self.max_file_bytes
                ),
                json!({ "path": path, "limit": self.max_file_bytes }),
            ));
        }
        let bytes = std::fs::read(&target).map_err(|error| {
            WorkspaceFileFailure::new(
                "workspace-file/not-found",
                format!("cannot read \"{path}\": {error}"),
                json!({ "path": path }),
            )
        })?;
        if bytes.contains(&0) {
            return Err(WorkspaceFileFailure::new(
                "workspace-file/not-text",
                format!("\"{path}\" contains NUL bytes"),
                json!({ "path": path }),
            ));
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            WorkspaceFileFailure::new(
                "workspace-file/not-text",
                format!("\"{path}\" is not valid UTF-8"),
                json!({ "path": path }),
            )
        })?;
        let offset = range.offset.unwrap_or(1).max(1);
        let limit = range.limit.unwrap_or(self.max_lines);
        if limit > self.max_lines {
            return Err(bad_request(format!(
                "limit must be at most {}",
                self.max_lines
            )));
        }
        let lines = text_lines(&text);
        let total = lines.len() as u64;
        let start = offset.saturating_sub(1);
        let page: Vec<&str> = if start >= total {
            Vec::new()
        } else {
            lines[start as usize..]
                .iter()
                .take(limit as usize)
                .copied()
                .collect()
        };
        let eof = start + page.len() as u64 >= total;
        Ok(WorkspaceFileText {
            absolute_path: stat.absolute_path,
            version: stat.version,
            bytes: stat.bytes,
            offset,
            text: page.join("\n"),
            lines: page.len() as u64,
            eof,
        })
    }

    fn search(
        &self,
        scope_id: &str,
        request: &WorkspaceFileSearchRequest,
    ) -> Result<WorkspaceFileSearchResult, WorkspaceFileFailure> {
        let root = self.scope_root(scope_id)?;
        let metadata = std::fs::metadata(&root).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                not_found("")
            } else {
                WorkspaceFileFailure::new(
                    "workspace-file/not-found",
                    format!("cannot search the workspace: {error}"),
                    json!({ "path": "" }),
                )
            }
        })?;
        if !metadata.is_dir() {
            return Err(WorkspaceFileFailure::new(
                "workspace-file/not-directory",
                "the workspace root is not a directory",
                json!({ "path": "", "kind": "file" }),
            ));
        }
        let query = request.query.trim().to_lowercase();
        let (mut files, incomplete) = walk_files(
            &root,
            request.include_hidden,
            request.respect_gitignore,
            &request.excluded_paths,
            self.search_max_entries,
        );
        files.sort();
        let mut matches: std::collections::BTreeMap<String, WorkspaceEntryType> =
            std::collections::BTreeMap::new();
        for file in &files {
            let name = file.rsplit('/').next().unwrap_or(file);
            let matched = if query.contains('/') {
                file.to_lowercase().contains(&query)
            } else {
                name.to_lowercase().contains(&query)
            };
            if !matched {
                continue;
            }
            let mut prefix = String::new();
            for segment in file.split('/') {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(segment);
                if prefix != *file {
                    matches.insert(prefix.clone(), WorkspaceEntryType::Directory);
                }
            }
            matches.insert(file.clone(), WorkspaceEntryType::File);
        }
        let mut matches: Vec<WorkspaceFileSearchMatch> = matches
            .into_iter()
            .map(|(path, entry_type)| WorkspaceFileSearchMatch { path, entry_type })
            .collect();
        matches.sort_by(|left, right| {
            depth(&left.path)
                .cmp(&depth(&right.path))
                .then_with(|| left.path.cmp(&right.path))
        });
        let truncated = matches.len() > self.search_max_results;
        matches.truncate(self.search_max_results);
        Ok(WorkspaceFileSearchResult {
            matches,
            truncated,
            incomplete,
        })
    }

    fn changes(
        &self,
        scope_id: &str,
        path: &str,
    ) -> Result<WorkspaceFileWatch, WorkspaceFileFailure> {
        let root = self.scope_root(scope_id)?;
        let target = Self::target(&root, path)?;
        if !target.exists() {
            return Err(not_found(path));
        }
        let absolute = absolute_path(&target);
        let (sender, frames) = tokio::sync::mpsc::channel(16);
        let cancellation = tokio_util::sync::CancellationToken::new();
        let token = cancellation.clone();
        tokio::spawn(async move {
            let mut last = version_of(&target);
            if sender.send(WorkspaceFileWatchFrame::Ready).await.is_err() {
                return;
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => return,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(400)) => {
                        let current = version_of(&target);
                        if current == last {
                            continue;
                        }
                        let change = match &current {
                            Some(version) => WorkspaceFileChange::Present {
                                absolute_path: absolute.clone(),
                                version: version.clone(),
                            },
                            None => WorkspaceFileChange::Absent {
                                absolute_path: absolute.clone(),
                                absent: true,
                            },
                        };
                        if sender
                            .send(WorkspaceFileWatchFrame::Change { change })
                            .await
                            .is_err()
                        {
                            return;
                        }
                        last = current;
                    }
                }
            }
        });
        Ok(WorkspaceFileWatch {
            frames,
            cancellation,
        })
    }
}

fn version_of(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_dir() {
        return Some(metadata_version(&metadata));
    }
    use std::hash::{Hash, Hasher};
    let level = std::fs::read_dir(path).ok()?;
    let mut parts: Vec<String> = Vec::new();
    for entry in level.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        match std::fs::metadata(entry.path()) {
            Ok(child) => parts.push(format!(
                "{name}:{}:{}",
                child.len(),
                metadata_version(&child).split(':').nth(1).unwrap_or("0")
            )),
            Err(_) => parts.push(format!("{name}:?")),
        }
    }
    parts.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut hasher);
    Some(format!("dir:{:x}", hasher.finish()))
}

fn depth(path: &str) -> usize {
    path.matches('/').count()
}

fn excluded(relative: &str, exclusions: &[String]) -> bool {
    exclusions.iter().any(|exclusion| {
        if exclusion.contains('/') {
            relative == exclusion || relative.starts_with(&format!("{exclusion}/"))
        } else {
            relative.split('/').any(|segment| segment == exclusion)
        }
    })
}

fn walk_files(
    root: &Path,
    include_hidden: bool,
    _respect_gitignore: bool,
    exclusions: &[String],
    max_entries: usize,
) -> (Vec<String>, bool) {
    let mut files = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut incomplete = false;
    while let Some((directory, prefix)) = stack.pop() {
        let Ok(level) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in level.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if name == ".git" {
                continue;
            }
            if !include_hidden && name.starts_with('.') {
                continue;
            }
            if excluded(&relative, exclusions) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push((entry.path(), relative));
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            if files.len() >= max_entries {
                incomplete = true;
                return (files, incomplete);
            }
            files.push(relative);
        }
    }
    (files, incomplete)
}

/// Record the current wall clock for tests and version tokens.
#[must_use]
pub fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionArtifact, SessionHeader};
    use dsh_types::SessionId;
    use dsh_web::MemorySessions;

    fn sessions(root: &Path) -> (Arc<MemorySessions>, Arc<dyn SessionSource>) {
        let sessions = Arc::new(MemorySessions::new());
        let mut header = SessionHeader::new(SessionId::new("s-1"), 7);
        header.cwd = Some(root.to_string_lossy().into_owned());
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        (sessions.clone(), sessions)
    }

    fn fixture() -> (tempfile::TempDir, LiveWorkspaceFiles) {
        let root = tempfile::tempdir().expect("root");
        std::fs::create_dir(root.path().join("src")).expect("src");
        std::fs::write(root.path().join("src/main.rs"), "one\ntwo\nthree\n").expect("file");
        std::fs::write(root.path().join("binary.bin"), [0_u8, 1, 2]).expect("binary");
        std::fs::write(root.path().join("readme.md"), "# hi\n").expect("readme");
        let (_sessions, source) = sessions(root.path());
        (root, LiveWorkspaceFiles::new(source))
    }

    #[test]
    fn lists_children_sorted_with_types_and_sizes() {
        let (root, source) = fixture();
        let root_path = root.path().to_string_lossy().into_owned();
        let listing = source.list("s-1", &root_path).expect("root listing");
        assert_eq!(listing.path, "");
        let names: Vec<&str> = listing
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["binary.bin", "readme.md", "src"]);
        let src = listing
            .entries
            .iter()
            .find(|entry| entry.name == "src")
            .expect("src");
        assert_eq!(src.entry_type, WorkspaceEntryType::Directory);
        assert_eq!(src.size, None);
        let file = listing
            .entries
            .iter()
            .find(|entry| entry.name == "readme.md")
            .expect("readme");
        assert_eq!(file.entry_type, WorkspaceEntryType::File);
        assert_eq!(file.size, Some(5));

        let nested = source.list("s-1", "src").expect("nested");
        assert_eq!(nested.path, "src");
        assert_eq!(nested.entries[0].name, "main.rs");
        assert!(!nested.truncated);
        assert!(root.path().join("src").is_dir());
    }

    #[test]
    fn truncates_listings_at_the_entry_cap() {
        let (root, _) = fixture();
        let (_sessions, source) = sessions(root.path());
        let source = LiveWorkspaceFiles::new(source).with_limits(1, 5000, 1024);
        let root_path = root.path().to_string_lossy().into_owned();
        let listing = source.list("s-1", &root_path).expect("listing");
        assert_eq!(listing.entries.len(), 1);
        assert!(listing.truncated);
    }

    #[test]
    fn stats_report_size_and_an_opaque_version() {
        let (_root, source) = fixture();
        let stat = source.stat("s-1", "src/main.rs").expect("stat");
        assert!(
            stat.absolute_path
                .replace('\\', "/")
                .ends_with("src/main.rs")
        );
        assert_eq!(stat.bytes, Some(14));
        assert!(stat.version.contains(':'));
        let missing = source.stat("s-1", "nope").unwrap_err();
        assert_eq!(missing.code, "workspace-file/not-found");
    }

    #[test]
    fn reads_pages_with_the_final_newline_rule() {
        let (_root, source) = fixture();
        let first = source
            .read("s-1", "src/main.rs", WorkspaceFileRange::default())
            .expect("whole");
        assert_eq!(first.text, "one\ntwo\nthree");
        assert_eq!(first.lines, 3);
        assert!(first.eof);
        assert_eq!(first.offset, 1);

        let middle = source
            .read(
                "s-1",
                "src/main.rs",
                WorkspaceFileRange {
                    offset: Some(2),
                    limit: Some(1),
                },
            )
            .expect("page");
        assert_eq!(middle.text, "two");
        assert_eq!(middle.lines, 1);
        assert!(!middle.eof);

        let past = source
            .read(
                "s-1",
                "src/main.rs",
                WorkspaceFileRange {
                    offset: Some(99),
                    limit: None,
                },
            )
            .expect("past eof");
        assert_eq!(past.text, "");
        assert_eq!(past.lines, 0);
        assert!(past.eof);
    }

    #[test]
    fn rejects_binary_files_and_oversized_pages() {
        let (_root, source) = fixture();
        let binary = source
            .read("s-1", "binary.bin", WorkspaceFileRange::default())
            .unwrap_err();
        assert_eq!(binary.code, "workspace-file/not-text");
        let too_many = source
            .read(
                "s-1",
                "src/main.rs",
                WorkspaceFileRange {
                    offset: Some(1),
                    limit: Some(DEFAULT_MAX_LINES + 1),
                },
            )
            .unwrap_err();
        assert_eq!(too_many.code, "gateway/bad-request");
    }

    fn search_fixture() -> (tempfile::TempDir, LiveWorkspaceFiles) {
        let root = tempfile::tempdir().expect("root");
        std::fs::create_dir_all(root.path().join("src")).expect("src");
        std::fs::create_dir_all(root.path().join("target")).expect("target");
        std::fs::create_dir_all(root.path().join(".git")).expect("git");
        std::fs::write(root.path().join("src/main.rs"), "fn main() {}\n").expect("main");
        std::fs::write(root.path().join("src/code.ts"), "export {}\n").expect("code");
        std::fs::write(root.path().join("target/build.log"), "log\n").expect("log");
        std::fs::write(root.path().join(".hidden.txt"), "hidden\n").expect("hidden");
        std::fs::write(root.path().join(".git/config"), "[core]\n").expect("config");
        let (_sessions, source) = sessions(root.path());
        (root, LiveWorkspaceFiles::new(source))
    }

    fn request(query: &str) -> WorkspaceFileSearchRequest {
        WorkspaceFileSearchRequest {
            query: query.to_owned(),
            excluded_paths: Vec::new(),
            include_hidden: false,
            respect_gitignore: true,
        }
    }

    #[test]
    fn searches_names_case_insensitively_and_infers_ancestors() {
        let (_root, source) = search_fixture();
        let result = source.search("s-1", &request("MAIN")).expect("search");
        let paths: Vec<(&str, WorkspaceEntryType)> = result
            .matches
            .iter()
            .map(|entry| (entry.path.as_str(), entry.entry_type))
            .collect();
        assert_eq!(
            paths,
            vec![
                ("src", WorkspaceEntryType::Directory),
                ("src/main.rs", WorkspaceEntryType::File)
            ]
        );
        assert!(!result.truncated);
        assert!(!result.incomplete);
    }

    #[test]
    fn searches_paths_when_the_query_contains_a_slash() {
        let (_root, source) = search_fixture();
        let result = source.search("s-1", &request("src/")).expect("search");
        let paths: Vec<&str> = result
            .matches
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(paths, vec!["src", "src/code.ts", "src/main.rs"]);
    }

    #[test]
    fn exclusions_hidden_and_vcs_rules_apply() {
        let (_root, source) = search_fixture();
        let mut excluded = request("t");
        excluded.excluded_paths = vec!["target".to_owned(), ".hidden.txt".to_owned()];
        let result = source.search("s-1", &excluded).expect("search");
        let paths: Vec<&str> = result
            .matches
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert!(!paths.iter().any(|path| path.starts_with("target")));

        let hidden_excluded = source.search("s-1", &request("hidden")).expect("hidden");
        assert!(hidden_excluded.matches.is_empty());

        let mut hidden = request("hidden");
        hidden.include_hidden = true;
        let hidden_included = source.search("s-1", &hidden).expect("hidden");
        assert_eq!(hidden_included.matches[0].path, ".hidden.txt");

        let mut git = request("config");
        git.include_hidden = true;
        assert!(source.search("s-1", &git).expect("git").matches.is_empty());
    }

    #[test]
    fn search_caps_report_truncation_and_incompleteness() {
        let (_root, _) = search_fixture();
        let root = tempfile::tempdir().expect("root");
        for index in 0..5 {
            std::fs::write(root.path().join(format!("match-{index}.txt")), "x").expect("file");
        }
        let (_sessions, source) = sessions(root.path());
        let source = LiveWorkspaceFiles::new(source).with_search_limits(2, 100);
        let result = source.search("s-1", &request("match")).expect("search");
        assert_eq!(result.matches.len(), 2);
        assert!(result.truncated);
        assert!(!result.incomplete);

        let (_sessions, source) = sessions(root.path());
        let source = LiveWorkspaceFiles::new(source).with_search_limits(100, 2);
        let result = source.search("s-1", &request("match")).expect("search");
        assert!(result.incomplete);
    }

    #[tokio::test]
    async fn watches_a_file_for_change_and_absence() {
        let root = tempfile::tempdir().expect("root");
        let file = root.path().join("watched.txt");
        std::fs::write(&file, "a").expect("write");
        let (_sessions, source) = sessions(root.path());
        let source = LiveWorkspaceFiles::new(source);
        let mut watch = source.changes("s-1", "watched.txt").expect("open");
        assert_eq!(
            watch.frames.recv().await.expect("ready"),
            WorkspaceFileWatchFrame::Ready
        );
        std::fs::write(&file, "bb").expect("rewrite");
        let frame = tokio::time::timeout(std::time::Duration::from_secs(3), watch.frames.recv())
            .await
            .expect("change timeout")
            .expect("frame");
        match frame {
            WorkspaceFileWatchFrame::Change {
                change: WorkspaceFileChange::Present { version, .. },
            } => assert!(version.starts_with("2:"), "{version}"),
            other => panic!("expected present change, got {other:?}"),
        }
        std::fs::remove_file(&file).expect("remove");
        let frame = tokio::time::timeout(std::time::Duration::from_secs(3), watch.frames.recv())
            .await
            .expect("absence timeout")
            .expect("frame");
        match frame {
            WorkspaceFileWatchFrame::Change {
                change: WorkspaceFileChange::Absent { absent, .. },
            } => assert!(absent),
            other => panic!("expected absent change, got {other:?}"),
        }
        watch.cancellation.cancel();
    }

    #[test]
    fn watch_rejects_missing_targets_and_unknown_scopes() {
        let (_root, source) = fixture();
        assert_eq!(
            source.changes("s-1", "nope").unwrap_err().code,
            "workspace-file/not-found"
        );
        assert_eq!(
            source.changes("missing", "readme.md").unwrap_err().code,
            "gateway/lookup-not-found"
        );
    }

    #[test]
    fn absolute_paths_and_unknown_scopes_are_handled() {
        let (root, source) = fixture();
        let absolute = root.path().join("readme.md");
        let stat = source
            .stat("s-1", &absolute.to_string_lossy())
            .expect("absolute");
        assert_eq!(stat.bytes, Some(5));
        let unknown = source
            .list("missing", &root.path().to_string_lossy())
            .unwrap_err();
        assert_eq!(unknown.code, "gateway/lookup-not-found");
        assert_eq!(unknown.details, json!({ "field": "workspaceFileScopeId" }));
        assert_eq!(
            source.list("s-1", "src/main.rs").unwrap_err().code,
            "workspace-file/not-directory"
        );
        assert_eq!(
            source.list("s-1", "").unwrap_err().code,
            "gateway/bad-request"
        );
    }
}
