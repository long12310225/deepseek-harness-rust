//! Filesystem tools: `read`, `write`, `edit`, `apply_patch`, `glob`, and `grep`.
//!
//! The observable contract (tool names, descriptions, JSON schemas, result
//! rendering, validation messages, and error codes) is ported from the pinned
//! DeepSeek Harness oracle packages `@deepseek-ai/dsh-tool-fs` and
//! `@deepseek-ai/dsh-tool-fs-search`, pinned at
//! `841f76d3c51966375ebed9b25512ebce4ac02079`.
//!
//! Paths resolve against the workspace root and are confined to it for reads
//! and to the writable roots for mutations. Success values report the
//! canonical absolute path, like the oracle's `fs.processPath`.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if, clippy::if_same_then_else)]

mod edit;
mod patch;
mod patch_parse;
mod read;
mod search;
mod text;
mod write;

pub use edit::EditTool;
pub use patch::PatchTool;
pub use read::{READ_LIMIT, READ_MAX_BYTES, READ_MAX_LINE_LENGTH, ReadTool, STREAM_MIN_SIZE};
pub use search::{GLOB_MAX_RESULTS, GREP_MAX_LINE_BYTES, GREP_MAX_MATCHES, GlobTool, GrepTool};
pub use text::{LineEndings, canonical_path, normalize_line_endings, restore_line_endings};
pub use write::WriteTool;

use dsh_tools::ToolError;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// A resolved path: the absolute display spelling and its canonical identity.
#[derive(Clone, Debug)]
pub(crate) struct FsTarget {
    /// Absolute path spelling (parent traversal normalized, symlinks unresolved).
    pub(crate) display: PathBuf,
    /// Canonical identity used for I/O and success values.
    pub(crate) canonical: PathBuf,
}

impl FsTarget {
    pub(crate) fn display_string(&self) -> String {
        self.display.display().to_string()
    }

    pub(crate) fn canonical_string(&self) -> String {
        self.canonical.display().to_string()
    }
}

/// Filesystem roots and the mutation policy.
#[derive(Clone, Debug)]
pub struct Fs {
    working_dir: PathBuf,
    writable_roots: Vec<PathBuf>,
    write_fence: Option<Arc<dyn WriteFence>>,
}

/// A per-call mutation fence: the sandbox's write-root confinement.
///
/// The fence is a policy check in trusted code over a model-controlled path, NOT
/// a kernel boundary: the operations are the filesystem's own (`open`, `rename`)
/// and only the target path is untrusted, so canonicalize-then-contain is the
/// complete answer to this surface. Kernel-grade isolation of untrusted code
/// stays the shell's job.
///
/// Implemented by `dsh-fs-sandbox`; the tool layer maps its coded refusal to the
/// model-facing `[sandbox: …]` marker.
pub trait WriteFence: Send + Sync + std::fmt::Debug {
    /// Check one mutation target and return the path the mutation must use.
    ///
    /// `display` is the caller-facing spelling and `canonical` the resolved
    /// target. An implementation re-resolves the target NOW — catching an
    /// ancestor symlink swapped since it was resolved — and returns that fresh
    /// path, so the checked identity is the mutated one.
    ///
    /// # Errors
    ///
    /// The coded refusal (`FS_SANDBOX_DENIED` for a sandbox policy denial).
    fn check(&self, display: &str, canonical: &Path) -> Result<PathBuf, ToolError>;
}

impl Fs {
    /// Build a filesystem rooted at `working_dir`.
    pub fn new(working_dir: impl AsRef<Path>) -> Result<Self, ToolError> {
        let working_dir = text::canonical_path(working_dir.as_ref()).map_err(|error| {
            ToolError::new(
                "FS_NOT_FOUND",
                format!("cannot resolve working directory: {error}"),
            )
        })?;
        Ok(Self {
            writable_roots: vec![working_dir.clone()],
            working_dir,
            write_fence: None,
        })
    }

    /// Fence every mutation through one sandbox policy seam.
    #[must_use]
    pub fn with_write_fence(mut self, fence: Arc<dyn WriteFence>) -> Self {
        self.write_fence = Some(fence);
        self
    }

    /// Add one additional writable root (`--add-dir`).
    pub fn with_writable_root(mut self, root: impl AsRef<Path>) -> Result<Self, ToolError> {
        let root = text::canonical_path(root.as_ref()).map_err(|error| {
            ToolError::new(
                "FS_NOT_FOUND",
                format!("cannot resolve writable root: {error}"),
            )
        })?;
        self.writable_roots.push(root);
        Ok(self)
    }

    /// Working directory.
    #[must_use]
    pub fn working_dir(&self) -> &Path {
        &self.working_dir
    }

    /// Display a path relative to the workspace when possible.
    #[must_use]
    pub fn display(&self, path: &Path) -> String {
        path.strip_prefix(&self.working_dir)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    fn candidate(&self, path: &str) -> PathBuf {
        let path = Path::new(path);
        if path.is_absolute() {
            normalize(path)
        } else {
            normalize(&self.working_dir.join(path))
        }
    }

    /// Resolve a read path inside the working directory.
    pub fn resolve_read(&self, path: &str) -> Result<PathBuf, ToolError> {
        Ok(self.resolve_read_target(path)?.canonical)
    }

    /// Resolve a read path, keeping both the display spelling and canonical identity.
    pub(crate) fn resolve_read_target(&self, path: &str) -> Result<FsTarget, ToolError> {
        if path.trim().is_empty() {
            return Err(ToolError::new(
                "FS_NOT_FOUND",
                "file_path must be a non-empty string",
            ));
        }
        let candidate = self.candidate(path);
        if !candidate.starts_with(&self.working_dir) {
            return Err(ToolError::new(
                "FS_PERMISSION_DENIED",
                format!("path {} is outside the workspace", candidate.display()),
            ));
        }
        let canonical = match canonical_path(&candidate) {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => candidate.clone(),
            Err(error) => return Err(text::io_error("read", &candidate, &error)),
        };
        if !canonical.starts_with(&self.working_dir) {
            return Err(ToolError::new(
                "FS_PERMISSION_DENIED",
                format!("path {} escapes the workspace", candidate.display()),
            ));
        }
        Ok(FsTarget {
            display: candidate,
            canonical,
        })
    }

    /// Resolve a write path inside a writable root.
    pub fn resolve_write(&self, path: &str) -> Result<PathBuf, ToolError> {
        Ok(self.resolve_write_target(path)?.canonical)
    }

    /// Resolve a write path, keeping both spellings.
    pub(crate) fn resolve_write_target(&self, path: &str) -> Result<FsTarget, ToolError> {
        if path.trim().is_empty() {
            return Err(ToolError::new(
                "FS_NOT_FOUND",
                "file_path must be a non-empty string",
            ));
        }
        let candidate = self.candidate(path);
        if candidate.file_name().is_none() {
            return Err(ToolError::new(
                "FS_INVALID_PATH",
                "write path must name a file",
            ));
        }
        // Compare the physical spelling when the target or its parent exists.
        // On Windows a canonical root carries a `\\?\` prefix and the long
        // form of any 8.3 component (`RUNNER~1`), while the model-supplied
        // candidate keeps the short spelling; checking only the lexical
        // candidate rejects a legitimate extra writable root.
        let canonical = canonical_for_write(&candidate);
        if !self
            .writable_roots
            .iter()
            .any(|root| candidate.starts_with(root) || canonical.starts_with(root))
        {
            return Err(ToolError::new(
                "FS_PERMISSION_DENIED",
                format!("path {} is outside the writable roots", candidate.display()),
            ));
        }
        // The sandbox fence runs on the FRESH canonical path and returns the
        // path the mutation must use, so a fenced mutation never writes a
        // target the fence did not check.
        let canonical = match &self.write_fence {
            Some(fence) => fence.check(&candidate.display().to_string(), &canonical)?,
            None => canonical,
        };
        Ok(FsTarget {
            display: candidate,
            canonical,
        })
    }
}

/// Normalize a path lexically: drop `.` components and resolve `..` by parent.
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

/// Canonicalize a path for a target that may not exist yet, resolving the
/// nearest existing ancestor and re-appending the missing suffix.
fn canonical_for_write(path: &Path) -> PathBuf {
    if let Ok(canonical) = canonical_path(path) {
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
        if let Ok(canonical) = canonical_path(ancestor) {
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

pub(crate) fn invalid_arguments(message: impl Into<String>) -> ToolError {
    ToolError::new(
        "INVALID_ARGS",
        format!("invalid arguments: {}", message.into()),
    )
}

/// Register the standard filesystem tools.
pub fn register_tools(registry: &mut dsh_tools::ToolRegistry, fs: Arc<Fs>) -> Result<(), String> {
    registry.register(Arc::new(ReadTool::new(fs.clone())))?;
    registry.register(Arc::new(WriteTool::new(fs.clone())))?;
    registry.register(Arc::new(EditTool::new(fs.clone())))?;
    registry.register(Arc::new(PatchTool::new(fs.clone())))?;
    registry.register(Arc::new(GlobTool::new(fs.clone())))?;
    registry.register(Arc::new(GrepTool::new(fs)))?;
    Ok(())
}

pub(crate) fn text_output(text: String) -> Vec<Value> {
    vec![json!({"type": "text", "text": text})]
}

#[cfg(test)]
mod tests;
