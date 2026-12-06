//! Application-owned temporary exports and borrowed files for native dragging.
//!
//! Ports `apps/desktop/src/file-drag-files.ts`. Temporary exports live under a
//! private directory and are removed after a delivered file's read grace; a
//! borrowed file is never deleted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

use crate::native::file_drag::{DragFileName, resolve_drag_file_name};

/// Aggregate temporary bytes, including incomplete writes.
pub const MAX_TOTAL_DRAG_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Native receivers may open the path after the drag starts.
pub const DELIVERED_FILE_RETENTION_MS: u64 = 60_000;

const UNAVAILABLE: &str = "File drag temporary storage unavailable";
const CLOSED: &str = "File transfer closed";

struct DragFile {
    directory: Option<PathBuf>,
    path: PathBuf,
    bytes: u64,
    ready: bool,
    used: bool,
}

#[derive(Default)]
struct State {
    files: HashMap<String, DragFile>,
    staged_bytes: u64,
    pending: usize,
    disposed: bool,
}

struct Inner {
    temporary_directory: PathBuf,
    retention: Duration,
    max_total_bytes: u64,
    state: Mutex<State>,
    settled: Notify,
}

/// Host callback that hands one prepared file to the native drag system.
pub trait NativeDragSink: Send + Sync {
    /// Start dragging one file.
    ///
    /// # Errors
    ///
    /// The shell's refusal or drag failure.
    fn start_drag(&self, file: &Path) -> Result<(), String>;
}

/// A shell that has no native drag bridge.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnsupportedNativeDrag;

impl NativeDragSink for UnsupportedNativeDrag {
    fn start_drag(&self, _file: &Path) -> Result<(), String> {
        Err("native file drag is not available in this shell".to_owned())
    }
}

/// Application-owned native drag preparation.
#[derive(Clone)]
pub struct DragFiles {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for DragFiles {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DragFiles")
            .field("temporary_directory", &self.inner.temporary_directory)
            .finish_non_exhaustive()
    }
}

impl DragFiles {
    /// Prepare exports under one OS temporary directory.
    #[must_use]
    pub fn new(temporary_directory: impl Into<PathBuf>) -> Self {
        Self::with_limit(
            temporary_directory,
            Duration::from_millis(DELIVERED_FILE_RETENTION_MS),
            MAX_TOTAL_DRAG_FILE_BYTES,
        )
    }

    /// Prepare exports with an explicit aggregate byte bound.
    #[must_use]
    pub fn with_limit(
        temporary_directory: impl Into<PathBuf>,
        retention: Duration,
        max_total_bytes: u64,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                temporary_directory: temporary_directory.into(),
                retention,
                max_total_bytes,
                state: Mutex::new(State::default()),
                settled: Notify::new(),
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Copy bytes into a private export.
    ///
    /// # Errors
    ///
    /// `File drag temporary storage unavailable` when the aggregate bound would
    /// be exceeded or the instance is disposed, `File transfer closed` when a
    /// dispose lands before the write, or the filesystem error.
    pub async fn prepare(&self, bytes: &[u8], naming: &DragFileName) -> Result<String, String> {
        {
            let mut state = self.state();
            if state.disposed
                || bytes.len() as u64
                    > self
                        .inner
                        .max_total_bytes
                        .saturating_sub(state.staged_bytes)
            {
                return Err(UNAVAILABLE.to_owned());
            }
            state.staged_bytes += bytes.len() as u64;
            state.pending += 1;
        }
        let result = self.write(bytes, naming).await;
        {
            let mut state = self.state();
            state.pending -= 1;
        }
        self.inner.settled.notify_waiters();
        result
    }

    async fn write(&self, bytes: &[u8], naming: &DragFileName) -> Result<String, String> {
        let directory = self
            .inner
            .temporary_directory
            .join(format!("dsh-file-drag-{}", uuid::Uuid::new_v4()));
        if let Err(error) = tokio::fs::create_dir(&directory).await {
            self.release_staged(bytes.len() as u64);
            return Err(error.to_string());
        }
        let name = resolve_drag_file_name(naming);
        let handle = uuid::Uuid::new_v4().to_string();
        let file = DragFile {
            directory: Some(directory.clone()),
            path: directory.join(name),
            bytes: bytes.len() as u64,
            ready: false,
            used: false,
        };
        self.state().files.insert(handle.clone(), file);
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let written = async {
            let mut opened = options
                .open(&directory.join(resolve_drag_file_name(naming)))
                .await?;
            tokio::io::AsyncWriteExt::write_all(&mut opened, bytes).await?;
            Ok::<(), std::io::Error>(())
        }
        .await;
        match written {
            Ok(()) => {
                let disposed = self.state().disposed;
                if disposed {
                    self.remove(&handle).await;
                    return Err(CLOSED.to_owned());
                }
                if let Some(file) = self.state().files.get_mut(&handle) {
                    file.ready = true;
                }
                Ok(handle)
            }
            Err(error) => {
                self.remove(&handle).await;
                Err(error.to_string())
            }
        }
    }

    fn release_staged(&self, bytes: u64) {
        let mut state = self.state();
        state.staged_bytes = state.staged_bytes.saturating_sub(bytes);
    }

    /// Register an authorized source without owning its content.
    ///
    /// # Errors
    ///
    /// `File transfer closed` once disposed.
    pub fn borrow(&self, path: impl Into<PathBuf>) -> Result<String, String> {
        let mut state = self.state();
        if state.disposed {
            return Err(CLOSED.to_owned());
        }
        let handle = uuid::Uuid::new_v4().to_string();
        state.files.insert(
            handle.clone(),
            DragFile {
                directory: None,
                path: path.into(),
                bytes: 0,
                ready: true,
                used: false,
            },
        );
        Ok(handle)
    }

    /// The path for a prepared handle, or `None` when it is not ready, is
    /// disposed, or is being released. The first retained take schedules the
    /// read grace.
    #[must_use]
    pub fn take(&self, handle: &str, retain: bool) -> Option<PathBuf> {
        let (path, schedule) = {
            let mut state = self.state();
            if state.disposed {
                return None;
            }
            let file = state.files.get_mut(handle)?;
            if !file.ready {
                return None;
            }
            let schedule = retain && !file.used;
            if schedule {
                file.used = true;
            }
            (file.path.clone(), schedule)
        };
        if schedule {
            let inner = Arc::clone(&self.inner);
            let handle = handle.to_owned();
            tokio::spawn(async move {
                tokio::time::sleep(inner.retention).await;
                remove_shared(&inner, &handle).await;
            });
        }
        Some(path)
    }

    /// Hand one ready handle to the native drag sink, retaining the file for
    /// the read grace.
    ///
    /// # Errors
    ///
    /// `File transfer closed` for an unknown/disposed handle, or the sink's
    /// refusal.
    pub fn take_for_native_drag(
        &self,
        handle: &str,
        sink: &dyn NativeDragSink,
    ) -> Result<PathBuf, String> {
        let path = self.take(handle, true).ok_or_else(|| CLOSED.to_owned())?;
        sink.start_drag(&path)?;
        Ok(path)
    }

    /// Release an unused preparation immediately; a used export keeps its read
    /// grace.
    pub async fn release(&self, handle: &str) {
        let used = self.state().files.get(handle).is_none_or(|file| file.used);
        if used {
            return;
        }
        self.remove(handle).await;
    }

    async fn remove(&self, handle: &str) {
        remove_shared(&self.inner, handle).await;
    }

    /// Stop preparation, wait for in-flight writes, and remove every tracked
    /// export. Removal failures are retried once and otherwise ignored, matching
    /// the shell's best-effort cleanup.
    pub async fn dispose(&self) {
        {
            self.state().disposed = true;
        }
        loop {
            let notified = self.inner.settled.notified();
            if self.state().pending == 0 {
                break;
            }
            notified.await;
        }
        let handles: Vec<String> = self.state().files.keys().cloned().collect();
        for handle in handles {
            remove_shared(&self.inner, &handle).await;
        }
    }
}

async fn remove_shared(inner: &Arc<Inner>, handle: &str) {
    let file = {
        let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(file) = state.files.remove(handle) else {
            return;
        };
        state.staged_bytes = state.staged_bytes.saturating_sub(file.bytes);
        file
    };
    if let Some(directory) = file.directory {
        let _ = tokio::fs::remove_dir_all(directory).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naming(name: &str, media_type: &str) -> DragFileName {
        DragFileName {
            name: Some(name.to_owned()),
            media_type: media_type.to_owned(),
            output_extension: None,
        }
    }

    #[tokio::test]
    async fn prepares_a_sanitized_export_and_removes_it_after_the_grace() {
        let directory = tempfile::tempdir().expect("tempdir");
        let files = DragFiles::with_limit(directory.path(), Duration::from_millis(40), 1 << 20);
        let handle = files
            .prepare(b"hello", &naming("../../report.png", "application/pdf"))
            .await
            .expect("prepare");
        let path = files.take(&handle, true).expect("take");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("_.._report.pdf")
        );
        assert_eq!(tokio::fs::read(&path).await.expect("read"), b"hello");
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(!path.exists());
    }

    struct RecordingSink(Mutex<Vec<PathBuf>>);

    impl NativeDragSink for RecordingSink {
        fn start_drag(&self, file: &Path) -> Result<(), String> {
            self.0.lock().unwrap().push(file.to_path_buf());
            Ok(())
        }
    }

    struct FailingSink;

    impl NativeDragSink for FailingSink {
        fn start_drag(&self, _file: &Path) -> Result<(), String> {
            Err("drag denied".to_owned())
        }
    }

    #[tokio::test]
    async fn hands_a_prepared_file_to_the_native_sink() {
        let directory = tempfile::tempdir().expect("tempdir");
        let files = DragFiles::with_limit(directory.path(), Duration::from_secs(60), 1 << 20);
        let handle = files
            .prepare(b"x", &naming("report.pdf", "application/pdf"))
            .await
            .expect("prepare");
        let sink = RecordingSink(Mutex::new(Vec::new()));
        let path = files.take_for_native_drag(&handle, &sink).expect("drag");
        assert_eq!(*sink.0.lock().unwrap(), vec![path.clone()]);
        assert!(path.exists());
        assert_eq!(
            files
                .take_for_native_drag("missing", &sink)
                .expect_err("closed"),
            CLOSED
        );
        let error = files
            .take_for_native_drag(&handle, &FailingSink)
            .expect_err("sink refusal");
        assert_eq!(error, "drag denied");
        assert_eq!(
            UnsupportedNativeDrag
                .start_drag(Path::new("/tmp/x"))
                .expect_err("unsupported"),
            "native file drag is not available in this shell"
        );
    }

    #[tokio::test]
    async fn releases_an_unused_export_immediately() {
        let directory = tempfile::tempdir().expect("tempdir");
        let files = DragFiles::with_limit(directory.path(), Duration::from_secs(60), 1 << 20);
        let handle = files
            .prepare(b"x", &naming("report.pdf", "application/pdf"))
            .await
            .expect("prepare");
        let path = files.take(&handle, false).expect("take");
        files.release(&handle).await;
        assert!(!path.exists());
        assert!(files.take(&handle, true).is_none());
    }

    #[tokio::test]
    async fn never_deletes_a_borrowed_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let source = directory.path().join("source.bin");
        tokio::fs::write(&source, b"borrowed").await.expect("write");
        let files = DragFiles::with_limit(directory.path(), Duration::from_millis(40), 1 << 20);
        let handle = files.borrow(&source).expect("borrow");
        assert_eq!(files.take(&handle, true), Some(source.clone()));
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(tokio::fs::read(&source).await.expect("read"), b"borrowed");
        assert!(files.take(&handle, true).is_none());
    }

    #[tokio::test]
    async fn bounds_aggregate_bytes_and_refuses_after_dispose() {
        let directory = tempfile::tempdir().expect("tempdir");
        let files = DragFiles::with_limit(directory.path(), Duration::from_secs(60), 4);
        let first = files
            .prepare(b"abc", &naming("a.pdf", "application/pdf"))
            .await
            .expect("first");
        assert_eq!(
            files
                .prepare(b"de", &naming("b.pdf", "application/pdf"))
                .await,
            Err("File drag temporary storage unavailable".to_owned())
        );
        let path = files.take(&first, false).expect("take");
        files.release(&first).await;
        assert!(!path.exists());
        let second = files
            .prepare(b"abcd", &naming("c.pdf", "application/pdf"))
            .await
            .expect("second");
        files.dispose().await;
        assert!(files.take(&second, true).is_none());
        assert_eq!(
            files
                .prepare(b"x", &naming("d.pdf", "application/pdf"))
                .await,
            Err("File drag temporary storage unavailable".to_owned())
        );
        assert_eq!(
            files.borrow(directory.path().join("x")),
            Err("File transfer closed".to_owned())
        );
    }
}
