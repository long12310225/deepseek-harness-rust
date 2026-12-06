//! Atomic file replacement and writer coordination for the settings document.
//!
//! The workspace has no shared atomic-write crate, so this module carries the
//! same primitive `dsh-credentials` carries (a random-suffix sibling opened with
//! exclusive create, then a rename over the target, serialized by a
//! `<file>.lock` sibling that records the holder's PID). Stale-holder takeover
//! is probed on Linux only, through `/proc`; every other platform waits out the
//! deadline instead.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::error::{SettingsError, codes};

/// Retry cadence for a contended lock: a robustness invariant of the write
/// protocol, not a deployment tunable.
const LOCK_RETRY_INITIAL_MS: u64 = 20;
const LOCK_RETRY_MAX_MS: u64 = 200;

/// Bounded rename retries for transient Windows interference.
const RENAME_RETRY_INITIAL_MS: u64 = 20;
const RENAME_RETRY_MAX_MS: u64 = 200;
const RENAME_RETRY_LIMIT: u32 = 8;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replace `filename` with `contents` in one atomic step.
///
/// # Errors
///
/// Fails when the parent cannot be created, the temp sibling cannot be written,
/// or the rename fails; a failed write never leaves a partially written target.
pub fn write_file_atomic(filename: &Path, contents: &str) -> Result<(), SettingsError> {
    let parent = filename.parent().unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        fs::create_dir_all(parent)
            .map_err(|error| SettingsError::io(parent, "create the parent of", &error))?;
    }
    let temp = sibling_temp_path(filename);
    let result = (|| -> Result<(), SettingsError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .map_err(|error| SettingsError::io(&temp, "create", &error))?;
        file.write_all(contents.as_bytes())
            .map_err(|error| SettingsError::io(&temp, "write", &error))?;
        file.sync_all()
            .map_err(|error| SettingsError::io(&temp, "flush", &error))?;
        drop(file);
        rename_atomic(&temp, filename)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Rename the completed temp over the target, retrying transient Windows
/// failures that a scanner or indexer can cause.
fn rename_atomic(temp: &Path, filename: &Path) -> Result<(), SettingsError> {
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
                    return Err(SettingsError::io(filename, "replace", &error));
                }
            }
        }
        retries += 1;
        std::thread::sleep(Duration::from_millis(delay));
        delay = (delay * 2).min(RENAME_RETRY_MAX_MS);
    }
}

/// A random-suffix sibling in the target's directory.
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
struct FileLock {
    path: PathBuf,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Hold the cross-process writer lock for `filename` around one operation.
///
/// # Errors
///
/// Fails with `SETTINGS_LOCK_TIMEOUT` when the lock is still held at the
/// deadline, and with `SETTINGS_IO` for any other filesystem failure.
pub fn with_file_lock<T>(
    filename: &Path,
    wait: Duration,
    operation: impl FnOnce() -> Result<T, SettingsError>,
) -> Result<T, SettingsError> {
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
            Err(error) => return Err(SettingsError::io(&path, "lock", &error)),
        }
        if Instant::now() >= deadline {
            return Err(SettingsError::new(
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

/// Remove the lock when its recorded holder is proven gone (Linux only).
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
