//! Local-filesystem `fileReferences/list` over a Session's working directory.
//!
//! Ports `packages/context/file-reference-local/src/search.ts`: a bounded
//! workspace index for bare fuzzy queries, a live directory listing for
//! `dir/` queries, hidden/excluded-directory rules, and the exact score /
//! kind / length / text ranking.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use dsh_web::{
    FileReferenceCandidate, FileReferenceFailure, FileReferenceKind, FileReferencesSource,
    SessionSource,
};

/// Default maximum candidates for one query.
pub const DEFAULT_FILE_REFERENCE_MAX_RESULTS: usize = 20;
/// Default maximum entries retained in one workspace index.
pub const DEFAULT_FILE_REFERENCE_MAX_ENTRIES: usize = 50_000;

/// Directory basenames omitted from traversal and offers.
pub const DEFAULT_EXCLUDED_DIRECTORIES: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    "target",
    ".next",
    ".nuxt",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
];

/// The local file-reference provider.
pub struct LiveFileReferences {
    sessions: Arc<dyn SessionSource>,
    max_results: usize,
    max_entries: usize,
    excluded: Vec<String>,
}

impl std::fmt::Debug for LiveFileReferences {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveFileReferences")
            .field("max_results", &self.max_results)
            .field("max_entries", &self.max_entries)
            .finish_non_exhaustive()
    }
}

impl LiveFileReferences {
    /// Build the provider over one session store.
    #[must_use]
    pub fn new(sessions: Arc<dyn SessionSource>) -> Self {
        Self {
            sessions,
            max_results: DEFAULT_FILE_REFERENCE_MAX_RESULTS,
            max_entries: DEFAULT_FILE_REFERENCE_MAX_ENTRIES,
            excluded: DEFAULT_EXCLUDED_DIRECTORIES
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        }
    }

    /// Override the result/entry caps and excluded directory names.
    #[must_use]
    pub fn with_limits(
        mut self,
        max_results: usize,
        max_entries: usize,
        excluded: Vec<String>,
    ) -> Self {
        self.max_results = max_results.max(1);
        self.max_entries = max_entries.max(1);
        self.excluded = excluded;
        self
    }

    fn root(&self, agent_id: &str) -> Result<PathBuf, FileReferenceFailure> {
        let artifact = self.sessions.artifact(agent_id).map_err(|failure| {
            if failure.code == "session/conflict" {
                lookup_not_found()
            } else {
                FileReferenceFailure::new(failure.code, failure.message, failure.details)
            }
        })?;
        let Some(cwd) = artifact.header.cwd else {
            return Err(lookup_not_found());
        };
        Ok(PathBuf::from(cwd))
    }

    fn is_excluded(&self, name: &str) -> bool {
        self.excluded.iter().any(|excluded| excluded == name)
    }

    fn list_directory(
        &self,
        root: &Path,
        display_directory: &str,
        fragment: &str,
    ) -> Vec<FileReferenceCandidate> {
        if display_directory
            .split('/')
            .any(|segment| self.is_excluded(segment))
        {
            return Vec::new();
        }
        let Some(absolute) = resolve_display_directory(root, display_directory) else {
            return Vec::new();
        };
        let Ok(level) = std::fs::read_dir(&absolute) else {
            return Vec::new();
        };
        let mut candidates = Vec::new();
        for entry in level.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if name.starts_with('.') && !fragment.starts_with('.') {
                continue;
            }
            if file_type.is_dir() {
                if self.is_excluded(&name) {
                    continue;
                }
                candidates.push(FileReferenceCandidate {
                    path: format!("{display_directory}{name}"),
                    kind: FileReferenceKind::Directory,
                });
            } else if file_type.is_file() {
                candidates.push(FileReferenceCandidate {
                    path: format!("{display_directory}{name}"),
                    kind: FileReferenceKind::File,
                });
            }
        }
        rank(candidates, fragment, self.max_results)
    }

    fn index(&self, root: &Path) -> Vec<FileReferenceCandidate> {
        let mut indexed = Vec::new();
        let mut directories: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
        let mut cursor = 0;
        while cursor < directories.len() && indexed.len() < self.max_entries {
            let (absolute, relative) = directories[cursor].clone();
            cursor += 1;
            let Ok(level) = std::fs::read_dir(&absolute) else {
                continue;
            };
            for entry in level.flatten() {
                if indexed.len() >= self.max_entries {
                    break;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let path = if relative.is_empty() {
                    name.clone()
                } else {
                    format!("{relative}/{name}")
                };
                if file_type.is_dir() {
                    if self.is_excluded(&name) {
                        continue;
                    }
                    indexed.push(FileReferenceCandidate {
                        path: path.clone(),
                        kind: FileReferenceKind::Directory,
                    });
                    directories.push((entry.path(), path));
                } else if file_type.is_file() {
                    indexed.push(FileReferenceCandidate {
                        path,
                        kind: FileReferenceKind::File,
                    });
                }
            }
        }
        indexed
    }
}

fn lookup_not_found() -> FileReferenceFailure {
    FileReferenceFailure::new(
        "gateway/lookup-not-found",
        "lookup provider \"agent\" did not resolve the requested identity",
        json!({ "field": "agentId" }),
    )
}

fn resolve_display_directory(root: &Path, display: &str) -> Option<PathBuf> {
    let mut current = root.to_path_buf();
    for segment in display.split('/').filter(|segment| !segment.is_empty()) {
        if segment == "." || segment == ".." {
            return None;
        }
        current.push(segment);
        let metadata = std::fs::symlink_metadata(&current).ok()?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return None;
        }
    }
    Some(current)
}

fn visible_for_global_query(path: &str, query: &str) -> bool {
    if query.starts_with('.') || query.contains("/.") {
        return true;
    }
    !path.split('/').any(|segment| segment.starts_with('.'))
}

fn kind_rank(kind: FileReferenceKind) -> u8 {
    match kind {
        FileReferenceKind::Directory => 0,
        FileReferenceKind::File => 1,
    }
}

fn rank(
    mut candidates: Vec<FileReferenceCandidate>,
    query: &str,
    limit: usize,
) -> Vec<FileReferenceCandidate> {
    candidates.retain(|candidate| score(candidate, query).is_some());
    candidates.sort_by(|left, right| {
        let left_score = score(left, query).unwrap_or(0);
        let right_score = score(right, query).unwrap_or(0);
        right_score
            .cmp(&left_score)
            .then_with(|| kind_rank(left.kind).cmp(&kind_rank(right.kind)))
            .then_with(|| {
                if query.is_empty() {
                    std::cmp::Ordering::Equal
                } else {
                    left.path.len().cmp(&right.path.len())
                }
            })
            .then_with(|| left.path.cmp(&right.path))
    });
    candidates.truncate(limit);
    candidates
}

fn score(candidate: &FileReferenceCandidate, query: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let path = candidate.path.to_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    let needle = query.to_lowercase();
    let bonus = if candidate.kind == FileReferenceKind::Directory {
        25
    } else {
        0
    };
    if name == needle {
        return Some(1000 + bonus);
    }
    if name.starts_with(&needle) {
        return Some(900 + bonus);
    }
    if name.contains(&needle) {
        return Some(700 + bonus);
    }
    if path.contains(&needle) {
        return Some(500 + bonus);
    }
    subsequence_score(&path, &needle).map(|score| 300 + score + bonus)
}

fn subsequence_score(target: &str, query: &str) -> Option<i32> {
    let mut target_index = 0;
    let mut gap: i32 = 0;
    for character in query.chars() {
        let found = target[target_index..].find(character)?;
        gap += found as i32;
        target_index += found + character.len_utf8();
    }
    Some((100 - gap).max(0))
}

impl FileReferencesSource for LiveFileReferences {
    fn list(
        &self,
        agent_id: &str,
        query: &str,
    ) -> Result<Vec<FileReferenceCandidate>, FileReferenceFailure> {
        let root = self.root(agent_id)?;
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let query = query.replace('\\', "/");
        if query.is_empty() || query.contains('/') {
            let (directory, fragment) = match query.rfind('/') {
                Some(slash) => (&query[..=slash], &query[slash + 1..]),
                None => ("", query.as_str()),
            };
            return Ok(self.list_directory(&root, directory, fragment));
        }
        let indexed = self.index(&root);
        let visible: Vec<FileReferenceCandidate> = indexed
            .into_iter()
            .filter(|candidate| visible_for_global_query(&candidate.path, &query))
            .collect();
        Ok(rank(visible, &query, self.max_results))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionArtifact, SessionHeader};
    use dsh_types::SessionId;
    use dsh_web::MemorySessions;

    fn source(root: &Path) -> LiveFileReferences {
        let sessions = Arc::new(MemorySessions::new());
        let mut header = SessionHeader::new(SessionId::new("s-1"), 7);
        header.cwd = Some(root.to_string_lossy().into_owned());
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        let sessions: Arc<dyn SessionSource> = sessions;
        LiveFileReferences::new(sessions)
    }

    fn fixture() -> (tempfile::TempDir, LiveFileReferences) {
        let root = tempfile::tempdir().expect("root");
        std::fs::create_dir_all(root.path().join("src")).expect("src");
        std::fs::create_dir_all(root.path().join("docs")).expect("docs");
        std::fs::create_dir_all(root.path().join("node_modules/pkg")).expect("node_modules");
        std::fs::create_dir_all(root.path().join(".hidden")).expect("hidden");
        std::fs::create_dir_all(root.path().join("target")).expect("target");
        std::fs::write(root.path().join("src/main.rs"), "").expect("main");
        std::fs::write(root.path().join("src/util.ts"), "").expect("util");
        std::fs::write(root.path().join("docs/readme.md"), "").expect("readme");
        std::fs::write(root.path().join("node_modules/pkg/index.js"), "").expect("index");
        std::fs::write(root.path().join(".hidden/secret.txt"), "").expect("secret");
        std::fs::write(root.path().join("target/build.log"), "").expect("log");
        std::fs::write(root.path().join("README.md"), "").expect("readme root");
        let source = source(root.path());
        (root, source)
    }

    fn paths(candidates: &[FileReferenceCandidate]) -> Vec<&str> {
        candidates
            .iter()
            .map(|candidate| candidate.path.as_str())
            .collect()
    }

    #[test]
    fn bare_queries_rank_names_before_paths() {
        let (_root, source) = fixture();
        let candidates = source.list("s-1", "main").expect("list");
        assert_eq!(paths(&candidates), vec!["src/main.rs"]);
        let all = source.list("s-1", "readme").expect("list");
        assert_eq!(paths(&all), vec!["README.md", "docs/readme.md"]);
    }

    #[test]
    fn empty_queries_list_root_directories_before_files() {
        let (_root, source) = fixture();
        let candidates = source.list("s-1", "").expect("list");
        assert_eq!(paths(&candidates), vec!["docs", "src", "README.md"]);
        assert_eq!(candidates[0].kind, FileReferenceKind::Directory);
        assert!(
            !paths(&candidates)
                .iter()
                .any(|path| path.contains("node_modules"))
        );
        assert!(
            !paths(&candidates)
                .iter()
                .any(|path| path.contains("target"))
        );
    }

    #[test]
    fn directory_queries_list_live_children() {
        let (_root, source) = fixture();
        let candidates = source.list("s-1", "src/").expect("list");
        assert_eq!(paths(&candidates), vec!["src/main.rs", "src/util.ts"]);
        let sub = source.list("s-1", "src/m").expect("list");
        assert_eq!(paths(&sub), vec!["src/main.rs"]);
        assert!(
            source
                .list("s-1", "node_modules/")
                .expect("list")
                .is_empty()
        );
        assert!(source.list("s-1", "missing/").expect("list").is_empty());
    }

    #[test]
    fn hidden_entries_need_an_explicit_dot_query() {
        let (_root, source) = fixture();
        assert!(
            !paths(&source.list("s-1", "secret").expect("list")).contains(&".hidden/secret.txt")
        );
        assert_eq!(
            paths(&source.list("s-1", ".hidden/").expect("list")),
            vec![".hidden/secret.txt"]
        );
    }

    #[test]
    fn subsequence_queries_rank_inside_the_index() {
        let (_root, source) = fixture();
        let candidates = source.list("s-1", "sut").expect("list");
        assert_eq!(paths(&candidates), vec!["src/util.ts"]);
    }

    #[test]
    fn caps_and_unknown_agents_are_handled() {
        let (root, _) = fixture();
        let sessions = Arc::new(MemorySessions::new());
        let mut header = SessionHeader::new(SessionId::new("s-1"), 7);
        header.cwd = Some(root.path().to_string_lossy().into_owned());
        sessions.insert(SessionArtifact {
            header,
            inherited_event_count: None,
            events: Vec::new(),
        });
        let sessions: Arc<dyn SessionSource> = sessions;
        let source = LiveFileReferences::new(sessions).with_limits(1, 100, Vec::new());
        assert_eq!(source.list("s-1", "").expect("list").len(), 1);
        let unknown = source.list("missing", "").unwrap_err();
        assert_eq!(unknown.code, "gateway/lookup-not-found");
        assert_eq!(unknown.details, json!({ "field": "agentId" }));
    }
}
