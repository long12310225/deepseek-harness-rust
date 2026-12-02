//! Local filesystem mechanics shared by the model-facing tools: UTF-8 text
//! reads with binary rejection, line-ending normalization, bounded diff
//! bases, and atomic publication.

use crate::{FsTarget, ToolError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Line ending style detected before LF normalization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEndings {
    /// Unix line endings.
    Lf,
    /// Windows line endings.
    Crlf,
}

/// Inclusive byte cap on the retained contextual-diff basis (the local
/// backend's default `diffBasisMaxBytes`).
pub(crate) const DIFF_BASIS_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// NUL bytes in this leading sample classify a file as binary.
const BINARY_SAMPLE_BYTES: usize = 8192;

/// Canonicalize `path` and strip the Windows verbatim prefix so the result is a
/// normal absolute path, matching the oracle's `processPath` spelling.
pub fn canonical_path(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        let text = canonical.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{rest}")));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(canonical)
}

fn is_not_found(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Render a stable model-facing diagnostic for one filesystem operation.
pub(crate) fn io_error(operation: &str, display: &Path, error: &std::io::Error) -> ToolError {
    let path = display.display();
    if is_not_found(error) {
        return ToolError::new(
            "FS_NOT_FOUND",
            format!("cannot {operation} \"{path}\": not found"),
        );
    }
    match error.kind() {
        ErrorKind::PermissionDenied => ToolError::new(
            "FS_PERMISSION_DENIED",
            format!("cannot {operation} \"{path}\": permission denied"),
        ),
        ErrorKind::IsADirectory => ToolError::new(
            "FS_NOT_REGULAR_FILE",
            format!("cannot {operation} \"{path}\": not a regular file"),
        ),
        _ => ToolError::new(
            "FS_IO_ERROR",
            format!("cannot {operation} \"{path}\": {error}"),
        ),
    }
}

/// Require a regular file, mapping absence and non-file targets to the stable
/// filesystem codes.
pub(crate) fn stat_regular(
    target: &FsTarget,
    operation: &str,
) -> Result<std::fs::Metadata, ToolError> {
    let metadata = std::fs::metadata(&target.canonical)
        .map_err(|error| io_error(operation, &target.display, &error))?;
    if !metadata.is_file() {
        return Err(ToolError::new(
            "FS_NOT_REGULAR_FILE",
            format!(
                "cannot {operation} \"{}\": not a regular file",
                target.display.display()
            ),
        ));
    }
    Ok(metadata)
}

fn decode_utf8(bytes: Vec<u8>, operation: &str, display: &Path) -> Result<String, ToolError> {
    String::from_utf8(bytes).map_err(|_| {
        ToolError::new(
            "FS_NOT_TEXT",
            format!(
                "cannot {operation} \"{}\": invalid UTF-8 text",
                display.display()
            ),
        )
    })
}

fn has_binary_sample(bytes: &[u8]) -> bool {
    let end = BINARY_SAMPLE_BYTES.min(bytes.len());
    bytes[..end].contains(&0)
}

/// Read a whole regular UTF-8 text file. Rejects non-regular files, invalid
/// UTF-8, and NUL-byte binary samples.
pub(crate) fn read_whole_text(target: &FsTarget, operation: &str) -> Result<String, ToolError> {
    stat_regular(target, operation)?;
    let bytes = std::fs::read(&target.canonical)
        .map_err(|error| io_error(operation, &target.display, &error))?;
    if has_binary_sample(&bytes) {
        return Err(ToolError::new(
            "FS_NOT_TEXT",
            format!(
                "cannot {operation} \"{}\": binary file",
                target.display.display()
            ),
        ));
    }
    decode_utf8(bytes, operation, &target.display)
}

/// Read a file for editing: reject binaries anywhere in the file, return
/// LF-normalized text plus the original line-ending style for write-back.
pub(crate) fn read_for_edit(target: &FsTarget) -> Result<(String, LineEndings), ToolError> {
    stat_regular(target, "edit")?;
    let bytes = std::fs::read(&target.canonical)
        .map_err(|error| io_error("edit", &target.display, &error))?;
    if bytes.contains(&0) {
        return Err(ToolError::new(
            "FS_NOT_TEXT",
            format!("cannot edit \"{}\": binary file", target.display.display()),
        ));
    }
    let raw = decode_utf8(bytes, "edit", &target.display)?;
    let line_endings = detect_line_endings(&raw);
    Ok((normalize_line_endings(&raw), line_endings))
}

/// Collapse CRLF to LF, the canonical in-memory form for edits and diff bases.
#[must_use]
pub fn normalize_line_endings(content: &str) -> String {
    content.replace("\r\n", "\n")
}

/// Convert LF-normalized content back to the original file's line-ending style.
#[must_use]
pub fn restore_line_endings(content: &str, line_endings: LineEndings) -> String {
    match line_endings {
        LineEndings::Lf => content.to_owned(),
        LineEndings::Crlf => normalize_line_endings(content).replace('\n', "\r\n"),
    }
}

fn detect_line_endings(raw: &str) -> LineEndings {
    let sample: String = raw.chars().take(4096).collect();
    let crlf = sample.matches("\r\n").count();
    let lf = sample.matches('\n').count().saturating_sub(crlf);
    if crlf > lf {
        LineEndings::Crlf
    } else {
        LineEndings::Lf
    }
}

/// Best-effort contextual-diff basis: `None` for absence, binaries, invalid
/// UTF-8, or a file at/above the diff-basis limit.
pub(crate) fn read_text_for_diff(target: &FsTarget) -> Option<String> {
    let metadata = std::fs::metadata(&target.canonical).ok()?;
    if !metadata.is_file() || metadata.len() >= DIFF_BASIS_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(&target.canonical).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    Some(normalize_line_endings(&text))
}

/// POSIX mode of an existing file, when the platform exposes one.
pub(crate) fn file_mode(metadata: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: Option<u32>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = mode {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: Option<u32>) -> std::io::Result<()> {
    Ok(())
}

/// Atomically publish `content` at `target`, creating missing parent
/// directories and preserving an existing file's POSIX mode.
///
/// The staged file is written and synced in a private staging directory beside
/// the destination, then renamed over it. Windows has no safe replace primitive
/// in std, so an existing destination is removed before the rename there.
pub(crate) fn write_file_atomic(
    target: &FsTarget,
    content: &str,
    mode: Option<u32>,
) -> Result<(), ToolError> {
    let display = &target.display;
    let directory = target
        .canonical
        .parent()
        .ok_or_else(|| write_message(display, "destination has no parent directory"))?;
    std::fs::create_dir_all(directory).map_err(|error| write_error(display, &error))?;
    let file_name = target
        .canonical
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let unique = format!(
        ".{file_name}.{}.{}.tmpdir",
        std::process::id(),
        next_staging_id()
    );
    let staging = directory.join(unique);
    std::fs::create_dir(&staging).map_err(|error| write_error(display, &error))?;
    let staged_file = staging.join(&file_name);
    let outcome = (|| -> Result<(), ToolError> {
        std::fs::write(&staged_file, content).map_err(|error| write_error(display, &error))?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&staged_file)
            .map_err(|error| write_error(display, &error))?;
        file.sync_all()
            .map_err(|error| write_error(display, &error))?;
        #[cfg(unix)]
        let effective_mode = Some(mode.unwrap_or(0o600));
        #[cfg(not(unix))]
        let effective_mode = mode;
        set_mode(&staged_file, effective_mode).map_err(|error| write_error(display, &error))?;
        #[cfg(windows)]
        if target.canonical.exists() {
            std::fs::remove_file(&target.canonical)
                .map_err(|error| write_error(display, &error))?;
        }
        std::fs::rename(&staged_file, &target.canonical)
            .map_err(|error| write_error(display, &error))
    })();
    let _ = std::fs::remove_dir_all(&staging);
    outcome
}

fn next_staging_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn write_error(display: &Path, error: &std::io::Error) -> ToolError {
    let path = display.display();
    match error.kind() {
        ErrorKind::PermissionDenied => ToolError::new(
            "FS_PERMISSION_DENIED",
            format!("cannot write \"{path}\": permission denied"),
        ),
        _ => ToolError::new("FS_IO_ERROR", format!("cannot write \"{path}\": {error}")),
    }
}

fn write_message(display: &Path, message: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        "FS_IO_ERROR",
        format!("cannot write \"{}\": {message}", display.display()),
    )
}

/// Remove one regular file.
pub(crate) fn remove_file(target: &FsTarget) -> Result<(), ToolError> {
    std::fs::remove_file(&target.canonical).map_err(|error| {
        let code = if error.kind() == ErrorKind::PermissionDenied {
            "FS_PERMISSION_DENIED"
        } else {
            "FS_IO_ERROR"
        };
        ToolError::new(
            code,
            format!("cannot delete \"{}\": {error}", target.display.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_endings_round_trip() {
        assert_eq!(normalize_line_endings("a\r\nb\r\n"), "a\nb\n");
        assert_eq!(
            restore_line_endings("a\nb\n", LineEndings::Crlf),
            "a\r\nb\r\n"
        );
        assert_eq!(
            restore_line_endings("a\r\nb\n", LineEndings::Crlf),
            "a\r\nb\r\n"
        );
        assert_eq!(restore_line_endings("a\n", LineEndings::Lf), "a\n");
    }
}
