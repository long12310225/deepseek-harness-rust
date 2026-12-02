//! Atomic file replacement and cross-process writer coordination.
//!
//! The Rust workspace has no shared atomic-write crate yet, so this module is a
//! local port of the oracle's `packages/util/atomic-write` primitive, kept
//! deliberately small: write a random-suffix sibling opened with exclusive
//! create and the caller's mode, then rename it over the target, so readers see
//! either the old or the new complete content. Writers serialize through a
//! `<file>.lock` sibling that records the holder's PID.
//!
//! Not ported, with the oracle behavior recorded: crash durability (`fsync` is
//! out of scope there too), and stale-holder takeover on non-Linux hosts. On
//! Linux the takeover probe reads `/proc/<pid>`; every other platform only
//! waits out the deadline, so a writer that died while holding the lock leaves
//! the document writable again only after an operator removes `<file>.lock`.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::error::{CredentialsError, codes};

/// How long a contender waits when the caller states no limit.
pub const DEFAULT_LOCK_WAIT_MS: u64 = 2_000;

/// Retry cadence for a contended lock: robustness invariants of the write
/// protocol, not deployment tunables.
const LOCK_RETRY_INITIAL_MS: u64 = 20;
const LOCK_RETRY_MAX_MS: u64 = 200;

/// Bounded rename retries for transient Windows interference.
const RENAME_RETRY_INITIAL_MS: u64 = 20;
const RENAME_RETRY_MAX_MS: u64 = 200;
const RENAME_RETRY_LIMIT: u32 = 8;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replace `filename` with `contents` in one atomic step, creating parent
/// directories at `dir_mode` when given.
///
/// # Errors
///
/// Fails when the temp sibling, the rename, or the parent creation fails. A
/// failed write never leaves a partially written target.
pub fn write_file_atomic(
    filename: &Path,
    contents: &str,
    mode: Option<u32>,
    dir_mode: Option<u32>,
) -> Result<(), CredentialsError> {
    let parent = filename.parent().unwrap_or_else(|| Path::new("."));
    create_dir_all(parent, dir_mode)?;
    let temp = sibling_temp_path(filename);
    let result = (|| -> Result<(), CredentialsError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = options
            .open(&temp)
            .map_err(|error| CredentialsError::io(&temp, "create", &error))?;
        file.write_all(contents.as_bytes())
            .map_err(|error| CredentialsError::io(&temp, "write", &error))?;
        file.sync_all()
            .map_err(|error| CredentialsError::io(&temp, "flush", &error))?;
        drop(file);
        set_mode(&temp, mode)?;
        rename_atomic(&temp, filename)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Create `dir` and every missing ancestor, applying `mode` to the
/// directories this call creates.
fn create_dir_all(dir: &Path, mode: Option<u32>) -> Result<(), CredentialsError> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(mode.unwrap_or(0o700));
    }
    #[cfg(not(unix))]
    let _ = mode;
    builder
        .create(dir)
        .map_err(|error| CredentialsError::io(dir, "create the parent of", &error))
}

/// Stamp `mode` on a freshly created file.
fn set_mode(path: &Path, mode: Option<u32>) -> Result<(), CredentialsError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = mode.unwrap_or(0o600);
        let permissions = fs::Permissions::from_mode(mode);
        fs::set_permissions(path, permissions)
            .map_err(|error| CredentialsError::io(path, "set the mode of", &error))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Rename the completed temp over the target, retrying transient Windows
/// failures that a scanner or indexer can cause.
fn rename_atomic(temp: &Path, filename: &Path) -> Result<(), CredentialsError> {
    let mut delay = RENAME_RETRY_INITIAL_MS;
    let mut retries = 0;
    loop {
        match fs::rename(temp, filename) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let transient = cfg!(windows)
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Other
                    );
                if !transient || retries >= RENAME_RETRY_LIMIT {
                    return Err(CredentialsError::io(filename, "replace", &error));
                }
            }
        }
        retries += 1;
        std::thread::sleep(Duration::from_millis(delay));
        delay = (delay * 2).min(RENAME_RETRY_MAX_MS);
    }
}

/// A random-suffix sibling in the target's directory, so the rename stays on
/// one filesystem and cannot follow a planted symlink.
fn sibling_temp_path(filename: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let base = filename
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_owned());
    filename.with_file_name(format!(
        "{base}.{nanos:x}{:x}{counter:x}.tmp",
        std::process::id()
    ))
}

/// The `<file>.lock` sibling a writer creates.
#[must_use]
pub fn lock_path(filename: &Path) -> PathBuf {
    let mut name = filename.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// One acquired writer lock; releasing it removes the lock file.
#[derive(Debug)]
pub struct FileLock {
    path: PathBuf,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Hold the cross-process writer lock for `filename` around one operation.
///
/// The lock is a `wx`-created sibling recording the holder's PID. Contention
/// backs off exponentially and times out after `wait`; on Linux a lock whose
/// recorded holder no longer exists is taken over.
///
/// # Errors
///
/// Fails with `CREDENTIALS_LOCK_TIMEOUT` when the lock is still held at the
/// deadline, and with `CREDENTIALS_IO` for any other filesystem failure.
pub fn with_file_lock<T>(
    filename: &Path,
    wait: Duration,
    operation: impl FnOnce() -> Result<T, CredentialsError>,
) -> Result<T, CredentialsError> {
    let path = lock_path(filename);
    let deadline = Instant::now() + wait;
    let mut delay = LOCK_RETRY_INITIAL_MS;
    loop {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let _ = writeln!(file, "{}", std::process::id());
                let _ = file.sync_all();
                drop(file);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if take_over_exited_lock(&path) {
                    continue;
                }
            }
            Err(error) => return Err(CredentialsError::io(&path, "lock", &error)),
        }
        if Instant::now() >= deadline {
            return Err(CredentialsError::new(
                codes::LOCK_TIMEOUT,
                format!(
                    "atomic-write: timed out waiting for the writer lock at {}",
                    path.display()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(delay));
        delay = (delay * 2).min(LOCK_RETRY_MAX_MS);
    }
    let lock = FileLock { path };
    let result = operation();
    drop(lock);
    result
}

/// Remove the lock when its recorded holder is proven gone.
///
/// Only Linux is probed, through `/proc`; every other platform reports "not
/// proven gone" and keeps waiting.
fn take_over_exited_lock(path: &Path) -> bool {
    let Ok(record) = fs::read_to_string(path) else {
        return false;
    };
    let Some(pid) = record
        .trim_end_matches('\n')
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid > 0 && *pid != std::process::id())
    else {
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        if Path::new("/proc").join(pid.to_string()).exists() {
            return false;
        }
        fs::remove_file(path).is_ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        false
    }
}
