//! Rebuildable SQLite read model over session logs.
//!
//! The index is disposable: it never becomes the source of truth and can be
//! rebuilt from `session.*.jsonl` at any time.

#![forbid(unsafe_code)]

pub mod tools;

use dsh_session::{SessionArtifact, SessionHeader};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

/// Current derived-index schema version. Incompatible versions reset in place.
pub const SCHEMA_VERSION: i64 = 8;

/// SQLite application id protecting unrelated databases from derived resets.
pub const APPLICATION_ID: i64 = 0x4453_4851;

/// A session-query failure.
#[derive(Debug, thiserror::Error)]
pub enum SessionQueryError {
    /// SQLite rejected an operation.
    #[error("session index: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A stored row was not in the shape this index owns.
    #[error("session index row: {0}")]
    Row(String),
    /// A filesystem operation failed.
    #[error("session index io: {0}")]
    Io(String),
}

/// One indexed session header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPointer {
    /// Index key; normally the session id.
    pub id: String,
    /// Stored format version.
    pub version: u64,
    /// Unix epoch milliseconds at creation.
    pub created_at: u64,
    /// Canonical working directory.
    pub cwd: Option<String>,
    /// Direct creator or side-conversation source.
    pub parent_session: Option<String>,
    /// Inherited prefix length.
    pub seed_length: Option<u64>,
    /// Delegation depth.
    pub delegation_depth: Option<u64>,
    /// Agent preset identity.
    pub agent_preset: Option<String>,
    /// Caller-supplied revision token (file identity, mtime, hash).
    pub revision: String,
}

/// One full-text hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// Session that owns the document.
    pub session_id: String,
    /// Surface event sequence.
    pub seq: u64,
    /// Snippet with match markers.
    pub snippet: String,
    /// Indexed message role (`user`, `assistant`, `tool`, …).
    pub event_type: String,
    /// Indexed event surface (`1` for the current surface).
    pub surface: i64,
    /// Indexed event time in epoch milliseconds (`0` when unknown).
    pub time: i64,
}

/// A disposable SQLite index.
pub struct SessionIndex {
    connection: Connection,
}

impl SessionIndex {
    /// Open or create the index at `path` (`:memory:` is supported).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SessionQueryError> {
        let path = path.as_ref();
        if path != Path::new(":memory:")
            && let Some(parent) = path.parent()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                SessionQueryError::Io(format!(
                    "cannot create index directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        let connection = Connection::open(path)?;
        let application_id: i64 =
            connection.query_row("PRAGMA application_id", [], |row| row.get(0))?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if application_id != 0 && application_id != APPLICATION_ID {
            return Err(SessionQueryError::Row(format!(
                "{} belongs to another application",
                path.display()
            )));
        }
        if application_id == APPLICATION_ID && version != SCHEMA_VERSION {
            connection.execute_batch(
                "DROP TABLE IF EXISTS search_state;
                 DROP TABLE IF EXISTS persisted_sessions;
                 DROP TABLE IF EXISTS persisted_docs;",
            )?;
        }
        if path != Path::new(":memory:") {
            connection.pragma_update(None, "journal_mode", "WAL")?;
        }
        let index = Self { connection };
        index.ensure_schema()?;
        Ok(index)
    }

    fn ensure_schema(&self) -> Result<(), SessionQueryError> {
        self.connection.execute_batch(&format!(
            "PRAGMA application_id = {APPLICATION_ID};
             CREATE TABLE IF NOT EXISTS search_state (
               singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
               global_generation INTEGER NOT NULL
             ) STRICT;
             INSERT OR IGNORE INTO search_state (singleton, global_generation) VALUES (1, 0);
             CREATE TABLE IF NOT EXISTS persisted_sessions (
               id TEXT PRIMARY KEY,
               version INTEGER NOT NULL,
               created_at INTEGER NOT NULL,
               cwd TEXT,
               parent_session TEXT,
               seed_length INTEGER,
               delegation_depth INTEGER,
               agent_preset TEXT,
               revision TEXT NOT NULL,
               generation INTEGER NOT NULL
             ) STRICT;
             CREATE VIRTUAL TABLE IF NOT EXISTS persisted_docs USING fts5(
               text,
               session_id UNINDEXED,
               seq UNINDEXED,
               type UNINDEXED,
               time UNINDEXED,
               surface UNINDEXED,
               codepoint_length UNINDEXED,
               tokenize = 'unicode61'
             );
             PRAGMA user_version = {SCHEMA_VERSION};"
        ))?;
        Ok(())
    }

    /// Replace one session's header and documents in a single transaction.
    pub fn upsert(
        &mut self,
        key: &str,
        artifact: &SessionArtifact,
        revision: &str,
        generation: i64,
    ) -> Result<(), SessionQueryError> {
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "DELETE FROM persisted_docs WHERE session_id = ?1",
            params![key],
        )?;
        transaction.execute(
            "INSERT INTO persisted_sessions
               (id, version, created_at, cwd, parent_session, seed_length, delegation_depth, agent_preset, revision, generation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
               version = excluded.version,
               created_at = excluded.created_at,
               cwd = excluded.cwd,
               parent_session = excluded.parent_session,
               seed_length = excluded.seed_length,
               delegation_depth = excluded.delegation_depth,
               agent_preset = excluded.agent_preset,
               revision = excluded.revision,
               generation = excluded.generation",
            params![
                key,
                sql_u64(artifact.header.version),
                sql_u64(artifact.header.created_at),
                artifact.header.cwd,
                artifact.header.parent_session.as_ref().map(ToString::to_string),
                artifact.header.seed_length.map(sql_u64),
                sql_u64(artifact.header.delegation_depth),
                artifact.header.agent_preset,
                revision,
                generation,
            ],
        )?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO persisted_docs
                   (text, session_id, seq, type, time, surface, codepoint_length)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
            )?;
            for (seq, message) in artifact.derive_surface_messages() {
                let text = message_text(&message);
                if text.is_empty() {
                    continue;
                }
                let role = match &message {
                    dsh_types::Message::System(_) => "system",
                    dsh_types::Message::Developer(_) => "developer",
                    dsh_types::Message::User(_) => "user",
                    dsh_types::Message::Assistant(_) => "assistant",
                    dsh_types::Message::Tool(_) => "tool",
                };
                insert.execute(params![
                    text,
                    key,
                    seq.get() as i64,
                    role,
                    0_i64,
                    text.chars().count() as i64,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Remove one indexed session.
    pub fn remove(&mut self, key: &str) -> Result<(), SessionQueryError> {
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "DELETE FROM persisted_docs WHERE session_id = ?1",
            params![key],
        )?;
        transaction.execute("DELETE FROM persisted_sessions WHERE id = ?1", params![key])?;
        transaction.commit()?;
        Ok(())
    }

    /// List sessions newest first.
    pub fn list(&self, limit: u32, offset: u32) -> Result<Vec<SessionPointer>, SessionQueryError> {
        let mut statement = self.connection.prepare(
            "SELECT id, version, created_at, cwd, parent_session, seed_length, delegation_depth, agent_preset, revision
             FROM persisted_sessions
             ORDER BY created_at DESC, id ASC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = statement.query_map(params![i64::from(limit), i64::from(offset)], |row| {
            header_from_row(row)
        })?;
        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(row?);
        }
        Ok(sessions)
    }

    /// Read one indexed session.
    pub fn get(&self, key: &str) -> Result<Option<SessionPointer>, SessionQueryError> {
        self.connection
            .query_row(
                "SELECT id, version, created_at, cwd, parent_session, seed_length, delegation_depth, agent_preset, revision
                 FROM persisted_sessions WHERE id = ?1",
                params![key],
                header_from_row,
            )
            .optional()
            .map_err(SessionQueryError::from)
    }

    /// Full-text search with FTS5 snippets.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>, SessionQueryError> {
        let mut statement = self.connection.prepare(
            "SELECT session_id, seq, snippet(persisted_docs, 0, '[', ']', '…', 12),
                    type, surface, time
             FROM persisted_docs
             WHERE persisted_docs MATCH ?1
             ORDER BY rank
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![query, i64::from(limit)], |row| {
            Ok(SearchHit {
                session_id: row.get(0)?,
                seq: row.get::<_, i64>(1)?.max(0) as u64,
                snippet: row.get(2)?,
                event_type: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                surface: row.get::<_, Option<i64>>(4)?.unwrap_or(1),
                time: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
            })
        })?;
        let mut hits = Vec::new();
        for row in rows {
            hits.push(row?);
        }
        Ok(hits)
    }

    /// Number of indexed sessions.
    pub fn len(&self) -> Result<u64, SessionQueryError> {
        let count: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM persisted_sessions", [], |row| {
                    row.get(0)
                })?;
        Ok(count.max(0) as u64)
    }

    /// Whether the index holds no sessions.
    pub fn is_empty(&self) -> Result<bool, SessionQueryError> {
        Ok(self.len()? == 0)
    }
}

fn sql_u64(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

fn header_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionPointer> {
    Ok(SessionPointer {
        id: row.get(0)?,
        version: row.get::<_, i64>(1)?.max(0) as u64,
        created_at: row.get::<_, i64>(2)?.max(0) as u64,
        cwd: row.get(3)?,
        parent_session: row.get(4)?,
        seed_length: row
            .get::<_, Option<i64>>(5)?
            .map(|value| value.max(0) as u64),
        delegation_depth: row
            .get::<_, Option<i64>>(6)?
            .map(|value| value.max(0) as u64),
        agent_preset: row.get(7)?,
        revision: row.get(8)?,
    })
}

fn message_text(message: &dsh_types::Message) -> String {
    let mut parts = Vec::new();
    for block in message.content() {
        if let Some(text) = block.get("text").and_then(serde_json::Value::as_str) {
            parts.push(text);
        }
    }
    parts.join("\n")
}

impl std::fmt::Debug for SessionIndex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionIndex")
            .finish_non_exhaustive()
    }
}

/// Convenience constructor used by callers that already hold a parsed log.
pub fn index_artifact(
    index: &mut SessionIndex,
    key: &str,
    artifact: &SessionArtifact,
    revision: &str,
) -> Result<SessionHeader, SessionQueryError> {
    index.upsert(key, artifact, revision, 0)?;
    Ok(artifact.header.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn load(relative: &str) -> SessionArtifact {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../compat/fixtures/sessions")
            .join(relative);
        let text = fs::read_to_string(&path).expect("fixture is readable");
        SessionArtifact::read_jsonl(&text).expect("fixture migrates")
    }

    #[test]
    fn indexes_lists_searches_and_gets_sessions() {
        let mut index = SessionIndex::open(":memory:").expect("index opens");
        let mut text_turn = load("text-turn/session.v1.jsonl");
        text_turn.header.id = dsh_types::SessionId::new("session-text-turn");
        let mut toolchain = load("advanced-toolchain/session.v4.jsonl");
        toolchain.header.id = dsh_types::SessionId::new("session-toolchain");
        index
            .upsert("session-text-turn", &text_turn, "rev-1", 1)
            .expect("text-turn indexes");
        index
            .upsert("session-toolchain", &toolchain, "rev-2", 1)
            .expect("toolchain indexes");

        assert_eq!(index.len().expect("count"), 2);
        let sessions = index.list(10, 0).expect("list");
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            index
                .get("session-text-turn")
                .expect("get")
                .unwrap()
                .revision,
            "rev-1"
        );

        let hits = index.search("PONG", 10).expect("search");
        assert!(hits.iter().any(|hit| hit.session_id == "session-text-turn"));

        let hits = index.search("ADVANCED_HEADLESS_OK", 10).expect("search");
        assert!(hits.iter().any(|hit| hit.session_id == "session-toolchain"));

        index.remove("session-text-turn").expect("remove");
        assert_eq!(index.len().expect("count"), 1);
    }
}
