//! Local filesystem spill backend: private session-scoped files with
//! traversal-safe names and owner-only permissions.

use crate::types::{SaveTextSpill, SpillError, SpillLocator, SpillRef, SpillStore};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// Prefix shared by default-root creation and startup discovery.
pub const DEFAULT_ROOT_PREFIX: &str = "dsh-spill-";

/// Retrieval guidance the local backend returns with every locator.
pub const RETRIEVAL_HINT: &str =
    "Use read with offset/limit, or grep this path to search within it.";

/// Milliseconds in one day.
const MS_PER_DAY: u64 = 24 * 60 * 60 * 1000;

static DEFAULT_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Return the lazily-created private per-process spill root.
pub fn private_root() -> PathBuf {
    DEFAULT_ROOT
        .get_or_init(|| {
            let suffix: String = uuid::Uuid::new_v4()
                .simple()
                .to_string()
                .chars()
                .take(6)
                .collect();
            let root = std::env::temp_dir().join(format!("{DEFAULT_ROOT_PREFIX}{suffix}"));
            create_private_dir(&root).ok();
            root
        })
        .clone()
}

/// Encode an arbitrary string as one safe path segment, injectively over all
/// UTF-16 strings.
///
/// Each code unit is kept literal (`[A-Za-z0-9._-]`, minus `~`) or escaped as
/// `~XXXX`; whole-segment `.`/`..` tokens are escaped so they cannot traverse.
#[must_use]
pub fn encode_segment(raw: &str) -> String {
    if raw.is_empty() {
        return "~".to_owned();
    }
    if raw == "." {
        return "~002E".to_owned();
    }
    if raw == ".." {
        return "~002E~002E".to_owned();
    }
    let mut out = String::new();
    for unit in raw.encode_utf16() {
        let literal = char::from_u32(u32::from(unit)).filter(|character| {
            *character != '~'
                && (character.is_ascii_alphanumeric()
                    || *character == '.'
                    || *character == '_'
                    || *character == '-')
        });
        match literal {
            Some(character) => out.push(character),
            None => out.push_str(&format!("~{unit:04X}")),
        }
    }
    out
}

/// Derive the stable session-scoped directory under a spill root.
#[must_use]
pub fn session_dir(root: &Path, session_id: &str) -> PathBuf {
    let digest = Sha256::digest(session_id.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    root.join(format!("session-{}", &hex[..12]))
}

/// A written spill file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedText {
    /// Absolute saved path.
    pub path: PathBuf,
    /// UTF-8 content length.
    pub bytes: u64,
}

/// Write text to a fresh owner-only file below its private session directory.
pub fn save_text_file(
    root: &Path,
    session_id: &str,
    suggested_name: &str,
    content: &str,
) -> Result<SavedText, SpillError> {
    let dir = session_dir(root, session_id);
    create_private_dir(&dir)?;
    let file_name = format!(
        "{}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12],
        encode_segment(suggested_name)
    );
    let path = dir.join(file_name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(|error| {
        SpillError::new(format!(
            "spill-local: failed to create {}: {error}",
            path.display()
        ))
    })?;
    file.write_all(content.as_bytes()).map_err(|error| {
        SpillError::new(format!(
            "spill-local: failed to write {}: {error}",
            path.display()
        ))
    })?;
    Ok(SavedText {
        path,
        bytes: content.len() as u64,
    })
}

fn create_private_dir(dir: &Path) -> Result<(), SpillError> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|error| {
        SpillError::new(format!(
            "spill-local: failed to create {}: {error}",
            dir.display()
        ))
    })
}

/// The local filesystem spill backend.
#[derive(Clone, Debug)]
pub struct LocalSpillStore {
    root: PathBuf,
    cleanup_period_days: u32,
}

impl LocalSpillStore {
    /// Build one backend from an optional root and cleanup period.
    ///
    /// The cleanup period defaults to 30 days; `0` disables the startup sweep.
    pub fn new(root: Option<&Path>, cleanup_period_days: Option<u32>) -> Result<Self, SpillError> {
        let root = match root {
            Some(root) => std::path::absolute(root).map_err(|error| {
                SpillError::new(format!(
                    "spill-local: failed to resolve root {}: {error}",
                    root.display()
                ))
            })?,
            None => private_root(),
        };
        Ok(Self {
            root,
            cleanup_period_days: cleanup_period_days.unwrap_or(30),
        })
    }

    /// Resolved absolute spill root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Configured cleanup period in days.
    #[must_use]
    pub fn cleanup_period_days(&self) -> u32 {
        self.cleanup_period_days
    }

    /// Run the one best-effort startup sweep and return its contained warnings.
    pub fn run_startup_cleanup(&self) -> Vec<String> {
        if self.cleanup_period_days == 0 {
            return Vec::new();
        }
        let cutoff = SystemTime::now()
            - Duration::from_millis(u64::from(self.cleanup_period_days) * MS_PER_DAY);
        let mut roots = discover_default_roots(&std::env::temp_dir());
        roots.push(SweepRoot {
            path: self.root.clone(),
            prune_when_empty: false,
        });
        sweep_spill_roots(&roots, cutoff)
    }
}

#[async_trait]
impl SpillStore for LocalSpillStore {
    async fn save_text(&self, input: SaveTextSpill) -> Result<SpillRef, SpillError> {
        let saved = save_text_file(
            &self.root,
            input.owner.session_id.as_str(),
            &input.suggested_name,
            &input.content,
        )?;
        Ok(SpillRef {
            locator: SpillLocator::new(saved.path.to_string_lossy().into_owned()),
            bytes: saved.bytes,
            retrieval_hint: RETRIEVAL_HINT.to_owned(),
        })
    }
}

/// One root to sweep, plus whether the root itself may be pruned once empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweepRoot {
    /// Absolute spill root to sweep.
    pub path: PathBuf,
    /// Remove the root after its empty session directories are pruned.
    pub prune_when_empty: bool,
}

/// Whether a name is a backend-generated session directory.
fn is_session_directory(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("session-") else {
        return false;
    };
    rest.len() == 12
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Whether a name is a backend-generated default root.
fn is_default_root(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(DEFAULT_ROOT_PREFIX) else {
        return false;
    };
    rest.len() == 6 && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Discover prior default spill roots directly under `base`.
#[must_use]
pub fn discover_default_roots(base: &Path) -> Vec<SweepRoot> {
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return false;
            };
            if !is_default_root(name) {
                return false;
            }
            entry
                .file_type()
                .map(|kind| kind.is_dir() && !kind.is_symlink())
                .unwrap_or(false)
        })
        .map(|entry| SweepRoot {
            path: entry.path(),
            prune_when_empty: true,
        })
        .collect()
}

/// Best-effort startup cleanup across the given roots.
///
/// Every filesystem failure is contained and reported through the returned
/// warnings; the sweep never fails. Symlinks and non-session siblings are never
/// followed or deleted.
#[must_use]
pub fn sweep_spill_roots(roots: &[SweepRoot], cutoff: SystemTime) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut merged: Vec<(PathBuf, bool)> = Vec::new();
    for candidate in roots {
        let Ok(canonical) = std::fs::canonicalize(&candidate.path) else {
            continue;
        };
        match merged.iter_mut().find(|(path, _)| *path == canonical) {
            Some((_, prunable)) => *prunable = *prunable && candidate.prune_when_empty,
            None => merged.push((canonical, candidate.prune_when_empty)),
        }
    }
    for (path, prune_when_empty) in merged {
        if !sweep_root(&path, cutoff, &mut warnings) {
            continue;
        }
        if prune_when_empty {
            let _ = std::fs::remove_dir(&path);
        }
    }
    warnings
}

fn sweep_root(root: &Path, cutoff: SystemTime, warnings: &mut Vec<String>) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    let mut root_emptiable = true;
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            root_emptiable = false;
            continue;
        };
        if !is_session_directory(name) {
            root_emptiable = false;
            continue;
        }
        let dir = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            warnings.push(format!(
                "spill-local: skipped unsafe session directory {}",
                dir.display()
            ));
            root_emptiable = false;
            continue;
        }
        let empty = sweep_session_dir(&dir, cutoff, warnings);
        if !empty {
            root_emptiable = false;
            continue;
        }
        if std::fs::remove_dir(&dir).is_err() {
            root_emptiable = false;
        }
    }
    root_emptiable
}

fn sweep_session_dir(dir: &Path, cutoff: SystemTime, warnings: &mut Vec<String>) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        warnings.push(format!("spill-local: failed to read {}", dir.display()));
        return false;
    };
    let mut remaining = 0usize;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            remaining += 1;
            continue;
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            remaining += 1;
            continue;
        }
        let fresh = metadata
            .modified()
            .map(|modified| modified >= cutoff)
            .unwrap_or(true);
        if fresh {
            remaining += 1;
            continue;
        }
        if std::fs::remove_file(&path).is_err() {
            warnings.push(format!("spill-local: failed to delete {}", path.display()));
            remaining += 1;
        }
    }
    remaining == 0
}
