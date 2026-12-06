//! Whole-file captures around file-tool edits, stored content-addressed under
//! the Session's temporary directory.
//!
//! Ports `capture.ts` without Node's asynchronous open/read/write calls; the
//! recorder runs these on its own thread when it needs to.

use sha1::{Digest, Sha1};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Bytes git inspects for a NUL byte before treating content as binary.
pub const BINARY_PROBE_BYTES: usize = 8_000;

/// One captured side of a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capture {
    /// No file at the path.
    Absent,
    /// A regular file larger than the configured cap; its content is not stored.
    Oversized,
    /// A stored copy, named by the SHA-1 of its bytes.
    File {
        /// Absolute content-addressed copy.
        file: PathBuf,
        /// Whether the first 8000 bytes hold a NUL.
        binary: bool,
    },
}

/// Store the current content of one path, capped at `max_bytes` inclusive.
///
/// # Errors
///
/// A path that cannot be opened or read for a reason other than absence, or a
/// copy that cannot be written.
pub fn capture_file(
    absolute: &Path,
    directory: &Path,
    max_bytes: usize,
) -> std::io::Result<Option<Capture>> {
    if absolute.is_dir() {
        return Ok(None);
    }
    let mut file = match File::open(absolute) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(Capture::Absent));
        }
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let limit = max_bytes.saturating_add(1);
    let mut bytes = Vec::new();
    Read::take(&mut file, limit as u64).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Ok(Some(Capture::Oversized));
    }
    let digest = Sha1::digest(&bytes);
    let mut name = String::with_capacity(40);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(name, "{byte:02x}");
    }
    std::fs::create_dir_all(directory)?;
    let copy = directory.join(name);
    match OpenOptions::new().write(true).create_new(true).open(&copy) {
        Ok(mut stored) => stored.write_all(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let probe = &bytes[..bytes.len().min(BINARY_PROBE_BYTES)];
    Ok(Some(Capture::File {
        file: copy,
        binary: probe.contains(&0),
    }))
}

/// Whether two captures are known to hold the same content. Unread oversized
/// sides never match anything, including each other.
#[must_use]
pub fn same_capture(left: &Capture, right: &Capture) -> bool {
    match (left, right) {
        (Capture::Absent, Capture::Absent) => true,
        (Capture::File { file: left, .. }, Capture::File { file: right, .. }) => left == right,
        _ => false,
    }
}
