//! Per-harness-home anonymous user id shared by telemetry and feedback.
//!
//! Port of `@deepseek-ai/dsh-anonymous-user-id/src/index.ts`. The id is a
//! random UUID persisted as a bare line in `.anonymous-user-id` inside the
//! harness home; it is never derived from the hostname, network address, git
//! remote, or any other identifying source. Every process sharing one
//! `$DSH_HOME` reports the same id, and deleting the file mints a fresh
//! identity on the next launch.
//!
//! Reads and writes are synchronous so boot-time and command consumers can use
//! one API. The result is memoized per resolved file path, so one process
//! touches the disk once and a file deleted mid-run keeps the process's id
//! until the next launch.
//!
//! Persistence is best-effort: a write failure (a read-only home) still returns
//! a usable id for the current run, so feedback and telemetry are never
//! blocked.

use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

/// File inside the harness home storing the id: a bare UUID line.
pub const ANONYMOUS_USER_ID_FILE_NAME: &str = ".anonymous-user-id";

/// The environment name that relocates the harness home.
pub const DSH_HOME_ENV: &str = "DSH_HOME";

/// A harness-home-scoped anonymous user id (random UUID).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AnonymousUserId(String);

impl AnonymousUserId {
    /// Admit one UUID string, preserving its spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        Uuid::parse_str(value).ok().map(|_| Self(value.to_owned()))
    }

    /// Mint a fresh random UUID v4.
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    /// The bare UUID text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AnonymousUserId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl serde::Serialize for AnonymousUserId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

/// The id file inside one harness home.
#[must_use]
pub fn anonymous_user_id_path(home: &Path) -> PathBuf {
    home.join(ANONYMOUS_USER_ID_FILE_NAME)
}

/// Resolve the harness home the way the port's other services do: a non-blank
/// `$DSH_HOME`, then `~/.dsh`, then the current directory when no home is known.
#[must_use]
pub fn resolve_default_home() -> PathBuf {
    if let Some(from_env) = std::env::var_os(DSH_HOME_ENV) {
        let value = PathBuf::from(from_env);
        if !value.to_string_lossy().trim().is_empty() {
            return value;
        }
    }
    match home_dir() {
        Some(home) => home.join(".dsh"),
        None => PathBuf::from("."),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// Read a valid persisted id from the file, or `None` when absent or corrupt.
#[must_use]
pub fn read_persisted_id(file: &Path) -> Option<AnonymousUserId> {
    let text = std::fs::read_to_string(file).ok()?;
    AnonymousUserId::parse(&text)
}

/// Process-lifetime memo keyed by resolved file path, so distinct harness homes
/// never share an id.
fn memo() -> &'static Mutex<HashMap<PathBuf, AnonymousUserId>> {
    static MEMO: OnceLock<Mutex<HashMap<PathBuf, AnonymousUserId>>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(HashMap::new()))
}

fn memoized(file: &Path) -> Option<AnonymousUserId> {
    memo().lock().ok().and_then(|memo| memo.get(file).cloned())
}

fn remember(file: &Path, id: &AnonymousUserId) {
    if let Ok(mut memo) = memo().lock() {
        memo.insert(file.to_path_buf(), id.clone());
    }
}

/// Return the anonymous user id of the harness home named by the process
/// environment (`$DSH_HOME`, then `~/.dsh`), creating and persisting one on
/// first use.
#[must_use]
pub fn get_or_create_for_dsh_home() -> AnonymousUserId {
    get_or_create_anonymous_user_id(&resolve_default_home())
}

/// Return the harness home's anonymous user id, creating and persisting one on
/// first use.
///
/// A concurrent first launch is settled by an exclusive-create write; the loser
/// rereads the winner's id. Persistence failure (a read-only home) loses only
/// persistence: the fresh id stays in memory, so this run still reports a
/// consistent id.
#[must_use]
pub fn get_or_create_anonymous_user_id(home: &Path) -> AnonymousUserId {
    let file = anonymous_user_id_path(home);
    if let Some(cached) = memoized(&file) {
        return cached;
    }
    let mut id = read_persisted_id(&file);
    if id.is_none() {
        let created = AnonymousUserId::generate();
        id = Some(created.clone());
        if let Some(parent) = file.parent() {
            let _created_directory = std::fs::create_dir_all(parent);
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
        {
            Ok(mut handle) => {
                // A failed flush only loses persistence, never the id.
                let _written = writeln!(handle, "{created}");
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // A concurrent winner or a pre-existing corrupt file: adopt a
                // valid winner, otherwise replace the corrupt content.
                match read_persisted_id(&file) {
                    Some(persisted) => id = Some(persisted),
                    None => {
                        let _written = std::fs::write(&file, format!("{created}\n"));
                        id = Some(created);
                    }
                }
            }
            Err(_unwritable) => {
                // Best-effort persistence: the created id still serves this run.
                let _written = std::fs::write(&file, format!("{created}\n"));
                id = Some(created);
            }
        }
    }
    let id = id.expect("an id is read, adopted, or generated above");
    remember(&file, &id);
    id
}
