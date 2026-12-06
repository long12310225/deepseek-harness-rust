//! Private, bounded, Session-owned files for converted and recalculated Office
//! outputs.
//!
//! Ports `packages/document/office-kit/src/outputs.ts`.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime};

use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

use crate::error::OfficeKitError;

/// Limits and location of the output store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputStoreOptions {
    /// Absolute directory owned by the store; created on first save.
    pub root: PathBuf,
    /// Milliseconds a saved file is kept before deletion.
    pub retention_ms: u64,
    /// Inclusive bytes across retained files.
    pub max_bytes: u64,
}

/// Sink for contained cleanup failures.
pub type Warn = Arc<dyn Fn(String) + Send + Sync>;

/// Keeps each saved output in its own private directory under a per-owner
/// directory.
#[derive(Clone)]
pub struct OutputStore {
    inner: Arc<Inner>,
}

struct Inner {
    options: OutputStoreOptions,
    warn: Warn,
    state: Mutex<State>,
    saving: Mutex<()>,
    disposed: AtomicBool,
    pending: AtomicUsize,
    pending_notify: Notify,
    #[cfg(test)]
    fail_removes: AtomicBool,
}

struct State {
    entries: IndexMap<PathBuf, Entry>,
    bytes: u64,
}

struct Entry {
    directory: PathBuf,
    owner: String,
    bytes: u64,
    removal: Arc<Mutex<()>>,
}

impl OutputStore {
    /// Open the store and sweep expired leftovers of earlier processes.
    ///
    /// # Errors
    ///
    /// The store is created even when the sweep fails; sweep failures are
    /// reported through `warn`. No construction failure is currently returned.
    pub async fn new(
        options: OutputStoreOptions,
        warn: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let store = Self {
            inner: Arc::new(Inner {
                options,
                warn: Arc::new(warn),
                state: Mutex::new(State {
                    entries: IndexMap::new(),
                    bytes: 0,
                }),
                saving: Mutex::new(()),
                disposed: AtomicBool::new(false),
                pending: AtomicUsize::new(0),
                pending_notify: Notify::new(),
                #[cfg(test)]
                fail_removes: AtomicBool::new(false),
            }),
        };
        store.inner.sweep_expired().await;
        store
    }

    /// The store's root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.inner.options.root
    }

    /// Bytes currently counted against the budget, including failed deletions.
    pub async fn retained_bytes(&self) -> u64 {
        self.inner.state.lock().await.bytes
    }

    /// Save one output for an owner.
    ///
    /// # Errors
    ///
    /// `output-too-large` when the file alone exceeds the budget, `unavailable`
    /// after disposal or when retained files whose deletion failed leave too
    /// little budget, and `io` for a write failure.
    pub async fn save(
        &self,
        owner: &str,
        name: &str,
        data: &[u8],
    ) -> Result<PathBuf, OfficeKitError> {
        let _saving = self.inner.saving.lock().await;
        if self.inner.disposed.load(Ordering::Acquire) {
            return Err(OfficeKitError::unavailable(
                "The document converter is unavailable.",
            ));
        }
        let bytes = data.len() as u64;
        if bytes > self.inner.options.max_bytes {
            return Err(OfficeKitError::output_too_large(format!(
                "The output exceeds the {}-byte output store limit.",
                self.inner.options.max_bytes
            )));
        }
        self.evict_for(bytes).await?;
        let directory = self
            .inner
            .options
            .root
            .join(owner_directory(owner))
            .join(Uuid::new_v4().to_string());
        let file_name = Path::new(name)
            .file_name()
            .unwrap_or_else(|| OsStr::new(""));
        let path = directory.join(file_name);
        let first = write_output(&directory, &path, data).await;
        if let Err(error) = first {
            if error.kind() != io::ErrorKind::NotFound {
                return Err(OfficeKitError::io(error));
            }
            // A concurrent release or another process's sweep removed the empty
            // owner directory before the write; recreate it once.
            write_output(&directory, &path, data)
                .await
                .map_err(OfficeKitError::io)?;
        }
        let retention = self.inner.options.retention_ms;
        let timer_path = path.clone();
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        drop(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(retention)).await;
            if let Some(inner) = weak.upgrade() {
                OutputStore { inner }.remove_path(&timer_path).await;
            }
        }));
        let mut state = self.inner.state.lock().await;
        state.bytes = state.bytes.saturating_add(bytes);
        state.entries.insert(
            path.clone(),
            Entry {
                directory,
                owner: owner.to_owned(),
                bytes,
                removal: Arc::new(Mutex::new(())),
            },
        );
        Ok(path)
    }

    /// Delete every file saved for an owner.
    pub async fn release(&self, owner: &str) -> Result<(), OfficeKitError> {
        self.tracked(self.release_now(owner)).await;
        Ok(())
    }

    /// Refuse further saves, wait for releases, and delete every saved file.
    pub async fn dispose(&self) {
        self.inner.disposed.store(true, Ordering::Release);
        let saving = self.inner.saving.lock().await;
        drop(saving);
        self.settle().await;
        let owners: BTreeSet<String> = {
            let state = self.inner.state.lock().await;
            state
                .entries
                .values()
                .map(|entry| entry.owner.clone())
                .collect()
        };
        for owner in owners {
            let _ = self.release(&owner).await;
        }
        self.settle().await;
    }

    async fn evict_for(&self, incoming: u64) -> Result<(), OfficeKitError> {
        let paths: Vec<PathBuf> = {
            let state = self.inner.state.lock().await;
            state.entries.keys().cloned().collect()
        };
        for path in paths {
            let over = {
                let state = self.inner.state.lock().await;
                state.bytes.saturating_add(incoming) > self.inner.options.max_bytes
            };
            if !over {
                break;
            }
            self.tracked(self.remove_path(&path)).await;
        }
        let state = self.inner.state.lock().await;
        if state.bytes.saturating_add(incoming) > self.inner.options.max_bytes {
            return Err(OfficeKitError::unavailable(
                "Earlier outputs could not be deleted to make room for this output.",
            ));
        }
        Ok(())
    }

    async fn release_now(&self, owner: &str) {
        let paths: Vec<PathBuf> = {
            let state = self.inner.state.lock().await;
            state
                .entries
                .iter()
                .filter(|(_, entry)| entry.owner == owner)
                .map(|(path, _)| path.clone())
                .collect()
        };
        for path in paths {
            self.tracked(self.remove_path(&path)).await;
        }
        let _ = tokio::fs::remove_dir(self.inner.options.root.join(owner_directory(owner))).await;
    }

    async fn remove_path(&self, path: &Path) -> bool {
        let (directory, removal) = {
            let state = self.inner.state.lock().await;
            let Some(entry) = state.entries.get(path) else {
                return true;
            };
            (entry.directory.clone(), Arc::clone(&entry.removal))
        };
        let _removal = removal.lock().await;
        {
            let state = self.inner.state.lock().await;
            if !state.entries.contains_key(path) {
                return true;
            }
        }
        match self.inner.remove_directory(&directory).await {
            Ok(()) => {
                let mut state = self.inner.state.lock().await;
                if let Some(entry) = state.entries.shift_remove(path) {
                    state.bytes = state.bytes.saturating_sub(entry.bytes);
                }
                true
            }
            Err(error) => {
                (self.inner.warn)(format!(
                    "office-kit: could not delete output {}: {error}",
                    path.display()
                ));
                false
            }
        }
    }

    async fn tracked<T>(&self, future: impl Future<Output = T>) -> T {
        self.inner.pending.fetch_add(1, Ordering::AcqRel);
        let output = future.await;
        self.inner.pending.fetch_sub(1, Ordering::AcqRel);
        self.inner.pending_notify.notify_waiters();
        output
    }

    async fn settle(&self) {
        loop {
            let notified = self.inner.pending_notify.notified();
            if self.inner.pending.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    }
}

impl Inner {
    async fn remove_directory(&self, directory: &Path) -> io::Result<()> {
        #[cfg(test)]
        if self.fail_removes.load(Ordering::Acquire) {
            return Err(io::Error::other("injected removal failure"));
        }
        match tokio::fs::remove_dir_all(directory).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn sweep_expired(&self) {
        let Some(cutoff) =
            SystemTime::now().checked_sub(Duration::from_millis(self.options.retention_ms))
        else {
            return;
        };
        for owner in generated_directories(&self.options.root, is_owner_directory).await {
            for output in generated_directories(&owner, is_output_directory).await {
                match tokio::fs::symlink_metadata(&output).await {
                    Ok(metadata) if metadata.file_type().is_dir() => match metadata.modified() {
                        Ok(modified) if modified < cutoff => {
                            if let Err(error) = self.remove_directory(&output).await {
                                (self.warn)(format!(
                                    "office-kit: could not sweep output {}: {error}",
                                    output.display()
                                ));
                            }
                        }
                        Ok(_) => {}
                        Err(error) => (self.warn)(format!(
                            "office-kit: could not sweep output {}: {error}",
                            output.display()
                        )),
                    },
                    Ok(_) => {}
                    Err(error) => (self.warn)(format!(
                        "office-kit: could not sweep output {}: {error}",
                        output.display()
                    )),
                }
            }
            let _ = tokio::fs::remove_dir(&owner).await;
        }
    }
}

async fn generated_directories(directory: &Path, matches: fn(&str) -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(mut read) = tokio::fs::read_dir(directory).await else {
        return found;
    };
    while let Ok(Some(entry)) = read.next_entry().await {
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if matches(name) {
            found.push(entry.path());
        }
    }
    found
}

async fn write_output(directory: &Path, path: &Path, data: &[u8]) -> io::Result<()> {
    let result = async {
        let mut builder = tokio::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(directory).await?;
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(path).await?;
        use tokio::io::AsyncWriteExt;
        file.write_all(data).await?;
        file.flush().await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_dir_all(directory).await;
    }
    result
}

fn owner_directory(owner: &str) -> String {
    let digest = Sha256::digest(owner.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    format!("session-{}", &hex[..24])
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn is_owner_directory(name: &str) -> bool {
    name.strip_prefix("session-")
        .is_some_and(|hex| hex.len() == 24 && hex.bytes().all(is_lower_hex))
}

fn is_output_directory(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || is_lower_hex(*byte))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    #[cfg(unix)]
    use std::time::SystemTime;

    use super::*;

    fn options(root: &Path, retention_ms: u64, max_bytes: u64) -> OutputStoreOptions {
        OutputStoreOptions {
            root: root.join("outputs"),
            retention_ms,
            max_bytes,
        }
    }

    fn warnings() -> (Warn, Arc<std::sync::Mutex<Vec<String>>>) {
        let messages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&messages);
        (
            Arc::new(move |message| sink.lock().expect("warnings").push(message)),
            messages,
        )
    }

    async fn store(root: &Path, retention_ms: u64, max_bytes: u64) -> OutputStore {
        let (warn, _) = warnings();
        OutputStore::new(options(root, retention_ms, max_bytes), move |message| {
            warn(message)
        })
        .await
    }

    #[tokio::test]
    async fn saves_owner_only_files_with_the_requested_name() {
        let directory = tempfile::tempdir().expect("temp");
        let store = store(directory.path(), 60_000, 8).await;
        let path = store
            .save("session/a", "../report.pdf", &[1, 2])
            .await
            .expect("saved");
        assert!(path.ends_with("report.pdf"));
        assert_eq!(std::fs::read(&path).expect("read"), vec![1, 2]);
        let root = store.root();
        assert_eq!(
            path.parent().and_then(Path::parent).and_then(Path::parent),
            Some(root)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("stat").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let directory_mode = std::fs::metadata(path.parent().expect("parent"))
                .expect("stat")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(directory_mode, 0o700);
        }
        store.dispose().await;
    }

    #[tokio::test]
    async fn evicts_oldest_files_to_stay_within_the_budget() {
        let directory = tempfile::tempdir().expect("temp");
        let store = store(directory.path(), 60_000, 8).await;
        let first = store.save("a", "one.pdf", &[0; 4]).await.expect("first");
        let second = store.save("a", "two.pdf", &[0; 4]).await.expect("second");
        let third = store.save("b", "three.pdf", &[0; 4]).await.expect("third");
        assert!(!first.exists());
        assert!(second.exists());
        assert!(third.exists());
        let too_large = store.save("a", "big.pdf", &[0; 9]).await.expect_err("big");
        assert_eq!(too_large.code, "output-too-large");
        let exact = store.save("a", "exact.pdf", &[0; 8]).await.expect("exact");
        assert!(exact.exists());
        assert_eq!(store.retained_bytes().await, 8);
        store.dispose().await;
    }

    #[tokio::test]
    async fn retention_expiry_deletes_a_file() {
        let directory = tempfile::tempdir().expect("temp");
        let store = store(directory.path(), 20, 8).await;
        let path = store.save("a", "one.pdf", &[1]).await.expect("saved");
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(!path.exists());
        assert_eq!(store.retained_bytes().await, 0);
        store.dispose().await;
    }

    #[tokio::test]
    async fn release_disposes_the_rest_and_refuses_later_saves() {
        let directory = tempfile::tempdir().expect("temp");
        let store = store(directory.path(), 60_000, 8).await;
        let a = store.save("a", "a.pdf", &[1]).await.expect("a");
        let b = store.save("b", "b.pdf", &[1]).await.expect("b");
        let (first, second) = tokio::join!(store.release("a"), store.release("a"));
        first.expect("release");
        second.expect("release");
        assert!(!a.exists());
        assert!(!a.parent().and_then(Path::parent).expect("owner").exists());
        assert!(b.exists());
        store.release("missing").await.expect("missing");
        store.dispose().await;
        assert!(!b.exists());
        let late = store
            .save("a", "late.pdf", &[1])
            .await
            .expect_err("disposed");
        assert_eq!(late.code, "unavailable");
    }

    #[tokio::test]
    async fn failed_writes_remove_the_private_directory() {
        let directory = tempfile::tempdir().expect("temp");
        let store = store(directory.path(), 60_000, 8).await;
        store.save("a", "", &[1]).await.expect_err("empty name");
        let owner = std::fs::read_dir(store.root())
            .expect("root")
            .next()
            .expect("owner")
            .expect("entry")
            .path();
        assert!(std::fs::read_dir(owner).expect("owner").next().is_none());
        store.save("a", "ok.pdf", &[1]).await.expect("later save");
        store.dispose().await;
    }

    #[tokio::test]
    async fn failed_deletions_stay_in_the_budget_and_retry_later() {
        let directory = tempfile::tempdir().expect("temp");
        let (warn, messages) = warnings();
        let store = OutputStore::new(options(directory.path(), 60_000, 8), move |message| {
            warn(message)
        })
        .await;
        let first = store.save("a", "one.pdf", &[0; 4]).await.expect("first");
        store.save("a", "two.pdf", &[0; 4]).await.expect("second");
        store.inner.fail_removes.store(true, Ordering::Release);
        let error = store
            .save("b", "three.pdf", &[0; 4])
            .await
            .expect_err("no room");
        assert_eq!(error.code, "unavailable");
        assert!(messages.lock().expect("warnings").iter().any(|message| {
            message.contains(&format!("could not delete output {}", first.display()))
        }));
        store.inner.fail_removes.store(false, Ordering::Release);
        let third = store.save("b", "three.pdf", &[0; 4]).await.expect("third");
        assert!(!first.exists());
        assert!(third.exists());
        store.inner.fail_removes.store(true, Ordering::Release);
        store.release("b").await.expect("release");
        assert!(third.exists());
        store.inner.fail_removes.store(false, Ordering::Release);
        store.dispose().await;
        assert!(!third.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sweeps_expired_leftovers_and_keeps_fresh_and_unrelated_entries() {
        let directory = tempfile::tempdir().expect("temp");
        let root = directory.path().join("outputs");
        let expired = root
            .join("session-000000000000000000000000")
            .join("00000000-0000-4000-8000-000000000000");
        std::fs::create_dir_all(&expired).expect("expired");
        std::fs::write(expired.join("file.pdf"), "kept").expect("file");
        let past = SystemTime::now() - Duration::from_secs(120);
        std::fs::File::open(&expired)
            .expect("open")
            .set_times(std::fs::FileTimes::new().set_modified(past))
            .expect("mtime");
        let fresh = root
            .join("session-000000000000000000000000")
            .join("00000000-0000-4000-8000-000000000001");
        std::fs::create_dir_all(&fresh).expect("fresh");
        std::fs::write(fresh.join("file.pdf"), "fresh").expect("file");
        std::fs::write(root.join("stray-file"), "").expect("stray");
        let unrelated = [
            root.join("sessions/project/session"),
            root.join("session-00000000000000000000000/00000000-0000-4000-8000-000000000000"),
            root.join("session-AAAAAAAAAAAAAAAAAAAAAAAA/00000000-0000-4000-8000-000000000000"),
            root.join("session-000000000000000000000000/not-an-output"),
            root.join("session-000000000000000000000000/ABCDEF00-0000-4000-A000-000000000000"),
        ];
        for path in &unrelated {
            std::fs::create_dir_all(path).expect("unrelated");
            std::fs::write(path.join("file.pdf"), "kept").expect("file");
        }
        let store = store(directory.path(), 60_000, 8).await;
        store.save("a", "a.pdf", &[1]).await.expect("save");
        assert!(!expired.exists());
        assert!(fresh.exists());
        assert!(root.join("session-000000000000000000000000").exists());
        for path in &unrelated {
            assert_eq!(
                std::fs::read_to_string(path.join("file.pdf")).expect("kept"),
                "kept"
            );
        }
        store.dispose().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn does_not_follow_or_delete_links_out_of_the_store() {
        let directory = tempfile::tempdir().expect("temp");
        let root = directory.path().join("outputs");
        let external = directory.path().join("external");
        let output = external.join("00000000-0000-4000-8000-000000000000");
        std::fs::create_dir_all(&output).expect("external");
        std::fs::write(output.join("file.pdf"), "kept").expect("file");
        let past = SystemTime::now() - Duration::from_secs(120);
        std::fs::File::open(&output)
            .expect("open")
            .set_times(std::fs::FileTimes::new().set_modified(past))
            .expect("mtime");
        let owner = root.join("session-000000000000000000000000");
        std::fs::create_dir_all(&root).expect("root");
        std::os::unix::fs::symlink(&external, &owner).expect("owner link");
        let output_link = root
            .join("session-000000000000000000000001")
            .join("00000000-0000-4000-8000-000000000000");
        std::fs::create_dir_all(output_link.parent().expect("parent")).expect("owner");
        std::os::unix::fs::symlink(&external, &output_link).expect("output link");
        std::fs::File::open(output_link.parent().expect("parent"))
            .expect("open")
            .set_times(std::fs::FileTimes::new().set_modified(past))
            .expect("mtime");
        let store = store(directory.path(), 60_000, 8).await;
        store.save("a", "a.pdf", &[1]).await.expect("save");
        assert_eq!(
            std::fs::read_to_string(output.join("file.pdf")).expect("kept"),
            "kept"
        );
        assert!(
            std::fs::symlink_metadata(&owner)
                .expect("link")
                .file_type()
                .is_symlink()
        );
        assert!(
            std::fs::symlink_metadata(&output_link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
        store.dispose().await;
    }
}
