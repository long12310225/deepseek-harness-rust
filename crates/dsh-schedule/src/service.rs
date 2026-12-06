//! The Host-wide Schedule management service.
//!
//! Ports the oracle's `ScheduleService` management surface: Host-generated
//! identities, target validation without Session activation, the create / list
//! / view / edit / delete operations, the `updatedAt` revision guard, the
//! involvement bookkeeping, and the `schedule/changed` notification. Delivery
//! admission itself stays with the Session runtime; this service owns the
//! durable task side of it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::domain::{
    LIST_BOUNDS_MESSAGE, ScheduleInputError, ScheduleRecord, ScheduleTiming, TaskStatus,
    create_record, format_schedule_local_time, next_occurrence, normalize_rrule, schedule_title,
    update_record,
};
use crate::instant::{format_four_digit_year_instant, four_digit_year_epoch, parse_offset_instant};
use crate::rrule::RRule;
use crate::store::{CreateSpec, DeliveryReceipt, ScheduleStore, ScheduleTarget, ScheduleTask};

/// Page size of a task list request that states none.
pub const DEFAULT_LIST_LIMIT: i64 = 100;

/// Largest page size of one task list request.
pub const MAX_LIST_LIMIT: i64 = 500;

/// Stable refusal text for a target Session that a delegated child owns.
pub const SUBAGENT_SESSION_REFUSAL: &str =
    "This Session belongs to subagent routing, which never receives reminder delivery.";

/// One live or stored Session's relevant target facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetSession {
    /// Runtime delegation depth of the Session.
    pub delegation_depth: u32,
}

/// The Session facts a target validation needs.
pub trait TargetSessions: Send + Sync {
    /// Read one Session without activating it; `None` means it does not exist.
    fn session(&self, session_id: &str) -> Option<TargetSession>;

    /// Whether the Session is archived.
    fn is_archived(&self, _session_id: &str) -> bool {
        false
    }

    /// Whether this Host can create Sessions.
    fn creation_available(&self) -> bool {
        false
    }
}

/// A Host that cannot inspect or create Sessions; every `session` target is
/// missing and every `new` target is refused.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTargets;

impl TargetSessions for NoTargets {
    fn session(&self, _session_id: &str) -> Option<TargetSession> {
        None
    }
}

/// Destination accepted by create and edit; the Host reserves a `new_once`
/// Session identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetRequest {
    /// Deliver to one existing Session.
    Session {
        /// Existing Session that receives each delivery.
        session_id: String,
    },
    /// Create one Session at the first delivery.
    NewOnce {
        /// Creation values; omission uses the Host defaults.
        create: CreateSpec,
    },
    /// Create a fresh Session at each delivery.
    New {
        /// Creation values; omission uses the Host defaults.
        create: CreateSpec,
    },
}

impl Default for TargetRequest {
    fn default() -> Self {
        Self::NewOnce {
            create: CreateSpec::default(),
        }
    }
}

/// Host task creation request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateRequest {
    /// Task name of at most 120 characters.
    pub title: String,
    /// Instruction sent at each occurrence.
    pub prompt: String,
    /// Authoritative typed timing with at least one future occurrence.
    pub timing: ScheduleTiming,
    /// Delivery destination; omission creates one Session at first delivery.
    pub target: Option<TargetRequest>,
}

/// Host-wide task list request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListRequest {
    /// `true` lists only active tasks; `false` lists paused and ended tasks.
    pub active: Option<bool>,
    /// Page size from 1 through 500.
    pub limit: Option<i64>,
    /// Number of sorted tasks to skip.
    pub offset: Option<i64>,
}

/// One page of the Host-wide task list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListResult {
    /// Tasks in this page.
    pub items: Vec<CatalogEntry>,
    /// Number of tasks in this page.
    pub shown: usize,
    /// Number of tasks that match the filter.
    pub total: usize,
    /// Applied page size.
    pub limit: i64,
    /// Applied offset.
    pub offset: i64,
}

/// Fields changed together by one atomic update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchedulePatch {
    /// Replacement task name.
    pub title: Option<String>,
    /// Replacement instruction.
    pub prompt: Option<String>,
    /// Replacement timing.
    pub timing: Option<ScheduleTiming>,
    /// Replacement destination.
    pub target: Option<TargetRequest>,
    /// `false` pauses; `true` resumes a recurrence from its first future
    /// occurrence.
    pub active: Option<bool>,
}

impl SchedulePatch {
    /// Whether the patch names no field.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.prompt.is_none()
            && self.timing.is_none()
            && self.target.is_none()
            && self.active.is_none()
    }
}

/// One closed edit operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditRequest {
    /// Apply `patch` as one atomic change.
    Update {
        /// Task to change.
        id: String,
        /// Fields to change.
        patch: SchedulePatch,
        /// `updatedAt` value the editor read.
        expected_updated_at: Option<String>,
    },
    /// Remove the task.
    Delete {
        /// Task to remove.
        id: String,
        /// `updatedAt` value the editor read.
        expected_updated_at: Option<String>,
    },
}

/// Updated task state, a completed deletion, or a non-mutating miss or
/// conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditResult {
    /// The stored task after the change.
    Task(Box<CatalogEntry>),
    /// The task was removed.
    Deleted {
        /// Removed task identity.
        id: String,
    },
    /// The identity names no stored task.
    NotFound {
        /// Requested task identity.
        id: String,
    },
    /// The stored task changed after the editor read it.
    Conflict {
        /// Requested task identity.
        id: String,
    },
}

/// Current task state, or a lookup miss.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewResult {
    /// The stored task.
    Task(Box<CatalogEntry>),
    /// The identity names no stored task.
    NotFound {
        /// Requested task identity.
        id: String,
    },
}

/// One stored task projected the way management reads expose it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    task: ScheduleTask,
}

impl CatalogEntry {
    pub(crate) fn new(task: ScheduleTask) -> Self {
        Self { task }
    }

    /// The stored task.
    #[must_use]
    pub fn task(&self) -> &ScheduleTask {
        &self.task
    }

    /// The task identity.
    #[must_use]
    pub fn id(&self) -> &str {
        self.task.record.id()
    }

    /// The authoritative timing record.
    #[must_use]
    pub fn record(&self) -> &ScheduleRecord {
        &self.task.record
    }

    /// The next occurrence rendered in the rule's zone.
    #[must_use]
    pub fn scheduled_at_local(&self) -> String {
        format_schedule_local_time(&self.task.record, self.task.record.scheduled_at())
    }

    /// The authoritative timing and management fields, without Host delivery
    /// bookkeeping.
    #[must_use]
    pub fn to_model_value(&self) -> Value {
        let mut object = self
            .task
            .record
            .to_value()
            .as_object()
            .cloned()
            .unwrap_or_default();
        object.insert("target".to_owned(), self.task.target.to_value());
        object.insert(
            "status".to_owned(),
            Value::String(self.task.status.as_str().to_owned()),
        );
        if let Some(updated_at) = &self.task.updated_at {
            object.insert("updatedAt".to_owned(), Value::String(updated_at.clone()));
        }
        object.insert(
            "scheduledAtLocal".to_owned(),
            Value::String(self.scheduled_at_local()),
        );
        if let Some(last) = &self.task.last_delivery {
            object.insert("lastDelivery".to_owned(), last.to_model_value());
        }
        Value::Object(object)
    }

    /// The Browser-safe catalog entry: the model value plus Host bookkeeping.
    #[must_use]
    pub fn to_catalog_value(&self) -> Value {
        let mut object = self
            .task
            .record
            .to_value()
            .as_object()
            .cloned()
            .unwrap_or_default();
        object.insert("target".to_owned(), self.task.target.to_value());
        object.insert(
            "involvedSessionIds".to_owned(),
            Value::Array(
                self.task
                    .involved_session_ids
                    .iter()
                    .map(|id| Value::String(id.clone()))
                    .collect(),
            ),
        );
        object.insert(
            "status".to_owned(),
            Value::String(self.task.status.as_str().to_owned()),
        );
        if let Some(created_at) = &self.task.created_at {
            object.insert("createdAt".to_owned(), Value::String(created_at.clone()));
        }
        if let Some(updated_at) = &self.task.updated_at {
            object.insert("updatedAt".to_owned(), Value::String(updated_at.clone()));
        }
        if let Some(last) = &self.task.last_delivery {
            object.insert("lastDelivery".to_owned(), last.to_value());
        }
        Value::Object(object)
    }
}

/// One service failure: a model input refusal or a storage failure that must
/// not be disclosed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    /// A model-supplied value was refused.
    #[error("{0}")]
    Input(#[from] ScheduleInputError),
    /// The durable store failed.
    #[error("{0}")]
    Storage(String),
    /// The task service is stopping.
    #[error("{0}")]
    Closed(String),
}

/// A clock sample used by every operation that computes an occurrence.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The Host-wide Schedule service.
pub struct ScheduleService {
    store: Arc<dyn ScheduleStore>,
    targets: Arc<dyn TargetSessions>,
    clock: Clock,
    new_session_interval_seconds: u64,
    tasks: Mutex<BTreeMap<String, ScheduleTask>>,
    on_changed: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl std::fmt::Debug for ScheduleService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .tasks
            .lock()
            .map(|tasks| tasks.len())
            .unwrap_or_default();
        formatter
            .debug_struct("ScheduleService")
            .field("tasks", &count)
            .finish_non_exhaustive()
    }
}

impl ScheduleService {
    /// Open the service and load every stored task.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic when the document cannot be read.
    pub fn open(
        store: Arc<dyn ScheduleStore>,
        targets: Arc<dyn TargetSessions>,
    ) -> Result<Self, ScheduleError> {
        let tasks = store.load().map_err(ScheduleError::Storage)?;
        let mut map = BTreeMap::new();
        for task in tasks {
            let id = task.record.id().to_owned();
            map.insert(id, task);
        }
        Ok(Self {
            store,
            targets,
            clock: Arc::new(|| chrono::Utc::now().timestamp_millis()),
            new_session_interval_seconds: 60,
            tasks: Mutex::new(map),
            on_changed: Mutex::new(None),
        })
    }

    /// Replace the clock sample source (a fake clock in tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Set the shortest spacing between Session-creating deliveries.
    #[must_use]
    pub fn with_new_session_interval_seconds(mut self, seconds: u64) -> Self {
        self.new_session_interval_seconds = seconds;
        self
    }

    /// Install the post-commit change listener.
    pub fn set_on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut slot) = self.on_changed.lock() {
            *slot = Some(listener);
        }
    }

    /// The configured minimum spacing between deliveries that each create a
    /// Session, in seconds.
    #[must_use]
    pub fn delivery_limits(&self) -> u64 {
        self.new_session_interval_seconds
    }

    /// The current clock sample.
    #[must_use]
    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    /// Every stored task as a catalog entry, in list order.
    #[must_use]
    pub fn catalog(&self) -> Vec<CatalogEntry> {
        let mut entries: Vec<CatalogEntry> = self
            .tasks
            .lock()
            .map(|tasks| tasks.values().cloned().map(CatalogEntry::new).collect())
            .unwrap_or_default();
        entries.sort_by(compare_entries);
        entries
    }

    /// Create one task with a Host-generated identity.
    ///
    /// # Errors
    ///
    /// Returns a model input refusal or the store diagnostic.
    pub fn create(
        &self,
        request: &CreateRequest,
        actor_session_id: Option<&str>,
        now: i64,
    ) -> Result<CatalogEntry, ScheduleError> {
        let id = format!("schedule-{}", uuid::Uuid::new_v4());
        let record = create_record(&id, &request.title, &request.prompt, &request.timing, now)?;
        let target_request = request.target.clone().unwrap_or_default();
        let target = self.resolve_target(&target_request)?;
        self.validate_target(&target)?;
        let created_at = format_four_digit_year_instant(now).unwrap_or_default();
        let task = ScheduleTask {
            record,
            target: target.clone(),
            involved_session_ids: involved(actor_session_id, &target, &[]),
            status: TaskStatus::Active,
            created_at: Some(created_at.clone()),
            updated_at: Some(created_at),
            last_delivery: None,
            delivery_history: Default::default(),
        };
        {
            let mut tasks = self.lock_tasks()?;
            tasks.insert(id, task.clone());
            self.persist(&tasks)?;
        }
        self.emit_changed();
        Ok(CatalogEntry::new(task))
    }

    /// Read one page of Host tasks without activating target Sessions.
    ///
    /// # Errors
    ///
    /// Returns `invalid_rule` for page bounds outside the accepted range.
    pub fn list(&self, request: &ListRequest) -> Result<ListResult, ScheduleError> {
        let (limit, offset) = resolve_list_page(request)?;
        let entries = self.catalog();
        let matching: Vec<CatalogEntry> = entries
            .into_iter()
            .filter(|entry| {
                request
                    .active
                    .is_none_or(|active| (entry.task.status == TaskStatus::Active) == active)
            })
            .collect();
        let total = matching.len();
        let page: Vec<CatalogEntry> = matching
            .into_iter()
            .skip(usize::try_from(offset).unwrap_or(usize::MAX))
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect();
        Ok(ListResult {
            shown: page.len(),
            items: page,
            total,
            limit,
            offset,
        })
    }

    /// Read one task without activating its target Sessions.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic when the task table is poisoned.
    pub fn view(&self, id: &str) -> Result<ViewResult, ScheduleError> {
        let tasks = self.lock_tasks()?;
        Ok(match tasks.get(id) {
            Some(task) => ViewResult::Task(Box::new(CatalogEntry::new(task.clone()))),
            None => ViewResult::NotFound { id: id.to_owned() },
        })
    }

    /// Update or delete one task.
    ///
    /// # Errors
    ///
    /// Returns a model input refusal or the store diagnostic.
    pub fn edit(
        &self,
        request: &EditRequest,
        actor_session_id: Option<&str>,
        now: i64,
    ) -> Result<EditResult, ScheduleError> {
        let (id, expected_updated_at, patch) = match request {
            EditRequest::Update {
                id,
                patch,
                expected_updated_at,
            } => {
                if patch.is_empty() {
                    return Err(ScheduleInputError::new(
                        "invalid_rule",
                        "An update patch requires at least one field.",
                    )
                    .into());
                }
                (id, expected_updated_at, Some(patch))
            }
            EditRequest::Delete {
                id,
                expected_updated_at,
            } => (id, expected_updated_at, None),
        };
        let replacement_target = match patch.and_then(|patch| patch.target.as_ref()) {
            Some(request) => Some(self.resolve_target(request)?),
            None => None,
        };
        let mut tasks = self.lock_tasks()?;
        let Some(current) = tasks.get(id).cloned() else {
            return Ok(EditResult::NotFound { id: id.clone() });
        };
        if let Some(expected) = expected_updated_at
            && current.updated_at.as_deref() != Some(expected.as_str())
        {
            return Ok(EditResult::Conflict { id: id.clone() });
        }
        let Some(patch) = patch else {
            tasks.remove(id);
            self.persist(&tasks)?;
            drop(tasks);
            self.emit_changed();
            return Ok(EditResult::Deleted { id: id.clone() });
        };
        let effective_target = replacement_target
            .clone()
            .unwrap_or_else(|| current.target.clone());
        if replacement_target.is_some() || patch.timing.is_some() || patch.active == Some(true) {
            self.validate_target(&effective_target)?;
        }
        let task = self.revised_task(&current, patch, replacement_target, actor_session_id, now)?;
        tasks.insert(id.clone(), task.clone());
        self.persist(&tasks)?;
        drop(tasks);
        self.emit_changed();
        Ok(EditResult::Task(Box::new(CatalogEntry::new(task))))
    }

    /// Delete every ended Host task, leaving active tasks armed.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic.
    pub fn delete_inactive(&self) -> Result<usize, ScheduleError> {
        let mut tasks = self.lock_tasks()?;
        let ended: Vec<String> = tasks
            .values()
            .filter(|task| task.status == TaskStatus::Ended)
            .map(|task| task.record.id().to_owned())
            .collect();
        if ended.is_empty() {
            return Ok(0);
        }
        for id in &ended {
            tasks.remove(id);
        }
        self.persist(&tasks)?;
        drop(tasks);
        self.emit_changed();
        Ok(ended.len())
    }

    /// Record one durably acknowledged delivery and advance the task.
    ///
    /// The inbox write itself belongs to the Session runtime; this call owns
    /// the durable receipt, the next target, and the ended transition.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic, or a coded failure when the record cannot
    /// be resolved.
    pub fn record_delivery(
        &self,
        id: &str,
        receipt: &DeliveryReceipt,
    ) -> Result<Option<CatalogEntry>, ScheduleError> {
        let mut tasks = self.lock_tasks()?;
        let Some(current) = tasks.get(id).cloned() else {
            return Ok(None);
        };
        let accepted = four_digit_year_epoch(&receipt.delivered_at).map_err(|_| {
            ScheduleError::Storage(
                "deliveredAt must be a canonical four-digit-year RFC 3339 UTC instant".to_owned(),
            )
        })?;
        let next = match &current.record {
            ScheduleRecord::RRule {
                rrule,
                scheduled_at,
                ..
            } => {
                let rule = RRule::parse(rrule, false).map_err(|error| {
                    ScheduleError::Storage(format!("stored rrule is invalid: {error}"))
                })?;
                let resolved = rule
                    .resolve(scheduled_at, accepted)
                    .map_err(ScheduleError::Storage)?;
                resolved.next_scheduled_at
            }
            record => next_occurrence(record, accepted)?,
        };
        let ended = next.is_none();
        let record = match (&current.record, next.clone()) {
            (
                ScheduleRecord::RRule {
                    id,
                    title,
                    prompt,
                    rrule,
                    ..
                },
                Some(next),
            ) => ScheduleRecord::RRule {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                rrule: rrule.clone(),
                scheduled_at: next,
            },
            (
                ScheduleRecord::Every {
                    id,
                    title,
                    prompt,
                    every_seconds,
                    ..
                },
                Some(next),
            ) => ScheduleRecord::Every {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                every_seconds: *every_seconds,
                scheduled_at: next,
            },
            (
                ScheduleRecord::Daily {
                    id,
                    title,
                    prompt,
                    time,
                    time_zone,
                    ..
                },
                Some(next),
            ) => ScheduleRecord::Daily {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                time: time.clone(),
                time_zone: time_zone.clone(),
                scheduled_at: next,
            },
            (
                ScheduleRecord::Weekly {
                    id,
                    title,
                    prompt,
                    time,
                    time_zone,
                    weekdays,
                    ..
                },
                Some(next),
            ) => ScheduleRecord::Weekly {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                time: time.clone(),
                time_zone: time_zone.clone(),
                weekdays: weekdays.clone(),
                scheduled_at: next,
            },
            _ => current.record.clone(),
        };
        let (target, involved_session_ids) = delivery_state(&current, receipt);
        let task = ScheduleTask {
            record,
            target,
            involved_session_ids,
            status: if ended {
                TaskStatus::Ended
            } else {
                current.status
            },
            last_delivery: Some(receipt.clone()),
            delivery_history: crate::store::append_delivery(
                &current,
                receipt,
                crate::store::DEFAULT_DELIVERY_HISTORY_DAYS,
                crate::store::DEFAULT_DELIVERY_HISTORY_RECORDS,
            ),
            ..current
        };
        tasks.insert(id.to_owned(), task.clone());
        self.persist(&tasks)?;
        drop(tasks);
        self.emit_changed();
        Ok(Some(CatalogEntry::new(task)))
    }

    /// Record one manual ("run now") delivery without consuming the scheduled
    /// occurrence. The oracle `runNow` keeps the task's `scheduledAt` while
    /// appending the receipt and history.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic, or a coded failure for a malformed
    /// acknowledgment instant.
    pub fn record_manual_delivery(
        &self,
        id: &str,
        receipt: &DeliveryReceipt,
    ) -> Result<Option<CatalogEntry>, ScheduleError> {
        let mut tasks = self.lock_tasks()?;
        let Some(current) = tasks.get(id).cloned() else {
            return Ok(None);
        };
        four_digit_year_epoch(&receipt.delivered_at).map_err(|_| {
            ScheduleError::Storage(
                "deliveredAt must be a canonical four-digit-year RFC 3339 UTC instant".to_owned(),
            )
        })?;
        let (target, involved_session_ids) = delivery_state(&current, receipt);
        let task = ScheduleTask {
            target,
            involved_session_ids,
            last_delivery: Some(receipt.clone()),
            delivery_history: crate::store::append_delivery(
                &current,
                receipt,
                crate::store::DEFAULT_DELIVERY_HISTORY_DAYS,
                crate::store::DEFAULT_DELIVERY_HISTORY_RECORDS,
            ),
            updated_at: Some(receipt.delivered_at.clone()),
            ..current
        };
        tasks.insert(id.to_owned(), task.clone());
        self.persist(&tasks)?;
        drop(tasks);
        self.emit_changed();
        Ok(Some(CatalogEntry::new(task)))
    }

    /// One newest-first page of saved deliveries for a task.
    ///
    /// # Errors
    ///
    /// Returns the store diagnostic or a cursor lookup failure.
    pub fn history(
        &self,
        id: &str,
        limit: usize,
        before: Option<&str>,
    ) -> Result<Value, ScheduleError> {
        let task = self
            .tasks
            .lock()
            .map_err(|_| ScheduleError::Closed("schedule service is closed".to_owned()))?
            .get(id)
            .cloned();
        let Some(task) = task else {
            return Ok(serde_json::json!({ "id": id, "code": "schedule_not_found" }));
        };
        crate::store::delivery_history_page(
            &task,
            limit,
            before,
            crate::store::DEFAULT_DELIVERY_HISTORY_DAYS,
            crate::store::DEFAULT_DELIVERY_HISTORY_RECORDS,
        )
        .map_err(|error| {
            if error == "delivery_cursor_not_found" {
                ScheduleError::Input(ScheduleInputError::new(
                    "delivery_cursor_not_found",
                    "Delivery cursor was not found in the saved history.",
                ))
            } else {
                ScheduleError::Storage(error)
            }
        })
    }

    /// The stored task, if any.
    #[must_use]
    pub fn task(&self, id: &str) -> Option<ScheduleTask> {
        self.tasks
            .lock()
            .ok()
            .and_then(|tasks| tasks.get(id).cloned())
    }

    fn lock_tasks(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, ScheduleTask>>, ScheduleError> {
        self.tasks
            .lock()
            .map_err(|_| ScheduleError::Storage("the schedule task table is poisoned".to_owned()))
    }

    fn persist(&self, tasks: &BTreeMap<String, ScheduleTask>) -> Result<(), ScheduleError> {
        let values: Vec<ScheduleTask> = tasks.values().cloned().collect();
        self.store.save(&values).map_err(ScheduleError::Storage)
    }

    fn emit_changed(&self) {
        if let Ok(listener) = self.on_changed.lock()
            && let Some(listener) = listener.as_ref()
        {
            listener();
        }
    }

    fn resolve_target(
        &self,
        request: &TargetRequest,
    ) -> Result<ScheduleTarget, ScheduleInputError> {
        match request {
            TargetRequest::Session { session_id } => Ok(ScheduleTarget::Session {
                session_id: session_id.clone(),
            }),
            TargetRequest::NewOnce { create } => {
                self.require_session_creation()?;
                Ok(ScheduleTarget::NewOnce {
                    session_id: format!("session-{}", uuid::Uuid::new_v4()),
                    create: create_spec(create)?,
                })
            }
            TargetRequest::New { create } => {
                self.require_session_creation()?;
                Ok(ScheduleTarget::New {
                    create: create_spec(create)?,
                })
            }
        }
    }

    fn validate_target(&self, target: &ScheduleTarget) -> Result<(), ScheduleInputError> {
        if matches!(target, ScheduleTarget::New { .. }) {
            return self.require_session_creation();
        }
        let Some(session_id) = target.session_id() else {
            return Ok(());
        };
        if self.targets.is_archived(session_id) {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                format!("target Session \"{session_id}\" is archived."),
            ));
        }
        match self.targets.session(session_id) {
            Some(session) if session.delegation_depth > 0 => Err(ScheduleInputError::new(
                "subagent_session",
                SUBAGENT_SESSION_REFUSAL,
            )),
            Some(_) => Ok(()),
            None if matches!(target, ScheduleTarget::NewOnce { .. }) => {
                self.require_session_creation()
            }
            None => Err(ScheduleInputError::new(
                "invalid_rule",
                format!("target Session \"{session_id}\" does not exist."),
            )),
        }
    }

    fn require_session_creation(&self) -> Result<(), ScheduleInputError> {
        if !self.targets.creation_available() {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                "This Host cannot create Sessions; choose an existing Session target.",
            ));
        }
        Ok(())
    }

    fn revised_task(
        &self,
        current: &ScheduleTask,
        patch: &SchedulePatch,
        replacement_target: Option<ScheduleTarget>,
        actor_session_id: Option<&str>,
        now: i64,
    ) -> Result<ScheduleTask, ScheduleError> {
        let next_target = replacement_target.unwrap_or_else(|| current.target.clone());
        let resume = patch.active == Some(true);
        let title = patch
            .title
            .as_deref()
            .unwrap_or_else(|| current.record.title());
        let prompt = patch
            .prompt
            .as_deref()
            .unwrap_or_else(|| current.record.prompt());
        let changed = match &patch.timing {
            Some(timing) => timing_differs(timing, &current.record)?,
            None => false,
        };
        let timing = patch
            .timing
            .clone()
            .or_else(|| resume.then(|| current.record.timing()));
        let record = match timing {
            Some(timing) => {
                let id = current.record.id().to_owned();
                create_record(&id, &schedule_title(title)?, prompt, &timing, now)
                    .map_err(|error| resume_failure(error, resume, changed))?
            }
            None => update_record(&current.record, Some(title), Some(prompt), None, now, false)?,
        };
        let status = if patch.active == Some(false) {
            TaskStatus::Paused
        } else if patch.active == Some(true) || (changed && current.status == TaskStatus::Ended) {
            TaskStatus::Active
        } else {
            current.status
        };
        Ok(ScheduleTask {
            record,
            involved_session_ids: involved(
                actor_session_id,
                &next_target,
                &current.involved_session_ids,
            ),
            target: next_target,
            status,
            created_at: current.created_at.clone(),
            updated_at: Some(revised_at(current, now)),
            last_delivery: current.last_delivery.clone(),
            delivery_history: current.delivery_history.clone(),
        })
    }
}

/// Target and involvement after one acknowledged delivery.
///
/// Ports the oracle `delivered`: a `new_once` target becomes the reserved
/// Session on its first delivery, and every non-`new` delivery records the
/// target Session in the involvement list.
fn delivery_state(
    current: &ScheduleTask,
    receipt: &DeliveryReceipt,
) -> (ScheduleTarget, Vec<String>) {
    match &current.target {
        ScheduleTarget::New { .. } => {
            (current.target.clone(), current.involved_session_ids.clone())
        }
        ScheduleTarget::NewOnce { .. } | ScheduleTarget::Session { .. } => {
            let mut involved = current.involved_session_ids.clone();
            if !involved.iter().any(|id| id == &receipt.target_session_id) {
                involved.push(receipt.target_session_id.clone());
            }
            let target = match &current.target {
                ScheduleTarget::NewOnce { .. } => ScheduleTarget::Session {
                    session_id: receipt.target_session_id.clone(),
                },
                _ => current.target.clone(),
            };
            (target, involved)
        }
    }
}

fn resume_failure(error: ScheduleInputError, resume: bool, changed: bool) -> ScheduleInputError {
    if resume && !changed && error.code == "not_future" {
        return ScheduleInputError::no_future_occurrence();
    }
    error
}

fn create_spec(spec: &CreateSpec) -> Result<CreateSpec, ScheduleInputError> {
    if spec.cwd.as_deref() == Some("") || spec.agent_preset.as_deref() == Some("") {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "target create cwd and agentPreset must be non-empty when present.",
        ));
    }
    Ok(spec.clone())
}

fn involved(
    actor_session_id: Option<&str>,
    target: &ScheduleTarget,
    previous: &[String],
) -> Vec<String> {
    let mut ids: Vec<String> = previous.to_vec();
    let mut push = |value: &str| {
        if !ids.iter().any(|existing| existing == value) {
            ids.push(value.to_owned());
        }
    };
    if let Some(actor) = actor_session_id {
        push(actor);
    }
    if let Some(session_id) = target.session_id() {
        push(session_id);
    }
    ids
}

/// A change time strictly after the stored one, so `expectedUpdatedAt` detects
/// every later change across a clock rollback.
fn revised_at(task: &ScheduleTask, now: i64) -> String {
    let previous = task
        .updated_at
        .as_deref()
        .and_then(|text| four_digit_year_epoch(text).ok())
        .map(|epoch| epoch.saturating_add(1))
        .unwrap_or(now);
    format_four_digit_year_instant(now.max(previous)).unwrap_or_default()
}

fn resolve_list_page(request: &ListRequest) -> Result<(i64, i64), ScheduleInputError> {
    let limit = request.limit.unwrap_or(DEFAULT_LIST_LIMIT);
    let offset = request.offset.unwrap_or(0);
    if !(1..=MAX_LIST_LIMIT).contains(&limit) || offset < 0 {
        return Err(ScheduleInputError::new("invalid_rule", LIST_BOUNDS_MESSAGE));
    }
    Ok((limit, offset))
}

/// Keep actionable schedules first and pagination stable across equal
/// timestamps.
fn compare_entries(left: &CatalogEntry, right: &CatalogEntry) -> std::cmp::Ordering {
    let left_task = left.task();
    let right_task = right.task();
    let left_active = left_task.status == TaskStatus::Active;
    let right_active = right_task.status == TaskStatus::Active;
    if left_active != right_active {
        return if left_active {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        };
    }
    if left_active {
        return left_task
            .record
            .scheduled_at()
            .cmp(right_task.record.scheduled_at())
            .then_with(|| left_task.record.id().cmp(right_task.record.id()));
    }
    let recency = |task: &ScheduleTask| -> String {
        task.last_delivery
            .as_ref()
            .map(|receipt| receipt.delivered_at.clone())
            .or_else(|| task.updated_at.clone())
            .or_else(|| task.created_at.clone())
            .unwrap_or_else(|| task.record.scheduled_at().to_owned())
    };
    recency(right_task)
        .cmp(&recency(left_task))
        .then_with(|| left_task.record.id().cmp(right_task.record.id()))
}

/// Whether a requested timing differs from a stored record's timing after
/// normalization, so an equivalent spelling does not recompute the occurrence.
fn timing_differs(
    timing: &ScheduleTiming,
    record: &ScheduleRecord,
) -> Result<bool, ScheduleInputError> {
    Ok(normalized_timing(timing)? != normalized_timing(&record.timing())?)
}

fn normalized_timing(timing: &ScheduleTiming) -> Result<Value, ScheduleInputError> {
    Ok(match timing {
        ScheduleTiming::After { after_seconds } => json!({
            "kind": "after", "after_seconds": after_seconds
        }),
        ScheduleTiming::At(at) => {
            let value = match at {
                Value::String(text) => parse_offset_instant(text).map_err(|_| {
                    ScheduleInputError::new(
                        "invalid_rule",
                        "at must use YYYY-MM-DDTHH:mm:ss with optional 1-3 digit fractional seconds and an explicit Z or numeric offset.",
                    )
                })?,
                Value::Object(_) => parse_local_at_value(at)?,
                _ => {
                    return Err(ScheduleInputError::new(
                        "invalid_rule",
                        "at must be an explicit-offset string or local calendar object.",
                    ));
                }
            };
            json!({"kind": "at", "at": value})
        }
        ScheduleTiming::Every { every_seconds } => json!({
            "kind": "every", "every_seconds": every_seconds
        }),
        ScheduleTiming::Daily { time, time_zone } => {
            let time = crate::domain::normalize_clock_time(time).ok_or_else(|| {
                ScheduleInputError::new(
                    "invalid_rule",
                    "daily must contain exactly time and time_zone, with time HH:mm:ss and optional 1-3 fractional digits.",
                )
            })?;
            let time_zone = crate::instant::canonicalize_time_zone(time_zone).map_err(|_| {
                ScheduleInputError::new(
                    "invalid_time_zone",
                    "time_zone must be UTC or a valid IANA Area/Location name.",
                )
            })?;
            json!({"kind": "daily", "time": time, "time_zone": time_zone})
        }
        ScheduleTiming::Weekly {
            time,
            time_zone,
            weekdays,
        } => {
            let time = crate::domain::normalize_clock_time(time).ok_or_else(|| {
                ScheduleInputError::new(
                    "invalid_rule",
                    "weekly must contain exactly time, time_zone, and weekdays, with time HH:mm:ss and optional 1-3 fractional digits.",
                )
            })?;
            let time_zone = crate::instant::canonicalize_time_zone(time_zone).map_err(|_| {
                ScheduleInputError::new(
                    "invalid_time_zone",
                    "time_zone must be UTC or a valid IANA Area/Location name.",
                )
            })?;
            let weekdays = crate::domain::normalize_weekdays(weekdays)?;
            json!({
                "kind": "weekly", "time": time, "time_zone": time_zone, "weekdays": weekdays
            })
        }
        ScheduleTiming::Cron {
            expression,
            time_zone,
        } => json!({
            "kind": "cron", "expression": expression, "time_zone": time_zone
        }),
        ScheduleTiming::RRule { rrule } => {
            json!({"kind": "rrule", "rrule": normalize_rrule(rrule)?})
        }
    })
}

fn parse_local_at_value(at: &Value) -> Result<i64, ScheduleInputError> {
    let Some(object) = at.as_object() else {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "at must be an explicit-offset string or local calendar object.",
        ));
    };
    let expected = ["date", "time", "time_zone"];
    if object.len() != expected.len() || !expected.iter().all(|key| object.contains_key(*key)) {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "Local at must contain exactly date, time, and time_zone.",
        ));
    }
    let (Some(date), Some(time)) = (
        object.get("date").and_then(Value::as_str),
        object.get("time").and_then(Value::as_str),
    ) else {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "Local at date and time must be strings.",
        ));
    };
    let Some(time_zone) = object.get("time_zone").and_then(Value::as_str) else {
        return Err(ScheduleInputError::new(
            "invalid_time_zone",
            "time_zone must be a string.",
        ));
    };
    let time_zone = crate::instant::canonicalize_time_zone(time_zone).map_err(|_| {
        ScheduleInputError::new(
            "invalid_time_zone",
            "time_zone must be UTC or a valid IANA Area/Location name.",
        )
    })?;
    let Some(zone) = crate::instant::Zone::parse(&time_zone).ok() else {
        return Err(ScheduleInputError::new(
            "invalid_time_zone",
            "time_zone must be UTC or a valid IANA Area/Location name.",
        ));
    };
    let Some(local) = local_calendar(date, time) else {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "Local at requires date YYYY-MM-DD and time HH:mm:ss with optional one-to-three digit milliseconds.",
        ));
    };
    zone.resolve_local(local).ok_or_else(|| {
        ScheduleInputError::new(
            "invalid_rule",
            "The local at time does not exist in the selected time zone.",
        )
    })
}

fn local_calendar(date: &str, time: &str) -> Option<chrono::NaiveDateTime> {
    let clock = crate::domain::normalize_clock_time(time)?;
    let mut date_parts = date.split('-');
    let (Some(year), Some(month), Some(day), None) = (
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
    ) else {
        return None;
    };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let year: i32 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    let day: u32 = day.parse().ok()?;
    if year == 0 {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let hours = clock[0..2].parse::<u32>().ok()?;
    let minutes = clock[3..5].parse::<u32>().ok()?;
    let seconds = clock[6..8].parse::<u32>().ok()?;
    let millis = clock[9..12].parse::<u32>().ok()?;
    date.and_hms_milli_opt(hours, minutes, seconds, millis)
}

/// One stable two-field error value the tools can return.
#[must_use]
pub fn error_value(error: &ScheduleInputError) -> Value {
    json!({"code": error.code, "message": error.message})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryStore;

    struct FakeTargets {
        sessions: Vec<(&'static str, u32)>,
        create: bool,
    }

    impl TargetSessions for FakeTargets {
        fn session(&self, session_id: &str) -> Option<TargetSession> {
            self.sessions
                .iter()
                .find(|(id, _)| *id == session_id)
                .map(|(_, depth)| TargetSession {
                    delegation_depth: *depth,
                })
        }

        fn creation_available(&self) -> bool {
            self.create
        }
    }

    fn build_service(targets: Vec<(&'static str, u32)>, create: bool) -> ScheduleService {
        ScheduleService::open(
            Arc::new(MemoryStore::new()),
            Arc::new(FakeTargets {
                sessions: targets,
                create,
            }),
        )
        .expect("open")
    }

    fn daily() -> ScheduleTiming {
        ScheduleTiming::RRule {
            rrule: "DTSTART:20260916T010000Z\nRRULE:FREQ=DAILY".to_owned(),
        }
    }

    fn request(target: TargetRequest) -> CreateRequest {
        CreateRequest {
            title: "Queue check".to_owned(),
            prompt: "Check the queue".to_owned(),
            timing: daily(),
            target: Some(target),
        }
    }

    const NOW: i64 = 1_789_516_800_000;

    #[test]
    fn creates_a_task_for_this_session_and_reports_model_fields() {
        let service = build_service(vec![("original", 0)], false);
        let entry = service
            .create(
                &request(TargetRequest::Session {
                    session_id: "original".to_owned(),
                }),
                Some("original"),
                NOW,
            )
            .expect("create");
        assert!(entry.id().starts_with("schedule-"));
        let value = entry.to_model_value();
        assert_eq!(value["kind"], "rrule");
        assert_eq!(value["title"], "Queue check");
        assert_eq!(value["prompt"], "Check the queue");
        assert_eq!(value["scheduledAt"], "2026-09-16T01:00:00.000Z");
        assert_eq!(value["scheduledAtLocal"], "2026-09-16T01:00:00+00:00");
        assert_eq!(
            value["target"],
            json!({"kind": "session", "sessionId": "original"})
        );
        assert_eq!(value["status"], "active");
        assert_eq!(value["updatedAt"], "2026-09-16T00:00:00.000Z");
        assert!(value.get("createdAt").is_none());
        assert_eq!(
            entry.task().involved_session_ids,
            vec!["original".to_owned()]
        );
    }

    #[test]
    fn refuses_a_missing_session_target_and_a_delegated_one() {
        let service = build_service(vec![("child", 1)], false);
        let error = service
            .create(
                &request(TargetRequest::Session {
                    session_id: "missing".to_owned(),
                }),
                None,
                NOW,
            )
            .expect_err("missing target");
        assert_eq!(
            error,
            ScheduleError::Input(ScheduleInputError::new(
                "invalid_rule",
                "target Session \"missing\" does not exist."
            ))
        );
        let error = service
            .create(
                &request(TargetRequest::Session {
                    session_id: "child".to_owned(),
                }),
                None,
                NOW,
            )
            .expect_err("delegated target");
        assert_eq!(
            error,
            ScheduleError::Input(ScheduleInputError::new(
                "subagent_session",
                SUBAGENT_SESSION_REFUSAL
            ))
        );
    }

    #[test]
    fn refuses_new_targets_without_a_session_provider() {
        let service = build_service(Vec::new(), false);
        let error = service
            .create(
                &request(TargetRequest::New {
                    create: CreateSpec::default(),
                }),
                None,
                NOW,
            )
            .expect_err("no provider");
        assert_eq!(
            error,
            ScheduleError::Input(ScheduleInputError::new(
                "invalid_rule",
                "This Host cannot create Sessions; choose an existing Session target."
            ))
        );
        let service = build_service(Vec::new(), true);
        let entry = service
            .create(
                &request(TargetRequest::NewOnce {
                    create: CreateSpec::default(),
                }),
                None,
                NOW,
            )
            .expect("reserve");
        let target = entry.task().target.clone();
        let ScheduleTarget::NewOnce { session_id, .. } = target else {
            panic!("expected new_once");
        };
        assert!(session_id.starts_with("session-"));
    }

    #[test]
    fn lists_active_then_paused_with_pages() {
        let service = build_service(vec![("original", 0)], false);
        let first = service
            .create(
                &request(TargetRequest::Session {
                    session_id: "original".to_owned(),
                }),
                Some("original"),
                NOW,
            )
            .expect("first");
        let second = service
            .create(
                &CreateRequest {
                    timing: ScheduleTiming::RRule {
                        rrule: "DTSTART:20260916T020000Z\nRRULE:FREQ=DAILY".to_owned(),
                    },
                    ..request(TargetRequest::Session {
                        session_id: "original".to_owned(),
                    })
                },
                Some("original"),
                NOW,
            )
            .expect("second");
        service
            .edit(
                &EditRequest::Update {
                    id: second.id().to_owned(),
                    patch: SchedulePatch {
                        active: Some(false),
                        ..SchedulePatch::default()
                    },
                    expected_updated_at: None,
                },
                Some("original"),
                NOW,
            )
            .expect("pause");
        let page = service.list(&ListRequest::default()).expect("list");
        assert_eq!(page.total, 2);
        assert_eq!(page.limit, DEFAULT_LIST_LIMIT);
        assert_eq!(page.shown, 2);
        assert_eq!(page.items[0].id(), first.id());
        assert_eq!(page.items[1].id(), second.id());
        let active = service
            .list(&ListRequest {
                active: Some(true),
                ..ListRequest::default()
            })
            .expect("active");
        assert_eq!(active.total, 1);
        let paused = service
            .list(&ListRequest {
                active: Some(false),
                ..ListRequest::default()
            })
            .expect("paused");
        assert_eq!(paused.total, 1);
        let bounds = service
            .list(&ListRequest {
                limit: Some(0),
                ..ListRequest::default()
            })
            .expect_err("bounds");
        assert_eq!(
            bounds,
            ScheduleError::Input(ScheduleInputError::new("invalid_rule", LIST_BOUNDS_MESSAGE))
        );
    }

    #[test]
    fn edits_revision_guarded_fields_and_deletes() {
        let service = build_service(vec![("original", 0)], false);
        let created = service
            .create(
                &request(TargetRequest::Session {
                    session_id: "original".to_owned(),
                }),
                Some("original"),
                NOW,
            )
            .expect("create");
        let updated_at = created.task().updated_at.clone();
        let edited = service
            .edit(
                &EditRequest::Update {
                    id: created.id().to_owned(),
                    patch: SchedulePatch {
                        title: Some("Renamed".to_owned()),
                        ..SchedulePatch::default()
                    },
                    expected_updated_at: updated_at.clone(),
                },
                Some("original"),
                NOW,
            )
            .expect("edit");
        let EditResult::Task(edited) = edited else {
            panic!("expected task");
        };
        assert_eq!(edited.record().title(), "Renamed");
        assert_eq!(
            edited.task().updated_at.as_deref(),
            Some("2026-09-16T00:00:00.001Z")
        );
        let conflict = service
            .edit(
                &EditRequest::Update {
                    id: created.id().to_owned(),
                    patch: SchedulePatch {
                        title: Some("Stale".to_owned()),
                        ..SchedulePatch::default()
                    },
                    expected_updated_at: updated_at,
                },
                Some("original"),
                NOW,
            )
            .expect("conflict");
        assert_eq!(
            conflict,
            EditResult::Conflict {
                id: created.id().to_owned()
            }
        );
        let deleted = service
            .edit(
                &EditRequest::Delete {
                    id: created.id().to_owned(),
                    expected_updated_at: None,
                },
                Some("original"),
                NOW,
            )
            .expect("delete");
        assert_eq!(
            deleted,
            EditResult::Deleted {
                id: created.id().to_owned()
            }
        );
        assert!(matches!(
            service.view(created.id()).expect("view"),
            ViewResult::NotFound { .. }
        ));
    }

    #[test]
    fn pauses_and_resumes_at_the_next_future_occurrence() {
        let service = build_service(vec![("original", 0)], false);
        let created = service
            .create(
                &request(TargetRequest::Session {
                    session_id: "original".to_owned(),
                }),
                Some("original"),
                NOW,
            )
            .expect("create");
        let paused = service
            .edit(
                &EditRequest::Update {
                    id: created.id().to_owned(),
                    patch: SchedulePatch {
                        active: Some(false),
                        ..SchedulePatch::default()
                    },
                    expected_updated_at: None,
                },
                Some("original"),
                NOW,
            )
            .expect("pause");
        let EditResult::Task(paused) = paused else {
            panic!("expected task");
        };
        assert_eq!(paused.task().status, TaskStatus::Paused);
        assert_eq!(paused.record().scheduled_at(), "2026-09-16T01:00:00.000Z");
        let later = 1_789_675_200_000; // 2026-09-17T12:00:00.000Z
        let resumed = service
            .edit(
                &EditRequest::Update {
                    id: created.id().to_owned(),
                    patch: SchedulePatch {
                        active: Some(true),
                        ..SchedulePatch::default()
                    },
                    expected_updated_at: None,
                },
                Some("original"),
                later,
            )
            .expect("resume");
        let EditResult::Task(resumed) = resumed else {
            panic!("expected task");
        };
        assert_eq!(resumed.task().status, TaskStatus::Active);
        assert_eq!(resumed.record().scheduled_at(), "2026-09-18T01:00:00.000Z");
    }

    #[test]
    fn records_a_delivery_and_advances_the_occurrence() {
        let service = build_service(vec![("original", 0)], false);
        let created = service
            .create(
                &request(TargetRequest::Session {
                    session_id: "original".to_owned(),
                }),
                Some("original"),
                NOW,
            )
            .expect("create");
        let receipt = DeliveryReceipt {
            scheduled_at: "2026-09-16T01:00:00.000Z".to_owned(),
            delivered_at: "2026-09-16T01:00:01.000Z".to_owned(),
            message_id: "message-1".to_owned(),
            target_session_id: "original".to_owned(),
        };
        let advanced = service
            .record_delivery(created.id(), &receipt)
            .expect("record")
            .expect("present");
        assert_eq!(
            advanced.task().last_delivery.as_ref().expect("last"),
            &receipt
        );
        assert_eq!(advanced.record().scheduled_at(), "2026-09-17T01:00:00.000Z");
        let value = advanced.to_model_value();
        assert_eq!(
            value["lastDelivery"],
            json!({
                "scheduledAt": "2026-09-16T01:00:00.000Z",
                "deliveredAt": "2026-09-16T01:00:01.000Z",
                "targetSessionId": "original"
            })
        );
    }
}
