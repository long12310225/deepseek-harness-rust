//! Durable Host-wide Schedule tasks, independently of Session activation.
//!
//! Ports the version-2 task envelope of the pinned oracle: the record plus the
//! explicit delivery target, the involved Session list, the lifecycle status,
//! the revision timestamps, and the latest delivery receipt. A version-1 row
//! has no target; it binds to its former Session id or to a stable reserved
//! create-once destination.

use serde_json::{Value, json};

use crate::domain::{ScheduleRecord, TaskStatus};

/// Creation values used when a target creates a Session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateSpec {
    /// Project directory of the created Session.
    pub cwd: Option<String>,
    /// Agent preset of the created Session.
    pub agent_preset: Option<String>,
}

impl CreateSpec {
    /// Canonical JSON form, omitting absent values.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = serde_json::Map::new();
        if let Some(cwd) = &self.cwd {
            object.insert("cwd".to_owned(), Value::String(cwd.clone()));
        }
        if let Some(preset) = &self.agent_preset {
            object.insert("agentPreset".to_owned(), Value::String(preset.clone()));
        }
        Value::Object(object)
    }

    /// Decode one stored creation spec.
    ///
    /// # Errors
    ///
    /// Returns the durable-log diagnostic for a malformed spec.
    pub fn from_value(value: Option<&Value>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let Some(object) = value.as_object() else {
            return Err("target create must be an object".to_owned());
        };
        if object
            .keys()
            .any(|key| key != "cwd" && key != "agentPreset")
        {
            return Err("target create accepts only cwd and agentPreset".to_owned());
        }
        let read = |key: &str| -> Result<Option<String>, String> {
            match object.get(key) {
                None => Ok(None),
                Some(Value::String(text)) if !text.is_empty() => Ok(Some(text.clone())),
                Some(_) => Err(format!("target create {key} must be a non-empty string")),
            }
        };
        Ok(Self {
            cwd: read("cwd")?,
            agent_preset: read("agentPreset")?,
        })
    }
}

/// Stored delivery destination, independent of the Session that manages the
/// task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleTarget {
    /// Every occurrence goes to one existing Session.
    Session {
        /// Session that receives each delivery.
        session_id: String,
    },
    /// The first delivery creates one Session; later deliveries reuse it.
    NewOnce {
        /// Reserved at creation.
        session_id: String,
        /// Values used to create the reserved Session.
        create: CreateSpec,
    },
    /// Every delivery creates a fresh Session.
    New {
        /// Values used to create each Session.
        create: CreateSpec,
    },
}

impl ScheduleTarget {
    /// Canonical JSON form.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Session { session_id } => json!({"kind": "session", "sessionId": session_id}),
            Self::NewOnce { session_id, create } => json!({
                "kind": "new_once", "sessionId": session_id, "create": create.to_value()
            }),
            Self::New { create } => json!({"kind": "new", "create": create.to_value()}),
        }
    }

    /// The existing or reserved target Session, when the target has one.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Session { session_id } | Self::NewOnce { session_id, .. } => Some(session_id),
            Self::New { .. } => None,
        }
    }
}

/// Durable Session inbox delivery acknowledgment, not model execution
/// completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryReceipt {
    /// Canonical UTC occurrence target.
    pub scheduled_at: String,
    /// Canonical UTC time sampled after Session persistence acknowledged the
    /// delivery.
    pub delivered_at: String,
    /// Identity of the delivered message.
    pub message_id: String,
    /// Session that durably accepted the delivered message.
    pub target_session_id: String,
}

impl DeliveryReceipt {
    /// Canonical JSON form.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "scheduledAt": self.scheduled_at,
            "deliveredAt": self.delivered_at,
            "messageId": self.message_id,
            "targetSessionId": self.target_session_id,
        })
    }

    /// Decode one stored receipt.
    ///
    /// # Errors
    ///
    /// Returns the durable-log diagnostic for a malformed receipt.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("delivery receipt must be an object".to_owned());
        };
        let text = |key: &str| -> Result<String, String> {
            object
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| format!("delivery receipt {key} must be a non-empty string"))
        };
        Ok(Self {
            scheduled_at: text("scheduledAt")?,
            delivered_at: text("deliveredAt")?,
            message_id: text("messageId")?,
            target_session_id: text("targetSessionId")?,
        })
    }

    /// The model-visible subset: no message identity.
    #[must_use]
    pub fn to_model_value(&self) -> Value {
        json!({
            "scheduledAt": self.scheduled_at,
            "deliveredAt": self.delivered_at,
            "targetSessionId": self.target_session_id,
        })
    }
}

/// Default retention window applied to saved delivery history.
pub const DEFAULT_DELIVERY_HISTORY_DAYS: i64 = 30;

/// Default maximum saved delivery records per task.
pub const DEFAULT_DELIVERY_HISTORY_RECORDS: usize = 200;

/// One saved delivery receipt, including the prompt snapshot the oracle keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryHistoryRecord {
    /// Canonical UTC occurrence target.
    pub scheduled_at: String,
    /// Canonical UTC acknowledgment time.
    pub delivered_at: String,
    /// Delivered message identity.
    pub message_id: String,
    /// Session that accepted the message.
    pub target_session_id: String,
    /// Prompt snapshot captured at delivery time.
    pub prompt: Option<String>,
}

impl DeliveryHistoryRecord {
    /// Canonical JSON form.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = serde_json::Map::new();
        object.insert(
            "scheduledAt".to_owned(),
            Value::String(self.scheduled_at.clone()),
        );
        object.insert(
            "deliveredAt".to_owned(),
            Value::String(self.delivered_at.clone()),
        );
        object.insert(
            "messageId".to_owned(),
            Value::String(self.message_id.clone()),
        );
        object.insert(
            "targetSessionId".to_owned(),
            Value::String(self.target_session_id.clone()),
        );
        if let Some(prompt) = &self.prompt {
            object.insert("prompt".to_owned(), Value::String(prompt.clone()));
        }
        Value::Object(object)
    }

    /// Decode one saved delivery record.
    ///
    /// # Errors
    ///
    /// Returns the durable-log diagnostic for a malformed record.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("delivery history record must be an object".to_owned());
        };
        let text = |key: &str| -> Result<String, String> {
            object
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| format!("delivery history {key} must be a non-empty string"))
        };
        Ok(Self {
            scheduled_at: text("scheduledAt")?,
            delivered_at: text("deliveredAt")?,
            message_id: text("messageId")?,
            target_session_id: text("targetSessionId")?,
            prompt: object
                .get("prompt")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        })
    }
}

/// Saved delivery history of one task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliveryHistory {
    /// Retained records in append order.
    pub records: Vec<DeliveryHistoryRecord>,
    /// Whether an earlier page is no longer available.
    pub earlier_records_unavailable: bool,
    /// Whether a retention limit removed saved records.
    pub earlier_records_pruned: bool,
}

impl DeliveryHistory {
    /// Whether no delivery has been saved.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Canonical JSON form.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "records": self.records.iter().map(DeliveryHistoryRecord::to_value).collect::<Vec<_>>(),
            "earlierRecordsUnavailable": self.earlier_records_unavailable,
            "earlierRecordsPruned": self.earlier_records_pruned,
        })
    }

    /// Decode one stored history block.
    ///
    /// # Errors
    ///
    /// Returns the durable-log diagnostic for a malformed block.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("deliveryHistory must be an object".to_owned());
        };
        let records = match object.get("records") {
            Some(Value::Array(records)) => records
                .iter()
                .map(DeliveryHistoryRecord::from_value)
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err("deliveryHistory.records must be an array".to_owned()),
            None => Vec::new(),
        };
        let flag = |key: &str| object.get(key).and_then(Value::as_bool).unwrap_or(false);
        Ok(Self {
            records,
            earlier_records_unavailable: flag("earlierRecordsUnavailable"),
            earlier_records_pruned: flag("earlierRecordsPruned"),
        })
    }
}

/// Append one receipt to a task's retained history, pruning by window and cap.
///
/// Ports the oracle `appendDelivery`: the window is measured back from the
/// acknowledgment being appended, and the newest records survive the cap.
#[must_use]
pub fn append_delivery(
    task: &ScheduleTask,
    receipt: &DeliveryReceipt,
    days: i64,
    records: usize,
) -> DeliveryHistory {
    let mut appended = task.delivery_history.records.clone();
    appended.push(DeliveryHistoryRecord {
        scheduled_at: receipt.scheduled_at.clone(),
        delivered_at: receipt.delivered_at.clone(),
        message_id: receipt.message_id.clone(),
        target_session_id: receipt.target_session_id.clone(),
        prompt: Some(task.record.prompt().to_owned()),
    });
    let floor = crate::instant::four_digit_year_epoch(&receipt.delivered_at)
        .map(|epoch| epoch - days * 86_400_000)
        .unwrap_or(i64::MIN);
    let mut retained: Vec<DeliveryHistoryRecord> = appended
        .into_iter()
        .filter(|record| {
            crate::instant::four_digit_year_epoch(&record.delivered_at)
                .is_ok_and(|epoch| epoch >= floor)
        })
        .collect();
    let pruned = retained.len() != task.delivery_history.records.len() + 1;
    if retained.len() > records {
        retained.drain(..retained.len() - records);
    }
    DeliveryHistory {
        records: retained,
        earlier_records_unavailable: task.delivery_history.earlier_records_unavailable || pruned,
        earlier_records_pruned: task.delivery_history.earlier_records_pruned || pruned,
    }
}

/// One newest-first page of saved deliveries, in append order.
///
/// # Errors
///
/// Returns `Some(failure)` when the cursor names no saved record.
pub fn delivery_history_page(
    task: &ScheduleTask,
    limit: usize,
    before: Option<&str>,
    days: i64,
    records: usize,
) -> Result<Value, String> {
    let history = &task.delivery_history;
    let end = match before {
        None => history.records.len(),
        Some(cursor) => history
            .records
            .iter()
            .position(|record| record.message_id == cursor)
            .ok_or_else(|| "delivery_cursor_not_found".to_owned())?,
    };
    let start = end.saturating_sub(limit);
    let page: Vec<Value> = history.records[start..end]
        .iter()
        .rev()
        .map(DeliveryHistoryRecord::to_value)
        .collect();
    let oldest = page.last().and_then(|value| {
        value
            .get("messageId")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    let mut result = serde_json::Map::new();
    result.insert("records".to_owned(), Value::Array(page));
    result.insert(
        "earlierRecordsUnavailable".to_owned(),
        Value::Bool(history.earlier_records_unavailable),
    );
    result.insert(
        "earlierRecordsPruned".to_owned(),
        Value::Bool(history.earlier_records_pruned),
    );
    result.insert(
        "retention".to_owned(),
        json!({ "days": days, "records": records }),
    );
    if let Some(oldest) = oldest
        && start > 0
    {
        result.insert("nextBefore".to_owned(), Value::String(oldest));
    }
    Ok(Value::Object(result))
}

/// Persistent task value; a delivery receipt does not record model execution
/// completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleTask {
    /// Authoritative timing record.
    pub record: ScheduleRecord,
    /// Delivery destination of the next occurrence.
    pub target: ScheduleTarget,
    /// Sessions told about later changes while their Agent is live.
    pub involved_session_ids: Vec<String>,
    /// Lifecycle state.
    pub status: TaskStatus,
    /// Canonical UTC creation time.
    pub created_at: Option<String>,
    /// Canonical UTC time of the latest stored change.
    pub updated_at: Option<String>,
    /// Most recent durably acknowledged inbox delivery.
    pub last_delivery: Option<DeliveryReceipt>,
    /// Saved delivery history in append order.
    pub delivery_history: DeliveryHistory,
}

impl ScheduleTask {
    /// Canonical JSON form stored on disk.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = serde_json::Map::new();
        object.insert("record".to_owned(), self.record.to_value());
        object.insert("target".to_owned(), self.target.to_value());
        object.insert(
            "involvedSessionIds".to_owned(),
            Value::Array(
                self.involved_session_ids
                    .iter()
                    .map(|id| Value::String(id.clone()))
                    .collect(),
            ),
        );
        object.insert(
            "status".to_owned(),
            Value::String(self.status.as_str().to_owned()),
        );
        if let Some(created_at) = &self.created_at {
            object.insert("createdAt".to_owned(), Value::String(created_at.clone()));
        }
        if let Some(updated_at) = &self.updated_at {
            object.insert("updatedAt".to_owned(), Value::String(updated_at.clone()));
        }
        if let Some(last) = &self.last_delivery {
            object.insert("lastDelivery".to_owned(), last.to_value());
        }
        if !self.delivery_history.is_empty()
            || self.delivery_history.earlier_records_unavailable
            || self.delivery_history.earlier_records_pruned
        {
            object.insert(
                "deliveryHistory".to_owned(),
                self.delivery_history.to_value(),
            );
        }
        Value::Object(object)
    }

    /// Decode one durable task row, accepting version-1 rows without a target.
    ///
    /// # Errors
    ///
    /// Returns the durable-log diagnostic for a malformed row.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("schedule task must be an object".to_owned());
        };
        let record = ScheduleRecord::from_value(
            object
                .get("record")
                .ok_or_else(|| "schedule task must contain a record".to_owned())?,
        )?;
        let target = match object.get("target") {
            Some(target) => decode_target(target)?,
            None => match object.get("sessionId").and_then(Value::as_str) {
                Some(session_id) if !session_id.is_empty() => ScheduleTarget::Session {
                    session_id: session_id.to_owned(),
                },
                _ => ScheduleTarget::NewOnce {
                    session_id: default_session_id(record.id()),
                    create: CreateSpec::default(),
                },
            },
        };
        let status = match object.get("status").and_then(Value::as_str) {
            None | Some("active") => TaskStatus::Active,
            Some("paused") => TaskStatus::Paused,
            Some("ended") | Some("inactive") => TaskStatus::Ended,
            Some(other) => return Err(format!("unknown schedule status {other}")),
        };
        let involved_session_ids = match object.get("involvedSessionIds") {
            Some(Value::Array(ids)) => ids
                .iter()
                .map(|id| {
                    id.as_str()
                        .filter(|id| !id.is_empty())
                        .map(ToOwned::to_owned)
                        .ok_or_else(|| {
                            "involvedSessionIds accepts only non-empty strings".to_owned()
                        })
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err("involvedSessionIds must be an array".to_owned()),
            None => target
                .session_id()
                .map(|id| vec![id.to_owned()])
                .unwrap_or_default(),
        };
        let instant = |key: &str| -> Result<Option<String>, String> {
            match object.get(key) {
                None => Ok(None),
                Some(Value::String(text))
                    if crate::instant::four_digit_year_epoch(text).is_ok() =>
                {
                    Ok(Some(text.clone()))
                }
                Some(_) => Err(format!(
                    "{key} must be a canonical four-digit-year RFC 3339 UTC instant"
                )),
            }
        };
        Ok(Self {
            record,
            target,
            involved_session_ids,
            status,
            created_at: instant("createdAt")?,
            updated_at: instant("updatedAt")?,
            last_delivery: object
                .get("lastDelivery")
                .map(DeliveryReceipt::from_value)
                .transpose()?,
            delivery_history: object
                .get("deliveryHistory")
                .map(DeliveryHistory::from_value)
                .transpose()?
                .unwrap_or_default(),
        })
    }
}

fn decode_target(value: &Value) -> Result<ScheduleTarget, String> {
    let Some(object) = value.as_object() else {
        return Err("target must be an object".to_owned());
    };
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "target kind must be a string".to_owned())?;
    let session_id = || -> Result<String, String> {
        object
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| "target sessionId must be a non-empty string".to_owned())
    };
    match kind {
        "session" => Ok(ScheduleTarget::Session {
            session_id: session_id()?,
        }),
        "new_once" => Ok(ScheduleTarget::NewOnce {
            session_id: session_id()?,
            create: CreateSpec::from_value(object.get("create"))?,
        }),
        "new" => Ok(ScheduleTarget::New {
            create: CreateSpec::from_value(object.get("create"))?,
        }),
        other => Err(format!("unknown target kind {other}")),
    }
}

/// A stable reserved Session identity for a task without a saved destination;
/// reads never allocate or persist a Session.
#[must_use]
pub fn default_session_id(record_id: &str) -> String {
    // The oracle derives `session-schedule-<sha256(record id)>`.
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(record_id.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("session-schedule-{hex}")
}

/// One durable task row on disk, with the store format version.
fn tasks_document(tasks: &[ScheduleTask]) -> Value {
    json!({
        "version": 2,
        "tasks": tasks.iter().map(ScheduleTask::to_value).collect::<Vec<_>>(),
    })
}

fn decode_tasks_document(value: &Value) -> Result<Vec<ScheduleTask>, String> {
    let Some(object) = value.as_object() else {
        return Err("schedule store must be a JSON object".to_owned());
    };
    let version = object
        .get("version")
        .and_then(Value::as_i64)
        .ok_or_else(|| "schedule store must contain a numeric version".to_owned())?;
    if version != 1 && version != 2 {
        return Err(format!("unsupported schedule store version {version}"));
    }
    let Some(tasks) = object.get("tasks").and_then(Value::as_array) else {
        return Err("schedule store must contain a tasks array".to_owned());
    };
    tasks.iter().map(ScheduleTask::from_value).collect()
}

/// One durable task repository.
pub trait ScheduleStore: Send + Sync {
    /// Read every stored task.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic when the document cannot be read or
    /// decoded.
    fn load(&self) -> Result<Vec<ScheduleTask>, String>;

    /// Replace the whole task set.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic when the document cannot be written.
    fn save(&self, tasks: &[ScheduleTask]) -> Result<(), String>;
}

/// An in-memory store for tests and ephemeral deployments.
#[derive(Debug, Default)]
pub struct MemoryStore {
    tasks: std::sync::Mutex<Vec<ScheduleTask>>,
}

impl MemoryStore {
    /// Create an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Seed the store before a service opens it.
    pub fn seed(&self, tasks: Vec<ScheduleTask>) {
        if let Ok(mut state) = self.tasks.lock() {
            *state = tasks;
        }
    }
}

impl ScheduleStore for MemoryStore {
    fn load(&self) -> Result<Vec<ScheduleTask>, String> {
        self.tasks
            .lock()
            .map(|tasks| tasks.clone())
            .map_err(|_| "schedule store lock poisoned".to_owned())
    }

    fn save(&self, tasks: &[ScheduleTask]) -> Result<(), String> {
        let mut state = self
            .tasks
            .lock()
            .map_err(|_| "schedule store lock poisoned".to_owned())?;
        *state = tasks.to_vec();
        Ok(())
    }
}

/// A JSON-file store written with one atomic replace.
#[derive(Clone, Debug)]
pub struct JsonFileStore {
    path: std::path::PathBuf,
}

impl JsonFileStore {
    /// Use `path` as the durable task document.
    #[must_use]
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The document path.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl ScheduleStore for JsonFileStore {
    fn load(&self) -> Result<Vec<ScheduleTask>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(format!(
                    "cannot read schedule store {}: {error}",
                    self.path.display()
                ));
            }
        };
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            format!(
                "cannot decode schedule store {}: {error}",
                self.path.display()
            )
        })?;
        decode_tasks_document(&value)
    }

    fn save(&self, tasks: &[ScheduleTask]) -> Result<(), String> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "cannot create schedule store directory {}: {error}",
                    parent.display()
                )
            })?;
        }
        let text = serde_json::to_string_pretty(&tasks_document(tasks))
            .map_err(|error| format!("cannot encode schedule store: {error}"))?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, text.as_bytes()).map_err(|error| {
            format!(
                "cannot write schedule store {}: {error}",
                temporary.display()
            )
        })?;
        if self.path.exists() {
            // A rename over an existing file is refused on Windows.
            std::fs::remove_file(&self.path).map_err(|error| {
                format!(
                    "cannot replace schedule store {}: {error}",
                    self.path.display()
                )
            })?;
        }
        std::fs::rename(&temporary, &self.path).map_err(|error| {
            format!(
                "cannot publish schedule store {}: {error}",
                self.path.display()
            )
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ScheduleRecord;

    fn task() -> ScheduleTask {
        ScheduleTask {
            record: ScheduleRecord::RRule {
                id: "task-1".to_owned(),
                title: "Queue check".to_owned(),
                prompt: "Check the queue".to_owned(),
                rrule: "DTSTART:20260916T010000Z\nRRULE:FREQ=DAILY".to_owned(),
                scheduled_at: "2026-09-16T01:00:00.000Z".to_owned(),
            },
            target: ScheduleTarget::Session {
                session_id: "original".to_owned(),
            },
            involved_session_ids: vec!["original".to_owned()],
            status: TaskStatus::Active,
            created_at: Some("2026-09-16T00:00:00.000Z".to_owned()),
            updated_at: Some("2026-09-16T00:00:00.000Z".to_owned()),
            last_delivery: None,
            delivery_history: DeliveryHistory::default(),
        }
    }

    #[test]
    fn round_trips_a_task_document() {
        let value = tasks_document(&[task()]);
        assert_eq!(decode_tasks_document(&value).expect("decode"), vec![task()]);
    }

    #[test]
    fn binds_a_version_one_row_to_its_stored_session() {
        let value = json!({
            "record": {
                "kind": "rrule", "id": "task-1", "title": "Queue check",
                "prompt": "Check the queue",
                "rrule": "DTSTART:20260916T010000Z\nRRULE:FREQ=DAILY",
                "scheduledAt": "2026-09-16T01:00:00.000Z"
            },
            "sessionId": "original",
            "status": "active"
        });
        let task = ScheduleTask::from_value(&value).expect("decode");
        assert_eq!(
            task.target,
            ScheduleTarget::Session {
                session_id: "original".to_owned()
            }
        );
        assert_eq!(task.involved_session_ids, vec!["original".to_owned()]);
    }

    #[test]
    fn writes_and_reads_the_json_store() {
        let directory = tempfile::tempdir().expect("temp dir");
        let store = JsonFileStore::new(directory.path().join("schedule.json"));
        assert!(store.load().expect("empty").is_empty());
        store.save(&[task()]).expect("save");
        assert_eq!(store.load().expect("load"), vec![task()]);
        store.save(&[]).expect("replace");
        assert!(store.load().expect("load").is_empty());
    }
}
