//! Background job registry and the `job_output` / `job_list` / `job_kill` tools.
//!
//! Ports the oracle's `ctx.jobs` seam (`packages/jobs/jobs`) and its model-facing
//! consumers (`packages/jobs/tool-jobs`). A producer registers a job with a
//! label, an optional owning session, and a starter that returns
//! [`JobHooks`]; the registry owns identity (`<kind>-<short-uuid>`), lifecycle
//! state, the bounded output ring, the model's consuming cursor, and admission.
//!
//! Ownership fences a job to the session that started it: job controls are
//! reachable only by callers whose session id matches, while an unowned job
//! stays open. Settlement releases every live waiter before it announces.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod render;
mod ring;
mod tools;

pub use render::{
    PublicJobSnapshot, fit_with_suffix, job_detail, public_job, render_model_delta, status_line,
    truncate_tail,
};
pub use ring::{JobChunk, OutputRing, OutputRingRead};
pub use tools::{
    DEFAULT_WAIT_TIMEOUT_MS, JobKillTool, JobListTool, JobOutputTool, MAX_WAIT_TIMEOUT_MS,
    public_job_schema, public_job_value, register_tools,
};

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Default maximum number of active jobs per exact owner, or in the shared
/// unowned bucket.
pub const DEFAULT_MAX_CONCURRENT_JOBS_PER_OWNER: usize = 10;
/// Default live ring retention per job, in UTF-8 bytes.
pub const DEFAULT_RETAIN_BYTES: usize = 262_144;
/// Default ring retention kept after settlement, in UTF-8 bytes.
pub const DEFAULT_SETTLED_RETAIN_BYTES: usize = 16_384;
/// Default poll interval for pull sources, in milliseconds.
pub const DEFAULT_PUMP_POLL_MS: u64 = 150;

/// Registry-issued job identity (`<kind>-<short-uuid>`).
pub type JobId = String;

/// Job lifecycle: `running`, optionally `stopping`, then exactly one terminal
/// status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JobStatus {
    /// Still running.
    #[default]
    Running,
    /// A termination was requested; settlement is pending.
    Stopping,
    /// The producer finished.
    Completed,
    /// The job was cancelled.
    Killed,
    /// The producer broke.
    Failed,
}

impl JobStatus {
    /// Stable model-facing string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Completed => "completed",
            Self::Killed => "killed",
            Self::Failed => "failed",
        }
    }

    /// Whether no further transition is possible.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Killed | Self::Failed)
    }
}

/// Stream label of one output chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobChannel {
    /// Captured standard output.
    Stdout,
    /// Captured standard error.
    Stderr,
    /// Producer narration that only observers see.
    Log,
}

impl JobChannel {
    /// Stable string used by the wire projection.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::Log => "log",
        }
    }
}

/// How a producer's work ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JobOutcomeStatus {
    /// Finished normally, whatever its exit code.
    #[default]
    Completed,
    /// Cancelled.
    Killed,
    /// Broke.
    Failed,
}

impl JobOutcomeStatus {
    /// Stable model-facing string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Killed => "killed",
            Self::Failed => "failed",
        }
    }

    fn to_status(self) -> JobStatus {
        match self {
            Self::Completed => JobStatus::Completed,
            Self::Killed => JobStatus::Killed,
            Self::Failed => JobStatus::Failed,
        }
    }
}

/// Why a job settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobSettleCause {
    /// The producer finished.
    Producer,
    /// [`JobRegistry::kill`] ran first.
    Kill,
    /// Owner or service teardown cancelled it.
    Teardown,
}

/// Terminal result supplied by a producer through [`JobHooks`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobOutcome {
    /// How the job ended.
    pub status: JobOutcomeStatus,
    /// Terminal reason rendered into status lines (`exit code: 3`).
    pub detail: Option<String>,
    /// Exit code of the process the job ran.
    pub exit_code: Option<i32>,
    /// Return value for jobs whose result is a value rather than a stream.
    pub result: Option<String>,
}

impl JobOutcome {
    /// A completed job carrying a terminal detail.
    #[must_use]
    pub fn completed(detail: impl Into<String>) -> Self {
        Self {
            status: JobOutcomeStatus::Completed,
            detail: Some(detail.into()),
            ..Self::default()
        }
    }

    /// A killed job carrying a terminal detail.
    #[must_use]
    pub fn killed(detail: impl Into<String>) -> Self {
        Self {
            status: JobOutcomeStatus::Killed,
            detail: Some(detail.into()),
            ..Self::default()
        }
    }

    /// A failed job carrying a terminal detail.
    #[must_use]
    pub fn failed(detail: impl Into<String>) -> Self {
        Self {
            status: JobOutcomeStatus::Failed,
            detail: Some(detail.into()),
            ..Self::default()
        }
    }
}

/// One incremental read from a [`JobOutputSource`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobSourceRead {
    /// Text captured since the requested offset.
    pub text: String,
    /// Whole-stream offset to resume from.
    pub next_offset: u64,
    /// The requested offset slid out of the source's retained window.
    pub lossy: bool,
    /// Host path of a file holding the complete stream, when the source keeps one.
    pub spill_path: Option<String>,
}

/// A pull source the registry pumps into the job's output ring.
pub trait JobOutputSource: Send + Sync {
    /// Stream label attached to every chunk this source yields.
    fn channel(&self) -> Option<JobChannel>;

    /// Read everything captured since `from_byte` without consuming it.
    fn read(&self, from_byte: u64) -> JobSourceRead;
}

/// Hooks through which the runtime controls and observes producer work.
pub struct JobHooks {
    /// Request termination. Synchronous, idempotent; the reason is forwarded
    /// verbatim and merged into a killed settlement's detail.
    pub cancel: CancelFn,
    /// Resolves when the producer released its resources.
    pub done: Pin<Box<dyn Future<Output = JobOutcome> + Send>>,
}

/// One consuming registry read.
#[derive(Clone, Debug)]
pub struct JobRead {
    /// Ring chunks appended since the model cursor, in offset order.
    pub chunks: Vec<JobChunk>,
    /// The cursor fell below the oldest retained byte.
    pub lossy: bool,
    /// The producer's result, handed out by the first read after settlement.
    pub result: Option<String>,
    /// The job's state at read time.
    pub job: JobView,
}

/// Ring coordinates and the spill files behind them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobOutputView {
    /// Offset the next chunk starts at.
    pub total: u64,
    /// Oldest retained byte.
    pub earliest: u64,
    /// Complete-stream files the job's sources currently keep.
    pub spill_paths: Vec<String>,
}

/// A fresh read-only projection of one job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobView {
    /// Registry-issued id.
    pub id: JobId,
    /// Producer kind.
    pub kind: String,
    /// Producer-supplied one-line label.
    pub label: String,
    /// Owning session; absent for an unowned job.
    pub owner: Option<String>,
    /// Producer-owned cap for complete model-facing reads, in UTF-8 bytes.
    pub output_limit_bytes: Option<usize>,
    /// Current lifecycle state.
    pub status: JobStatus,
    /// The producer's live progress line; cleared at settlement.
    pub progress: Option<String>,
    /// Terminal reason; a recorded kill reason is merged in.
    pub detail: Option<String>,
    /// Exit code the producer reported at settlement.
    pub exit_code: Option<i32>,
    /// Epoch ms when the job was registered.
    pub started_at: u64,
    /// Epoch ms when the job settled.
    pub finished_at: Option<u64>,
    /// Output-ring coordinates.
    pub output: JobOutputView,
}

/// The producer face of one registered job.
#[derive(Clone)]
pub struct JobHandle {
    inner: Arc<JobInner>,
}

impl std::fmt::Debug for JobHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JobHandle")
            .field("id", &self.inner.id)
            .finish()
    }
}

impl JobHandle {
    /// The registry-issued id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.inner.id
    }

    /// Append one chunk to the output ring.
    pub fn append(&self, text: &str, channel: Option<JobChannel>, gap_before: bool) {
        self.inner.append(text, channel, gap_before);
    }

    /// Replace the live progress line.
    pub fn update_progress(&self, line: &str) {
        self.inner.update_progress(line);
    }
}

/// Producer declaration passed to [`JobRegistry::start`].
pub struct JobSpec {
    /// Producer kind —also the id prefix.
    pub kind: String,
    /// One-line model-facing label (the command).
    pub label: String,
    /// Owning session; access is fenced by it.
    pub owner: Option<String>,
    /// Model-facing byte cap for each complete read.
    pub output_limit_bytes: Option<usize>,
    /// Pull sources the registry pumps into the ring.
    pub output: Vec<Arc<dyn JobOutputSource>>,
    /// Start the work after admission and return its hooks.
    pub run: Box<dyn FnOnce(JobHandle) -> JobHooks + Send>,
}

impl std::fmt::Debug for JobSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JobSpec")
            .field("kind", &self.kind)
            .field("label", &self.label)
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}

/// A coded job failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct JobError {
    /// Stable machine code (`JOB_*`).
    pub code: String,
    /// Model-facing message.
    pub message: String,
}

impl JobError {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Unknown job id.
    #[must_use]
    pub fn not_found(id: &str) -> Self {
        Self::new("JOB_NOT_FOUND", format!("unknown job {id}"))
    }

    /// A job fenced to another session.
    #[must_use]
    pub fn foreign(id: &str) -> Self {
        Self::new(
            "JOB_FOREIGN_SESSION",
            format!("job {id} belongs to another session"),
        )
    }
}

impl From<JobError> for dsh_tools::ToolError {
    fn from(error: JobError) -> Self {
        Self::new(error.code, error.message)
    }
}

/// Registry allocation and retention settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobRegistryConfig {
    /// Maximum `running` plus `stopping` jobs per exact owner.
    pub max_concurrent_jobs_per_owner: usize,
    /// Live ring retention per job, in UTF-8 bytes.
    pub retain_bytes: usize,
    /// Ring retention kept after settlement, in UTF-8 bytes.
    pub settled_retain_bytes: usize,
    /// Poll interval for a job's pull sources.
    pub pump_poll_ms: u64,
}

impl Default for JobRegistryConfig {
    fn default() -> Self {
        Self {
            max_concurrent_jobs_per_owner: DEFAULT_MAX_CONCURRENT_JOBS_PER_OWNER,
            retain_bytes: DEFAULT_RETAIN_BYTES,
            settled_retain_bytes: DEFAULT_SETTLED_RETAIN_BYTES,
            pump_poll_ms: DEFAULT_PUMP_POLL_MS,
        }
    }
}

impl JobRegistryConfig {
    /// Reject values the registry cannot honor.
    pub fn validate(&self) -> Result<(), String> {
        if self.max_concurrent_jobs_per_owner == 0 {
            return Err("maxConcurrentJobsPerOwner must be at least 1".to_owned());
        }
        if self.retain_bytes == 0 {
            return Err("retainBytes must be at least 1".to_owned());
        }
        if self.settled_retain_bytes == 0 {
            return Err("settledRetainBytes must be at least 1".to_owned());
        }
        if self.pump_poll_ms == 0 {
            return Err("pumpPollMs must be at least 1".to_owned());
        }
        Ok(())
    }
}

/// Result of one [`JobRegistry::kill`] request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillOutcome {
    /// Cancellation was requested; settlement is pending.
    Requested,
    /// The job had already settled.
    AlreadyFinished,
}

#[derive(Default)]
struct JobState {
    status: JobStatus,
    progress: Option<String>,
    detail: Option<String>,
    exit_code: Option<i32>,
    result: Option<String>,
    finished_at: Option<u64>,
    kill_reason: Option<String>,
    settle_cause: Option<JobSettleCause>,
    result_delivered: bool,
}

/// A producer cancellation hook, callable more than once.
pub type CancelFn = Arc<dyn Fn(Option<String>) + Send + Sync>;

struct JobInner {
    id: JobId,
    kind: String,
    label: String,
    owner: Option<String>,
    output_limit_bytes: Option<usize>,
    started_at: u64,
    retain_bytes: usize,
    settled_retain_bytes: usize,
    ring: Mutex<OutputRing>,
    state: Mutex<JobState>,
    model_cursor: AtomicU64,
    cancel: Mutex<Option<CancelFn>>,
    spill_paths: Mutex<Vec<Option<String>>>,
    settled: AtomicBool,
    settled_notify: Notify,
}

impl JobInner {
    fn status(&self) -> JobStatus {
        self.state
            .lock()
            .map_or(JobStatus::Failed, |state| state.status)
    }

    fn is_terminal(&self) -> bool {
        self.status().is_terminal()
    }

    fn append(&self, text: &str, channel: Option<JobChannel>, gap_before: bool) {
        if self.is_terminal() {
            return;
        }
        if let Ok(mut ring) = self.ring.lock() {
            ring.append(text, channel, gap_before, self.retain_bytes);
        }
    }

    fn update_progress(&self, line: &str) {
        if let Ok(mut state) = self.state.lock() {
            if state.status.is_terminal() {
                return;
            }
            state.progress = Some(line.to_owned());
        }
    }

    fn view(&self) -> JobView {
        let state = self.state.lock().ok();
        let (status, progress, detail, exit_code, finished_at) = match &state {
            Some(state) => (
                state.status,
                state.progress.clone(),
                state.detail.clone(),
                state.exit_code,
                state.finished_at,
            ),
            None => (JobStatus::Failed, None, None, None, None),
        };
        let (total, earliest) = self
            .ring
            .lock()
            .map_or((0, 0), |ring| (ring.total(), ring.earliest()));
        let mut spill_paths: Vec<String> = self
            .spill_paths
            .lock()
            .map(|paths| paths.iter().flatten().cloned().collect())
            .unwrap_or_default();
        spill_paths.sort();
        spill_paths.dedup();
        JobView {
            id: self.id.clone(),
            kind: self.kind.clone(),
            label: self.label.clone(),
            owner: self.owner.clone(),
            output_limit_bytes: self.output_limit_bytes,
            status,
            progress,
            detail,
            exit_code,
            started_at: self.started_at,
            finished_at,
            output: JobOutputView {
                total,
                earliest,
                spill_paths,
            },
        }
    }

    async fn settled_flag(&self) {
        loop {
            let notified = self.settled_notify.notified();
            if self.settled.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
}

struct RegistryInner {
    config: JobRegistryConfig,
    jobs: Mutex<HashMap<JobId, Arc<JobInner>>>,
    handle: Option<tokio::runtime::Handle>,
}

/// Background jobs by id.
#[derive(Clone)]
pub struct JobRegistry {
    inner: Arc<RegistryInner>,
}

impl std::fmt::Debug for JobRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .inner
            .jobs
            .lock()
            .map(|jobs| jobs.len())
            .unwrap_or_default();
        formatter
            .debug_struct("JobRegistry")
            .field("jobs", &count)
            .finish_non_exhaustive()
    }
}

impl Default for JobRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl JobRegistry {
    /// Create an empty registry with the default configuration.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(JobRegistryConfig::default()).unwrap_or_else(|_| Self {
            inner: Arc::new(RegistryInner {
                config: JobRegistryConfig::default(),
                jobs: Mutex::new(HashMap::new()),
                handle: tokio::runtime::Handle::try_current().ok(),
            }),
        })
    }

    /// Create a registry bound to an existing runtime.
    ///
    /// Interactive hosts create the registry outside `Runtime::block_on`; the
    /// runtime handle must be attached explicitly so background tools avoid the
    /// `JOB_RUNTIME_UNAVAILABLE` foreground fallback.
    #[must_use]
    pub fn with_handle(handle: tokio::runtime::Handle) -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                config: JobRegistryConfig::default(),
                jobs: Mutex::new(HashMap::new()),
                handle: Some(handle),
            }),
        }
    }

    /// Create an empty registry with validated settings.
    ///
    /// # Errors
    ///
    /// Returns the validation message for an unusable setting.
    pub fn with_config(config: JobRegistryConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            inner: Arc::new(RegistryInner {
                config,
                jobs: Mutex::new(HashMap::new()),
                handle: tokio::runtime::Handle::try_current().ok(),
            }),
        })
    }

    /// This registry's settings.
    #[must_use]
    pub fn config(&self) -> JobRegistryConfig {
        self.inner.config
    }

    /// Register and start one job.
    ///
    /// # Errors
    ///
    /// Returns `JOB_LIMIT_REACHED` when the owner's active budget is spent,
    /// `JOB_RUNTIME_UNAVAILABLE` outside an async runtime, or a validation
    /// failure for an unusable spec.
    pub fn start(&self, spec: JobSpec) -> Result<JobId, JobError> {
        if spec.kind.is_empty() {
            return Err(JobError::new(
                "JOB_INVALID_SPEC",
                "invalid job kind: expected a non-empty string",
            ));
        }
        if spec.label.is_empty() {
            return Err(JobError::new(
                "JOB_INVALID_SPEC",
                "invalid job label: expected a non-empty string",
            ));
        }
        if let Some(limit) = spec.output_limit_bytes {
            if limit == 0 {
                return Err(JobError::new(
                    "JOB_INVALID_SPEC",
                    "invalid outputLimitBytes: expected a positive safe integer",
                ));
            }
        }
        let Some(handle) = self.inner.handle.clone() else {
            return Err(JobError::new(
                "JOB_RUNTIME_UNAVAILABLE",
                "background jobs require an active async runtime",
            ));
        };
        let active = self.active_job_count(spec.owner.as_deref());
        if active >= self.inner.config.max_concurrent_jobs_per_owner {
            return Err(JobError::new(
                "JOB_LIMIT_REACHED",
                format!(
                    "background job limit reached for this owner (limit: {}); use job_kill to stop an unneeded job, wait for it to finish, then retry",
                    self.inner.config.max_concurrent_jobs_per_owner
                ),
            ));
        }

        let id = loop {
            let candidate = format!("{}-{}", spec.kind, short_uuid());
            let taken = self
                .inner
                .jobs
                .lock()
                .map(|jobs| jobs.contains_key(&candidate))
                .unwrap_or(false);
            if !taken {
                break candidate;
            }
        };
        let inner = Arc::new(JobInner {
            id: id.clone(),
            kind: spec.kind.clone(),
            label: spec.label.clone(),
            owner: spec.owner.clone(),
            output_limit_bytes: spec.output_limit_bytes,
            started_at: now_ms(),
            retain_bytes: self.inner.config.retain_bytes,
            settled_retain_bytes: self.inner.config.settled_retain_bytes,
            ring: Mutex::new(OutputRing::default()),
            state: Mutex::new(JobState {
                status: JobStatus::Running,
                ..JobState::default()
            }),
            model_cursor: AtomicU64::new(0),
            cancel: Mutex::new(None),
            spill_paths: Mutex::new(vec![None; spec.output.len()]),
            settled: AtomicBool::new(false),
            settled_notify: Notify::new(),
        });

        let job_handle = JobHandle {
            inner: inner.clone(),
        };
        let hooks = (spec.run)(job_handle);
        if let Ok(mut slot) = inner.cancel.lock() {
            *slot = Some(hooks.cancel.clone());
        }
        if let Ok(mut jobs) = self.inner.jobs.lock() {
            jobs.insert(id.clone(), inner.clone());
        }

        let pump = if spec.output.is_empty() {
            None
        } else {
            let pump = Arc::new(Pump {
                sources: spec.output,
                offsets: Mutex::new(Vec::new()),
                job: inner.clone(),
            });
            pump.drain();
            let running = pump.clone();
            let poll = Duration::from_millis(self.inner.config.pump_poll_ms.max(1));
            let job = inner.clone();
            handle.spawn(async move {
                loop {
                    tokio::select! {
                        () = tokio::time::sleep(poll) => running.drain(),
                        () = job.settled_flag() => {
                            running.drain();
                            break;
                        }
                    }
                }
            });
            Some(pump)
        };

        let settlement = Settlement {
            registry: self.clone(),
            job: inner.clone(),
            pump,
        };
        handle.spawn(async move {
            let mut done = hooks.done;
            let outcome = tokio::spawn(async move { done.as_mut().await }).await;
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(error) => JobOutcome::failed(format!("job producer task failed: {error}")),
            };
            settlement.finish(outcome);
        });
        Ok(id)
    }

    /// Every job the caller may see, including settled ones.
    #[must_use]
    pub fn list(&self, caller: Option<&str>) -> Vec<JobView> {
        let Ok(jobs) = self.inner.jobs.lock() else {
            return Vec::new();
        };
        let mut views: Vec<JobView> = jobs
            .values()
            .filter(|job| job.owner.is_none() || job.owner.as_deref() == caller)
            .map(|job| job.view())
            .collect();
        views.sort_by(|left, right| left.id.cmp(&right.id));
        views
    }

    /// Project one job.
    ///
    /// # Errors
    ///
    /// Returns `JOB_NOT_FOUND` or `JOB_FOREIGN_SESSION`.
    pub fn get(&self, id: &str, caller: Option<&str>) -> Result<JobView, JobError> {
        Ok(self.expect(id, caller)?.view())
    }

    /// Consume the ring from the model cursor; the producer's result rides the
    /// first read after settlement.
    ///
    /// # Errors
    ///
    /// Returns `JOB_NOT_FOUND` or `JOB_FOREIGN_SESSION`.
    pub fn read(&self, id: &str, caller: Option<&str>) -> Result<JobRead, JobError> {
        let job = self.expect(id, caller)?;
        let cursor = job.model_cursor.load(Ordering::Acquire);
        let read = job
            .ring
            .lock()
            .map(|ring| ring.read_from(cursor))
            .unwrap_or_default();
        job.model_cursor.store(read.next, Ordering::Release);
        let mut result = None;
        if let Ok(mut state) = job.state.lock() {
            if state.status.is_terminal() && !state.result_delivered {
                result = state.result.clone();
                state.result_delivered = true;
            }
        }
        if job.is_terminal() {
            if let Ok(mut ring) = job.ring.lock() {
                ring.trim(job.settled_retain_bytes);
            }
        }
        Ok(JobRead {
            chunks: read.chunks,
            lossy: read.lossy,
            result,
            job: job.view(),
        })
    }

    /// Read the retained window at an explicit offset without moving the model
    /// cursor or consuming the producer's result.
    ///
    /// # Errors
    ///
    /// Returns `JOB_NOT_FOUND`, `JOB_FOREIGN_SESSION`, or `JOB_INVALID_OFFSET`.
    pub fn read_at(
        &self,
        id: &str,
        from: u64,
        caller: Option<&str>,
    ) -> Result<OutputRingRead, JobError> {
        let job = self.expect(id, caller)?;
        Ok(job
            .ring
            .lock()
            .map_or_else(|_| OutputRingRead::default(), |ring| ring.read_from(from)))
    }

    /// Request cancellation of one job.
    ///
    /// # Errors
    ///
    /// Returns `JOB_NOT_FOUND` or `JOB_FOREIGN_SESSION`.
    pub fn kill(
        &self,
        id: &str,
        caller: Option<&str>,
        reason: Option<&str>,
    ) -> Result<KillOutcome, JobError> {
        let job = self.expect(id, caller)?;
        if job.is_terminal() {
            return Ok(KillOutcome::AlreadyFinished);
        }
        let still_live = job
            .state
            .lock()
            .map(|state| !state.status.is_terminal())
            .unwrap_or(false);
        if !still_live {
            return Ok(KillOutcome::AlreadyFinished);
        }
        let reason_owned = reason.map(str::to_owned);
        let cancel = job.cancel.lock().ok().and_then(|slot| slot.clone());
        // Cancel first so a throw leaves lifecycle state unchanged.
        if let Some(cancel) = cancel {
            cancel(reason_owned.clone());
        }
        if let Ok(mut state) = job.state.lock() {
            if state.status.is_terminal() {
                return Ok(KillOutcome::AlreadyFinished);
            }
            state.status = JobStatus::Stopping;
            state.settle_cause = Some(JobSettleCause::Kill);
            if let Some(reason) = reason_owned {
                state.kill_reason = Some(reason);
            }
        }
        Ok(KillOutcome::Requested)
    }

    /// Wait on one job until it settles or the timeout expires.
    ///
    /// # Errors
    ///
    /// Returns `JOB_NOT_FOUND`, `JOB_FOREIGN_SESSION`, `JOB_INVALID_WAIT`, or
    /// `ABORTED` when the caller's token fires before settlement.
    pub async fn wait(
        &self,
        id: &str,
        timeout_ms: u64,
        caller: Option<&str>,
        cancel: Option<&CancellationToken>,
    ) -> Result<JobView, JobError> {
        if timeout_ms == 0 {
            return Err(JobError::new(
                "JOB_INVALID_WAIT",
                "invalid wait timeout: expected a positive number of milliseconds",
            ));
        }
        let job = self.expect(id, caller)?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while !job.is_terminal() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let notified = job.settled_notify.notified();
            let cancelled = async {
                match cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                () = notified => {}
                () = tokio::time::sleep(remaining) => break,
                () = cancelled => {
                    return Err(JobError::new("ABORTED", "wait aborted"));
                }
            }
        }
        Ok(job.view())
    }

    /// Drop one settled record.
    ///
    /// # Errors
    ///
    /// Returns `JOB_NOT_FOUND`, `JOB_FOREIGN_SESSION`, or `JOB_STILL_RUNNING`.
    pub fn remove(&self, id: &str, caller: Option<&str>) -> Result<(), JobError> {
        let job = self.expect(id, caller)?;
        if !job.is_terminal() {
            return Err(JobError::new(
                "JOB_STILL_RUNNING",
                format!(
                    "job {id} is still {}; kill it and wait for settlement before removing it",
                    job.status().as_str()
                ),
            ));
        }
        if let Ok(mut jobs) = self.inner.jobs.lock() {
            jobs.remove(id);
        }
        Ok(())
    }

    /// Cancel every live job, await settlement, and drop every record.
    pub async fn dispose(&self) {
        let jobs: Vec<Arc<JobInner>> = self
            .inner
            .jobs
            .lock()
            .map(|jobs| jobs.values().cloned().collect())
            .unwrap_or_default();
        for job in &jobs {
            if job.is_terminal() {
                continue;
            }
            if let Ok(mut state) = job.state.lock() {
                state.settle_cause = Some(JobSettleCause::Teardown);
            }
            let cancel = job.cancel.lock().ok().and_then(|slot| slot.clone());
            if let Some(cancel) = cancel {
                cancel(Some("jobs service disposed".to_owned()));
            }
        }
        for job in &jobs {
            job.settled_flag().await;
        }
        if let Ok(mut registry) = self.inner.jobs.lock() {
            registry.clear();
        }
    }

    fn active_job_count(&self, owner: Option<&str>) -> usize {
        self.inner
            .jobs
            .lock()
            .map(|jobs| {
                jobs.values()
                    .filter(|job| {
                        job.owner.as_deref() == owner
                            && matches!(job.status(), JobStatus::Running | JobStatus::Stopping)
                    })
                    .count()
            })
            .unwrap_or_default()
    }

    fn expect(&self, id: &str, caller: Option<&str>) -> Result<Arc<JobInner>, JobError> {
        let job = self
            .inner
            .jobs
            .lock()
            .ok()
            .and_then(|jobs| jobs.get(id).cloned())
            .ok_or_else(|| JobError::not_found(id))?;
        if let Some(owner) = job.owner.as_deref() {
            if Some(owner) != caller {
                return Err(JobError::foreign(id));
            }
        }
        Ok(job)
    }

    fn settle(&self, job: &Arc<JobInner>, outcome: JobOutcome, cause: Option<JobSettleCause>) {
        let mut finished = false;
        if let Ok(mut state) = job.state.lock() {
            if state.status.is_terminal() {
                return;
            }
            state.status = outcome.status.to_status();
            // A killed settlement carries the recorded kill reason: producer
            // facts first (`signal: SIGTERM; cancelled by the user`).
            state.detail = if outcome.status == JobOutcomeStatus::Killed {
                match (&outcome.detail, &state.kill_reason) {
                    (Some(detail), Some(reason)) => Some(format!("{detail}; {reason}")),
                    (Some(detail), None) => Some(detail.clone()),
                    (None, Some(reason)) => Some(reason.clone()),
                    (None, None) => None,
                }
            } else {
                outcome.detail.clone()
            };
            state.progress = None;
            state.exit_code = outcome.exit_code;
            state.result = outcome.result.clone();
            state.finished_at = Some(now_ms());
            if state.settle_cause.is_none() {
                state.settle_cause = cause;
            }
            finished = true;
        }
        if !finished {
            return;
        }
        let settled_retain = job.settled_retain_bytes;
        let cursor = job.model_cursor.load(Ordering::Acquire);
        if let Ok(mut ring) = job.ring.lock() {
            let keep = settled_retain
                .max(usize::try_from(ring.total().saturating_sub(cursor)).unwrap_or(usize::MAX));
            ring.trim(keep);
        }
        job.settled.store(true, Ordering::Release);
        job.settled_notify.notify_waiters();
    }
}

struct Settlement {
    registry: JobRegistry,
    job: Arc<JobInner>,
    pump: Option<Arc<Pump>>,
}

impl Settlement {
    fn finish(self, outcome: JobOutcome) {
        // The final drain lands before settlement trims the ring.
        if let Some(pump) = &self.pump {
            pump.drain();
        }
        self.registry.settle(&self.job, outcome, None);
    }
}

struct Pump {
    sources: Vec<Arc<dyn JobOutputSource>>,
    offsets: Mutex<Vec<u64>>,
    job: Arc<JobInner>,
}

impl Pump {
    fn drain(&self) {
        let Ok(mut offsets) = self.offsets.lock() else {
            return;
        };
        if offsets.is_empty() {
            offsets.resize(self.sources.len(), 0);
        }
        for (index, source) in self.sources.iter().enumerate() {
            let read = source.read(offsets[index]);
            offsets[index] = read.next_offset;
            if !read.text.is_empty() {
                self.job.append(&read.text, source.channel(), read.lossy);
            }
            if let Ok(mut paths) = self.job.spill_paths.lock() {
                if paths.len() != self.sources.len() {
                    paths.resize(self.sources.len(), None);
                }
                paths[index] = read.spill_path;
            }
        }
    }
}

fn short_uuid() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(16)
        .collect()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn immediate_hooks(outcome: JobOutcome) -> JobHooks {
        JobHooks {
            cancel: Arc::new(|_| {}),
            done: Box::pin(async move { outcome }),
        }
    }

    fn spec(kind: &str, label: &str, outcome: JobOutcome) -> JobSpec {
        JobSpec {
            kind: kind.to_owned(),
            label: label.to_owned(),
            owner: None,
            output_limit_bytes: None,
            output: Vec::new(),
            run: Box::new(move |_handle| immediate_hooks(outcome)),
        }
    }

    async fn settled(registry: &JobRegistry, id: &str) -> JobView {
        registry.wait(id, 5_000, None, None).await.expect("wait")
    }

    #[tokio::test]
    async fn job_ids_use_the_kind_prefix_and_sixteen_hex_digits() {
        let registry = JobRegistry::new();
        let id = registry
            .start(spec(
                "bash",
                "echo hi",
                JobOutcome::completed("exit code: 0"),
            ))
            .expect("start");
        assert_eq!(id.len(), "bash-".len() + 16);
        assert!(id.starts_with("bash-"));
        assert!(id["bash-".len()..].chars().all(|ch| ch.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn completed_jobs_report_detail_exit_code_and_status() {
        let registry = JobRegistry::new();
        let mut outcome = JobOutcome::completed("exit code: 0");
        outcome.exit_code = Some(0);
        let id = registry
            .start(spec("bash", "echo hi", outcome))
            .expect("start");
        let view = settled(&registry, &id).await;
        assert_eq!(view.status, JobStatus::Completed);
        assert_eq!(view.detail.as_deref(), Some("exit code: 0"));
        assert_eq!(view.exit_code, Some(0));
        assert_eq!(view.label, "echo hi");
        assert_eq!(view.kind, "bash");
    }

    #[tokio::test]
    async fn kill_merges_its_reason_into_a_killed_settlement() {
        let registry = JobRegistry::new();
        let (release, wait) = tokio::sync::watch::channel(false);
        let mut wait = wait;
        let id = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "sleep 60".to_owned(),
                owner: None,
                output_limit_bytes: None,
                output: Vec::new(),
                run: Box::new(move |_handle| JobHooks {
                    cancel: Arc::new(move |_reason| {
                        let _ = release.send(true);
                    }),
                    done: Box::pin(async move {
                        let _ = wait.changed().await;
                        JobOutcome::killed("signal: SIGTERM")
                    }),
                }),
            })
            .expect("start");
        assert_eq!(
            registry.kill(&id, None, Some("cancelled by the user")),
            Ok(KillOutcome::Requested)
        );
        let view = settled(&registry, &id).await;
        assert_eq!(view.status, JobStatus::Killed);
        assert_eq!(
            view.detail.as_deref(),
            Some("signal: SIGTERM; cancelled by the user")
        );
    }

    #[tokio::test]
    async fn a_finished_job_reports_already_finished_on_kill() {
        let registry = JobRegistry::new();
        let id = registry
            .start(spec("bash", "done", JobOutcome::completed("exit code: 0")))
            .expect("start");
        let _ = settled(&registry, &id).await;
        assert_eq!(
            registry.kill(&id, None, Some("too late")),
            Ok(KillOutcome::AlreadyFinished)
        );
    }

    #[tokio::test]
    async fn reads_consume_the_model_cursor_and_deliver_the_result_once() {
        let registry = JobRegistry::new();
        let id = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "out".to_owned(),
                owner: None,
                output_limit_bytes: None,
                output: Vec::new(),
                run: Box::new(|handle| {
                    handle.append("hello\n", Some(JobChannel::Stdout), false);
                    let mut outcome = JobOutcome::completed("exit code: 0");
                    outcome.result = Some("a result".to_owned());
                    immediate_hooks(outcome)
                }),
            })
            .expect("start");
        let _ = settled(&registry, &id).await;
        let read = registry.read(&id, None).expect("read");
        assert_eq!(read.chunks.len(), 1);
        assert_eq!(read.chunks[0].text, "hello\n");
        assert_eq!(read.result.as_deref(), Some("a result"));
        let again = registry.read(&id, None).expect("read");
        assert!(again.chunks.is_empty());
        assert_eq!(again.result, None);
    }

    #[tokio::test]
    async fn ownership_fences_job_access() {
        let registry = JobRegistry::new();
        let id = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "owned".to_owned(),
                owner: Some("session-a".to_owned()),
                output_limit_bytes: None,
                output: Vec::new(),
                run: Box::new(|_handle| immediate_hooks(JobOutcome::completed("exit code: 0"))),
            })
            .expect("start");
        let _ = registry.wait(&id, 5_000, Some("session-a"), None).await;
        let error = registry.get(&id, Some("session-b")).expect_err("fenced");
        assert_eq!(error.code, "JOB_FOREIGN_SESSION");
        assert_eq!(
            error.message,
            format!("job {id} belongs to another session")
        );
        assert!(registry.get(&id, Some("session-a")).is_ok());
        assert_eq!(registry.list(Some("session-a")).len(), 1);
        assert!(registry.list(Some("session-b")).is_empty());
    }

    #[tokio::test]
    async fn admission_refuses_past_the_configured_budget() {
        let registry = JobRegistry::with_config(JobRegistryConfig {
            max_concurrent_jobs_per_owner: 1,
            ..JobRegistryConfig::default()
        })
        .expect("config");
        let (release, wait) = tokio::sync::watch::channel(false);
        let mut wait = wait;
        let first = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "first".to_owned(),
                owner: None,
                output_limit_bytes: None,
                output: Vec::new(),
                run: Box::new(move |_handle| JobHooks {
                    cancel: Arc::new(move |_| {
                        let _ = release.send(true);
                    }),
                    done: Box::pin(async move {
                        let _ = wait.changed().await;
                        JobOutcome::killed("killed before exit")
                    }),
                }),
            })
            .expect("start");
        let error = registry
            .start(spec(
                "bash",
                "second",
                JobOutcome::completed("exit code: 0"),
            ))
            .expect_err("admission refused");
        assert_eq!(error.code, "JOB_LIMIT_REACHED");
        assert_eq!(
            error.message,
            "background job limit reached for this owner (limit: 1); use job_kill to stop an unneeded job, wait for it to finish, then retry"
        );
        registry.kill(&first, None, None).expect("kill the blocker");
        let _ = settled(&registry, &first).await;
        assert!(registry.list(None)[0].status.is_terminal());
    }

    #[tokio::test]
    async fn source_output_is_pumped_into_the_ring() {
        struct Once {
            text: String,
        }
        impl JobOutputSource for Once {
            fn channel(&self) -> Option<JobChannel> {
                Some(JobChannel::Stderr)
            }
            fn read(&self, from_byte: u64) -> JobSourceRead {
                if from_byte > 0 {
                    return JobSourceRead {
                        next_offset: from_byte,
                        spill_path: Some("/spill/err.log".to_owned()),
                        ..JobSourceRead::default()
                    };
                }
                JobSourceRead {
                    text: self.text.clone(),
                    next_offset: self.text.len() as u64,
                    lossy: false,
                    spill_path: Some("/spill/err.log".to_owned()),
                }
            }
        }
        let registry = JobRegistry::new();
        let id = registry
            .start(JobSpec {
                kind: "bash".to_owned(),
                label: "stderr".to_owned(),
                owner: None,
                output_limit_bytes: None,
                output: vec![Arc::new(Once {
                    text: "warn\n".to_owned(),
                })],
                run: Box::new(|_handle| immediate_hooks(JobOutcome::completed("exit code: 0"))),
            })
            .expect("start");
        let view = settled(&registry, &id).await;
        assert_eq!(view.output.spill_paths, vec!["/spill/err.log".to_owned()]);
        let read = registry.read(&id, None).expect("read");
        assert_eq!(read.chunks[0].channel, Some(JobChannel::Stderr));
        assert_eq!(read.chunks[0].text, "warn\n");
    }

    #[test]
    fn invalid_specs_are_rejected() {
        let registry = JobRegistry::new();
        let error = registry
            .start(spec("", "label", JobOutcome::completed("x")))
            .expect_err("invalid kind");
        assert_eq!(error.code, "JOB_INVALID_SPEC");
        let error = registry
            .start(spec("bash", "", JobOutcome::completed("x")))
            .expect_err("invalid label");
        assert_eq!(error.code, "JOB_INVALID_SPEC");
    }
}
