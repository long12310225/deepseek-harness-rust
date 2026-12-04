//! Forge provider registry and provider-neutral dispatch.
//!
//! Ports provider admission, host ownership, description, remote/URL mapping,
//! and the readiness/head lookup dispatch of
//! `packages/experimental/forge/src/index.ts`. Watches and the polling loop are
//! later units.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::events::{ForgeEvent, ForgeEvents, ForgeReviewChange};
use crate::registry::{
    BriefListener, SnapshotListener, WatchOptions, WatchRegistry, WatchSubscription,
};
use crate::schedule::PollIntervals;
use crate::types::ChangeRequestBrief;
use crate::types::{
    ActionFailureCode, AutoMergeRequest, BranchUpdateRequest, ChangeRequestNoun, ChangeRequestRef,
    Forge, ForgeActionFailure, ForgeDescription, ForgeReadiness, ForgeRerunRequest,
    ForgeReviewerCandidate, ForgeReviewersRequest, MergeRequest, RepositoryRef, ReviewerCandidates,
};
use crate::watch::ForgeFailure;

/// Largest delay a timer accepts.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Poll cadence and fetch deadline for watched change requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForgeConfig {
    /// Interval while checks run.
    pub active_interval_ms: u64,
    /// Interval once checks settle.
    pub idle_interval_ms: u64,
    /// Largest delay after consecutive failures.
    pub max_backoff_ms: u64,
    /// Deadline for one provider fetch.
    pub fetch_timeout_ms: u64,
}

impl Default for ForgeConfig {
    fn default() -> Self {
        Self {
            active_interval_ms: 15_000,
            idle_interval_ms: 60_000,
            max_backoff_ms: 600_000,
            fetch_timeout_ms: 30_000,
        }
    }
}

/// A configuration the service refuses.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ForgeConfigError {
    /// An interval was zero or beyond the timer bound.
    #[error("forge: {key} must be a positive integer no greater than {MAX_TIMER_DELAY_MS}")]
    Interval {
        /// The rejected key.
        key: &'static str,
    },
    /// The backoff cap is shorter than the active interval.
    #[error("forge: maxBackoffMs must be greater than or equal to activeIntervalMs")]
    BackoffBelowActive,
}

impl ForgeConfig {
    /// Validate the configured bounds.
    ///
    /// # Errors
    ///
    /// A zero or oversized interval, or a backoff cap below the active
    /// interval.
    pub fn validate(&self) -> Result<(), ForgeConfigError> {
        for (key, value) in [
            ("activeIntervalMs", self.active_interval_ms),
            ("idleIntervalMs", self.idle_interval_ms),
            ("maxBackoffMs", self.max_backoff_ms),
            ("fetchTimeoutMs", self.fetch_timeout_ms),
        ] {
            if value == 0 || value > MAX_TIMER_DELAY_MS {
                return Err(ForgeConfigError::Interval { key });
            }
        }
        if self.max_backoff_ms < self.active_interval_ms {
            return Err(ForgeConfigError::BackoffBelowActive);
        }
        Ok(())
    }
}

/// Host-specific access registered with the service.
#[async_trait]
pub trait ForgeProvider: Send + Sync {
    /// Family name stored in every repository this provider returns.
    fn forge(&self) -> Forge;
    /// Host names this provider serves.
    fn hosts(&self) -> &[String];
    /// Product name readers know these hosts by.
    fn label(&self) -> &str;
    /// What these hosts call a change request.
    fn change_request_noun(&self) -> ChangeRequestNoun;
    /// Optional snapshot-batch bound.
    fn snapshot_batch_size(&self) -> Option<usize> {
        None
    }
    /// Optional brief-batch bound.
    fn brief_batch_size(&self) -> Option<usize> {
        None
    }
    /// Whether this provider reads briefs through its own brief fetch.
    fn fetches_briefs(&self) -> bool {
        false
    }
    /// Map a Git remote URL to a repository on one of this provider's hosts.
    fn repository_from_remote(&self, url: &str) -> Option<RepositoryRef>;
    /// Map a change-request web URL on one of this provider's hosts.
    fn change_request_from_url(&self, url: &str) -> Option<ChangeRequestRef>;
    /// Build the canonical web URL of a change request.
    fn change_request_url(&self, reference: &ChangeRequestRef) -> String;
    /// Report whether the provider can reach one host.
    async fn readiness(
        &self,
        host: &str,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeFailure>;
    /// Find open change requests whose head is `branch`.
    async fn find_by_head(
        &self,
        repository: &RepositoryRef,
        branch: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeFailure>;
    /// Whether this provider performs one optional action.
    fn supports(&self, _action: ForgeAction) -> bool {
        false
    }
    /// Mark a draft change request ready for review.
    async fn mark_ready(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider marks no change requests ready".to_owned(),
        }))
    }
    /// Merge one change request at the confirmed head.
    async fn merge(
        &self,
        _reference: &ChangeRequestRef,
        _request: &MergeRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider merges no change requests".to_owned(),
        }))
    }
    /// Rerun the failed checks of the confirmed head.
    async fn rerun_checks(
        &self,
        _reference: &ChangeRequestRef,
        _request: &ForgeRerunRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider reruns no checks".to_owned(),
        }))
    }
    /// Ask reviewers for a review.
    async fn request_reviews(
        &self,
        _reference: &ChangeRequestRef,
        _request: &ForgeReviewersRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider requests no reviews".to_owned(),
        }))
    }
    /// List accounts a review can be requested from.
    async fn reviewer_candidates(
        &self,
        _reference: &ChangeRequestRef,
        _query: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ForgeReviewerCandidate>, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider requests no reviews".to_owned(),
        })
    }
    /// Bring the base branch's commits into the head branch.
    async fn update_branch(
        &self,
        _reference: &ChangeRequestRef,
        _request: &BranchUpdateRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider updates no branches".to_owned(),
        }))
    }
    /// Turn automatic merge on or off.
    async fn set_auto_merge(
        &self,
        _reference: &ChangeRequestRef,
        _request: &AutoMergeRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider sets no automatic merge".to_owned(),
        }))
    }
    /// Whether this provider reads review threads.
    fn reads_reviews(&self) -> bool {
        false
    }
    /// Whether this provider writes review threads.
    fn writes_reviews(&self) -> bool {
        false
    }
    /// Whether this provider submits reviews.
    fn submits_reviews(&self) -> bool {
        false
    }
    /// Publish one comment or completed review.
    async fn submit_review(
        &self,
        _reference: &ChangeRequestRef,
        _request: &crate::types::ForgeReviewRequest,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeReviewResult, ForgeFailure> {
        Ok(crate::types::ForgeReviewResult {
            ok: false,
            url: None,
            code: Some(crate::types::ReviewWriteFailureCode::Unsupported),
            message: Some("This provider does not support review submission".to_owned()),
        })
    }
    /// Read the review threads at one head commit.
    async fn read_review(
        &self,
        _reference: &ChangeRequestRef,
        _head_sha: &str,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeReviewData, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not support review reads".to_owned(),
        })
    }
    /// Write to the review threads or the pending review.
    async fn write_review(
        &self,
        _reference: &ChangeRequestRef,
        _write: &crate::types::ForgeReviewWrite,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeReviewWriteResult, ForgeFailure> {
        Ok(crate::types::ForgeReviewWriteResult {
            ok: false,
            code: Some(crate::types::ReviewWriteFailureCode::Unsupported),
            message: Some("This provider does not support review writes".to_owned()),
        })
    }
    /// Whether this provider reads change-request activity.
    fn reads_activity(&self) -> bool {
        false
    }
    /// Read the activity of a change request.
    async fn read_activity(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ChangeRequestActivity, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not read activity".to_owned(),
        })
    }
    /// Add a comment to the conversation.
    async fn add_comment(
        &self,
        _reference: &ChangeRequestRef,
        _body: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider adds no comments".to_owned(),
        }))
    }
    /// Whether this provider reads change-request descriptions.
    fn reads_description(&self) -> bool {
        false
    }
    /// Read the description and labels of a change request.
    async fn read_description(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ChangeRequestDescription, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not read descriptions".to_owned(),
        })
    }
    /// Whether this provider keeps viewed marks.
    fn keeps_viewed_marks(&self) -> bool {
        false
    }
    /// Read the viewed marks at one head commit.
    async fn viewed_files(
        &self,
        _reference: &ChangeRequestRef,
        _head_sha: &str,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeViewedFiles, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider keeps no viewed marks".to_owned(),
        })
    }
    /// Set or clear one viewed mark.
    async fn set_viewed(
        &self,
        _reference: &ChangeRequestRef,
        _request: &crate::types::ForgeViewedRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "This provider keeps no viewed marks".to_owned(),
        }))
    }
    /// Viewer lists this provider offers.
    fn viewer(&self) -> Option<crate::types::ForgeViewerCapability> {
        None
    }
    /// Read one viewer list.
    async fn list_for_viewer(
        &self,
        _query: &crate::types::ForgeViewerQuery,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeViewerList, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not read viewer lists".to_owned(),
        })
    }
    /// Count each viewer list on one host.
    async fn count_for_viewer(
        &self,
        _host: &str,
        _cancellation: &CancellationToken,
    ) -> Result<std::collections::BTreeMap<crate::types::ForgeViewerFilter, usize>, ForgeFailure>
    {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not read viewer lists".to_owned(),
        })
    }
    /// Whether this provider reads commits.
    fn reads_commits(&self) -> bool {
        false
    }
    /// Read the commits at the current head.
    async fn commits(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeCommitList, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not read commits".to_owned(),
        })
    }
    /// Compare two commits and return a unified patch.
    async fn compare(
        &self,
        _reference: &ChangeRequestRef,
        _base: &str,
        _head: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "This provider does not read commits".to_owned(),
        })
    }
    /// Name the merge base of two commits.
    async fn merge_base(
        &self,
        _reference: &ChangeRequestRef,
        _base: &str,
        _head: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not name merge bases".to_owned(),
        })
    }
    /// Read complete checks of one change request.
    async fn fetch_checks(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<crate::types::ChangeRequestSnapshot, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not support complete check reads".to_owned(),
        })
    }
    /// Read a unified patch at one head commit; `base` carries the latest
    /// status's base commit when it names the same head.
    async fn diff(
        &self,
        _reference: &ChangeRequestRef,
        _head_sha: &str,
        _cancellation: &CancellationToken,
        _base: Option<&str>,
    ) -> Result<String, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "This provider does not support diff reads".to_owned(),
        })
    }
    /// Build the web URL of one file at a commit.
    fn file_url(&self, _reference: &ChangeRequestRef, _commit: &str, _path: &str) -> String {
        String::new()
    }
    /// Read complete snapshots for one part of a poll.
    async fn fetch(
        &self,
        references: &[ChangeRequestRef],
        cancellation: &CancellationToken,
    ) -> Result<
        HashMap<String, Result<crate::types::ChangeRequestSnapshot, ForgeFailure>>,
        ForgeFailure,
    >;
    /// Read briefs for one part of a poll; a provider that reads no briefs
    /// keeps the default refusal.
    async fn fetch_briefs(
        &self,
        _references: &[ChangeRequestRef],
        _cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestBrief, ForgeFailure>>, ForgeFailure> {
        Err(ForgeFailure {
            code: "unsupported".to_owned(),
            message: "this provider reads no briefs".to_owned(),
        })
    }
}

/// A provider read's value, or why the host did not return it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadResult<T> {
    /// The read value.
    Value(T),
    /// A coded failure.
    Failure(ForgeFailure),
}

/// One optional provider action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForgeAction {
    /// Rerun failed checks.
    RerunChecks,
    /// Request reviews.
    RequestReviews,
    /// Update the head branch from its base.
    UpdateBranch,
    /// Turn automatic merge on or off.
    SetAutoMerge,
    /// Add a conversation comment.
    AddComment,
}

/// A registry refusal.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ForgeError(pub String);

impl ForgeError {
    fn missing(forge: Forge) -> Self {
        Self(format!("forge: no provider is registered for \"{forge}\""))
    }
}

struct Inner {
    config: ForgeConfig,
    providers: Mutex<HashMap<Forge, Arc<dyn ForgeProvider>>>,
    watches: WatchRegistry,
    wake: Notify,
    generations: Mutex<HashMap<Forge, u64>>,
    events: ForgeEvents,
}

/// The forge provider registry.
#[derive(Clone)]
pub struct ForgeService {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ForgeService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForgeService")
            .field("config", &self.inner.config)
            .field("providers", &self.providers().len())
            .finish()
    }
}

impl ForgeService {
    /// Validate the configuration and build an empty registry.
    ///
    /// # Errors
    ///
    /// The configured bounds are invalid.
    pub fn new(config: ForgeConfig) -> Result<Self, ForgeConfigError> {
        config.validate()?;
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                providers: Mutex::new(HashMap::new()),
                watches: WatchRegistry::new(PollIntervals {
                    active_interval_ms: config.active_interval_ms,
                    idle_interval_ms: config.idle_interval_ms,
                    max_backoff_ms: config.max_backoff_ms,
                }),
                wake: Notify::new(),
                generations: Mutex::new(HashMap::new()),
                events: ForgeEvents::default(),
            }),
        })
    }

    /// The resolved configuration.
    #[must_use]
    pub fn config(&self) -> ForgeConfig {
        self.inner.config
    }

    fn generation(&self, forge: Forge) -> u64 {
        self.inner
            .generations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&forge)
            .copied()
            .unwrap_or(0)
    }

    fn bump_generation(&self, forge: Forge) {
        *self
            .inner
            .generations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(forge)
            .or_insert(0) += 1;
        self.inner.watches.wake_forge(forge);
        self.inner.wake.notify_one();
        self.inner
            .events
            .announce(&ForgeEvent::ProvidersChanged { forge });
    }

    fn providers(&self) -> std::sync::MutexGuard<'_, HashMap<Forge, Arc<dyn ForgeProvider>>> {
        self.inner
            .providers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Register one provider and return its lifecycle handle.
    ///
    /// # Errors
    ///
    /// A duplicate family, a host owned by another family, or a non-positive
    /// batch size.
    pub fn register(
        self: &Arc<Self>,
        provider: Arc<dyn ForgeProvider>,
    ) -> Result<ForgeRegistration, ForgeError> {
        admit(&self.providers(), provider.as_ref())?;
        let forge = provider.forge();
        self.providers().insert(forge, provider);
        self.bump_generation(forge);
        Ok(ForgeRegistration {
            service: Arc::clone(self),
            forge,
            active: AtomicBool::new(true),
        })
    }

    /// Watch one change request's snapshot.
    pub fn watch(
        &self,
        reference: &ChangeRequestRef,
        listener: SnapshotListener,
        options: WatchOptions,
        now: u64,
    ) -> WatchSubscription {
        let subscription = self.inner.watches.watch(reference, listener, options, now);
        self.inner.wake.notify_one();
        subscription
    }

    /// Watch one change request's brief.
    pub fn watch_brief(
        &self,
        reference: &ChangeRequestRef,
        listener: BriefListener,
        known: Option<crate::registry::KnownState>,
        now: u64,
    ) -> WatchSubscription {
        let subscription = self
            .inner
            .watches
            .watch_brief(reference, listener, known, now);
        self.inner.wake.notify_one();
        subscription
    }

    /// Poll a watched change request at once.
    pub fn refresh(&self, reference: &ChangeRequestRef, options: WatchOptions, now: u64) {
        self.inner.watches.refresh(reference, options, now);
        self.inner.wake.notify_one();
    }

    /// Keep an announced change at the active cadence until it is read.
    pub fn expect_change(&self, reference: &ChangeRequestRef, now: u64) {
        self.inner.watches.expect_change(reference, now);
        self.inner.wake.notify_one();
    }

    /// Poll at once after the first `stale` read at a head commit.
    pub fn stale_read(&self, reference: &ChangeRequestRef, head_sha: &str, code: &str, now: u64) {
        self.inner
            .watches
            .stale_read(reference, head_sha, code, now);
    }

    /// The latest snapshot result of a watched change request.
    #[must_use]
    pub fn latest(
        &self,
        reference: &ChangeRequestRef,
    ) -> Option<crate::watch::ChangeRequestUpdate> {
        self.inner.watches.latest(reference)
    }

    /// Subscribe to `providers-changed` and `review-changed` announcements.
    pub fn subscribe_events(
        &self,
        listener: crate::events::ForgeListener,
    ) -> crate::events::ForgeUnsubscribe {
        self.inner.events.subscribe(listener)
    }

    /// The earliest due watch, or `None` when no poll is scheduled.
    #[must_use]
    pub fn next_due(&self) -> Option<u64> {
        self.inner.watches.next_due()
    }

    /// The providers currently registered, for one polling pass.
    #[must_use]
    pub fn providers_snapshot(&self) -> HashMap<Forge, Arc<dyn ForgeProvider>> {
        self.providers().clone()
    }

    /// Run one polling pass over the due watches.
    pub async fn poll_due(&self, cancellation: &CancellationToken, now: u64) -> usize {
        let providers = self.providers_snapshot();
        crate::poll::poll_once(
            &self.inner.watches,
            &providers,
            &self.inner.config,
            cancellation,
            now,
            &|forge| self.generation(forge),
        )
        .await
    }

    /// Run the polling loop until `cancellation` aborts: sleep until the next
    /// due watch or a change that wakes one, then poll once.
    pub async fn run(self: &Arc<Self>, cancellation: CancellationToken) {
        loop {
            let next = self.next_due();
            tokio::select! {
                biased;
                () = cancellation.cancelled() => break,
                () = self.inner.wake.notified() => {}
                () = sleep_until(next) => {}
            }
            if cancellation.is_cancelled() {
                break;
            }
            self.poll_due(&cancellation, now_ms()).await;
        }
    }

    fn provider_for(&self, forge: Forge) -> Result<Arc<dyn ForgeProvider>, ForgeError> {
        self.providers()
            .get(&forge)
            .cloned()
            .ok_or_else(|| ForgeError::missing(forge))
    }

    fn refreshed(&self, reference: &ChangeRequestRef) {
        self.inner
            .watches
            .refresh(reference, WatchOptions::default(), now_ms());
        self.inner.wake.notify_one();
    }

    /// Mark a draft change request ready, then poll it at once when watched.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn mark_ready(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        let result = provider
            .mark_ready(reference, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        Ok(result)
    }

    /// Merge a change request at the confirmed head, then poll it once.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn merge(
        &self,
        reference: &ChangeRequestRef,
        request: &MergeRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        let result = provider
            .merge(reference, request, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        Ok(result)
    }

    /// Rerun the failed checks of the confirmed head, then poll it once. A
    /// provider without the action fails with the oracle's message.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn rerun_checks(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeRerunRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.supports(ForgeAction::RerunChecks) {
            return Ok(Some(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: "This provider reruns no checks".to_owned(),
            }));
        }
        let result = provider
            .rerun_checks(reference, request, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        Ok(result)
    }

    /// Ask reviewers for a review, then poll the change request once.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn request_reviews(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeReviewersRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.supports(ForgeAction::RequestReviews) {
            return Ok(Some(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: "This provider requests no reviews".to_owned(),
            }));
        }
        let result = provider
            .request_reviews(reference, request, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        Ok(result)
    }

    /// List accounts a review can be requested from.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn reviewer_candidates(
        &self,
        reference: &ChangeRequestRef,
        query: &str,
        cancellation: &CancellationToken,
    ) -> Result<ReviewerCandidates, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.supports(ForgeAction::RequestReviews) {
            return Ok(ReviewerCandidates::Failure(ForgeFailure {
                code: "unsupported".to_owned(),
                message: "This provider requests no reviews".to_owned(),
            }));
        }
        match provider
            .reviewer_candidates(reference, query, cancellation)
            .await
        {
            Ok(candidates) => Ok(ReviewerCandidates::Listed(candidates)),
            Err(failure) => Ok(ReviewerCandidates::Failure(failure)),
        }
    }

    /// Bring the base branch into the head branch, then poll once.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn update_branch(
        &self,
        reference: &ChangeRequestRef,
        request: &BranchUpdateRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.supports(ForgeAction::UpdateBranch) {
            return Ok(Some(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: "This provider updates no branches".to_owned(),
            }));
        }
        let result = provider
            .update_branch(reference, request, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        Ok(result)
    }

    /// Turn automatic merge on or off, then poll once.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn set_auto_merge(
        &self,
        reference: &ChangeRequestRef,
        request: &AutoMergeRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.supports(ForgeAction::SetAutoMerge) {
            return Ok(Some(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: "This provider sets no automatic merge".to_owned(),
            }));
        }
        let result = provider
            .set_auto_merge(reference, request, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        Ok(result)
    }

    /// Add a comment, then poll once. A provider without the action fails with
    /// the oracle's text.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn add_comment(
        &self,
        reference: &ChangeRequestRef,
        body: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.supports(ForgeAction::AddComment) {
            return Ok(Some(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: "This provider adds no comments".to_owned(),
            }));
        }
        let result = provider
            .add_comment(reference, body, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        Ok(result)
    }

    /// Compare two commits and return a unified patch.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn compare(
        &self,
        reference: &ChangeRequestRef,
        base: &str,
        head: &str,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<String>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.reads_commits() {
            return Ok(ReadResult::Failure(ForgeFailure {
                code: "unavailable".to_owned(),
                message: "This provider does not read commits".to_owned(),
            }));
        }
        Ok(
            match provider.compare(reference, base, head, cancellation).await {
                Ok(diff) => ReadResult::Value(diff),
                Err(failure) => ReadResult::Failure(failure),
            },
        )
    }

    /// Name the merge base of two commits.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn merge_base(
        &self,
        reference: &ChangeRequestRef,
        base: &str,
        head: &str,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<String>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        Ok(
            match provider
                .merge_base(reference, base, head, cancellation)
                .await
            {
                Ok(base) => ReadResult::Value(base),
                Err(failure) => ReadResult::Failure(failure),
            },
        )
    }

    /// Read complete check details under the fetch deadline.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn fetch_checks(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<crate::types::ChangeRequestSnapshot>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        let read = tokio::time::timeout(
            std::time::Duration::from_millis(self.inner.config.fetch_timeout_ms),
            provider.fetch_checks(reference, cancellation),
        )
        .await;
        Ok(match read {
            Ok(Ok(snapshot)) => ReadResult::Value(snapshot),
            Ok(Err(failure)) => ReadResult::Failure(failure),
            Err(_elapsed) => ReadResult::Failure(ForgeFailure {
                code: "unavailable".to_owned(),
                message: format!(
                    "FORGE_FETCH_TIMEOUT after {}ms",
                    self.inner.config.fetch_timeout_ms
                ),
            }),
        })
    }

    /// Publish one comment or completed review, then poll once. A provider
    /// without the capability returns the oracle's unsupported result; a taken
    /// publication would be announced with `forge/review-changed`.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn submit_review(
        &self,
        reference: &ChangeRequestRef,
        request: &crate::types::ForgeReviewRequest,
        cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeReviewResult, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.submits_reviews() {
            return Ok(crate::types::ForgeReviewResult {
                ok: false,
                url: None,
                code: Some(crate::types::ReviewWriteFailureCode::Unsupported),
                message: Some("This provider does not support review submission".to_owned()),
            });
        }
        let result = provider
            .submit_review(reference, request, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        self.refreshed(reference);
        if result.ok {
            self.inner.events.announce(&ForgeEvent::ReviewChanged {
                reference: reference.clone(),
                change: ForgeReviewChange::Submit {
                    head_sha: request.head_sha.clone(),
                },
            });
        }
        Ok(result)
    }

    /// Read the review threads at one head commit. A `stale` answer nudges a
    /// watched poll.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn read_review(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<crate::types::ForgeReviewData>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.reads_reviews() {
            return Ok(ReadResult::Failure(ForgeFailure {
                code: "unsupported".to_owned(),
                message: "This provider does not support review reads".to_owned(),
            }));
        }
        match provider
            .read_review(reference, head_sha, cancellation)
            .await
        {
            Ok(data) => Ok(ReadResult::Value(data)),
            Err(failure) => {
                if failure.code == "stale" {
                    self.inner
                        .watches
                        .stale_read(reference, head_sha, &failure.code, now_ms());
                    self.inner.wake.notify_one();
                }
                Ok(ReadResult::Failure(failure))
            }
        }
    }

    /// Write to the review threads or the pending review. A stale write nudges
    /// a watched poll, a taken or non-unsupported write refreshes it, and a
    /// taken write would be announced with `forge/review-changed`, which this
    /// host does not yet carry.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot perform it.
    pub async fn write_review(
        &self,
        reference: &ChangeRequestRef,
        write: &crate::types::ForgeReviewWrite,
        cancellation: &CancellationToken,
    ) -> Result<crate::types::ForgeReviewWriteResult, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.writes_reviews() {
            return Ok(crate::types::ForgeReviewWriteResult {
                ok: false,
                code: Some(crate::types::ReviewWriteFailureCode::Unsupported),
                message: Some("This provider does not support review writes".to_owned()),
            });
        }
        let result = provider
            .write_review(reference, write, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        if result.ok {
            self.inner.events.announce(&ForgeEvent::ReviewChanged {
                reference: reference.clone(),
                change: ForgeReviewChange::Write {
                    write: write.kind.token().to_owned(),
                    head_sha: write.head_sha.clone(),
                },
            });
        }
        if !result.ok && result.code == Some(crate::types::ReviewWriteFailureCode::Stale) {
            self.inner
                .watches
                .stale_read(reference, &write.head_sha, "stale", now_ms());
            self.inner.wake.notify_one();
        } else if result.ok
            || result.code != Some(crate::types::ReviewWriteFailureCode::Unsupported)
        {
            self.refreshed(reference);
        }
        Ok(result)
    }

    /// Read the activity of a change request.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn read_activity(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<crate::types::ChangeRequestActivity>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.reads_activity() {
            return Ok(ReadResult::Failure(ForgeFailure {
                code: "unsupported".to_owned(),
                message: "This provider does not read activity".to_owned(),
            }));
        }
        Ok(
            match provider.read_activity(reference, cancellation).await {
                Ok(activity) => ReadResult::Value(activity),
                Err(failure) => ReadResult::Failure(failure),
            },
        )
    }

    /// Read the description and labels of a change request.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn read_description(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<crate::types::ChangeRequestDescription>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.reads_description() {
            return Ok(ReadResult::Failure(ForgeFailure {
                code: "unsupported".to_owned(),
                message: "This provider does not read descriptions".to_owned(),
            }));
        }
        Ok(
            match provider.read_description(reference, cancellation).await {
                Ok(description) => ReadResult::Value(description),
                Err(failure) => ReadResult::Failure(failure),
            },
        )
    }

    /// Read the viewed marks at one head commit, or `None` when the provider
    /// keeps none. A `stale` answer nudges a watched poll.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn viewed_files(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<ReadResult<crate::types::ForgeViewedFiles>>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.keeps_viewed_marks() {
            return Ok(None);
        }
        match provider
            .viewed_files(reference, head_sha, cancellation)
            .await
        {
            Ok(files) => Ok(Some(ReadResult::Value(files))),
            Err(failure) => {
                if failure.code == "stale" {
                    self.inner
                        .watches
                        .stale_read(reference, head_sha, &failure.code, now_ms());
                    self.inner.wake.notify_one();
                }
                Ok(Some(ReadResult::Failure(failure)))
            }
        }
    }

    /// Set or clear one viewed mark. A provider that keeps none fails with the
    /// oracle's message; a saved mark would be announced with
    /// `forge/review-changed`, which this host does not yet carry.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn set_viewed(
        &self,
        reference: &ChangeRequestRef,
        request: &crate::types::ForgeViewedRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.keeps_viewed_marks() {
            return Ok(Some(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: "This provider keeps no viewed marks".to_owned(),
            }));
        }
        let result = provider
            .set_viewed(reference, request, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))?;
        if result
            .as_ref()
            .is_some_and(|failure| failure.code == ActionFailureCode::Stale)
        {
            self.inner
                .watches
                .stale_read(reference, &request.head_sha, "stale", now_ms());
            self.inner.wake.notify_one();
        }
        if result.is_none() {
            self.inner.events.announce(&ForgeEvent::ReviewChanged {
                reference: reference.clone(),
                change: ForgeReviewChange::Viewed {
                    path: request.path.clone(),
                    viewed: request.viewed,
                    head_sha: request.head_sha.clone(),
                },
            });
        }
        Ok(result)
    }

    /// The viewer lists every registered provider offers, in family order.
    #[must_use]
    pub fn viewer_sources(&self) -> Vec<crate::types::ForgeViewerSource> {
        let mut sources: Vec<crate::types::ForgeViewerSource> = self
            .providers()
            .values()
            .filter_map(|provider| {
                let viewer = provider.viewer()?;
                Some(crate::types::ForgeViewerSource {
                    forge: provider.forge(),
                    hosts: viewer.hosts,
                    filters: viewer.filters,
                    max_items: viewer.max_items,
                })
            })
            .collect();
        sources.sort_by_key(|source| source.forge.as_str());
        sources
    }

    fn viewer_reads(
        &self,
        forge: Forge,
        host: &str,
        filter: Option<crate::types::ForgeViewerFilter>,
    ) -> Result<Result<Arc<dyn ForgeProvider>, ForgeFailure>, ForgeError> {
        let provider = self.provider_for(forge)?;
        let Some(viewer) = provider.viewer() else {
            return Ok(Err(ForgeFailure {
                code: "unsupported".to_owned(),
                message: "This provider does not read viewer lists".to_owned(),
            }));
        };
        if !viewer.hosts.iter().any(|candidate| candidate == host) {
            return Ok(Err(ForgeFailure {
                code: "unsupported".to_owned(),
                message: format!("This provider does not list change requests on {host}"),
            }));
        }
        if let Some(filter) = filter
            && !viewer.filters.contains(&filter)
        {
            return Ok(Err(ForgeFailure {
                code: "unsupported".to_owned(),
                message: format!("This provider does not read the {} list", filter.as_str()),
            }));
        }
        Ok(Ok(provider))
    }

    /// Read one viewer list, or return the coded refusal.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn list_for_viewer(
        &self,
        forge: Forge,
        query: &crate::types::ForgeViewerQuery,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<crate::types::ForgeViewerList>, ForgeError> {
        let provider = match self.viewer_reads(forge, &query.host, Some(query.filter))? {
            Ok(provider) => provider,
            Err(failure) => return Ok(ReadResult::Failure(failure)),
        };
        Ok(match provider.list_for_viewer(query, cancellation).await {
            Ok(list) => ReadResult::Value(list),
            Err(failure) => ReadResult::Failure(failure),
        })
    }

    /// Count the change requests in each viewer list on one host.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn count_for_viewer(
        &self,
        forge: Forge,
        host: &str,
        cancellation: &CancellationToken,
    ) -> Result<
        ReadResult<std::collections::BTreeMap<crate::types::ForgeViewerFilter, usize>>,
        ForgeError,
    > {
        let provider = match self.viewer_reads(forge, host, None)? {
            Ok(provider) => provider,
            Err(failure) => return Ok(ReadResult::Failure(failure)),
        };
        Ok(match provider.count_for_viewer(host, cancellation).await {
            Ok(counts) => ReadResult::Value(counts),
            Err(failure) => ReadResult::Failure(failure),
        })
    }

    /// Read the commits at the current head, or `None` when the provider does
    /// not read commits.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn commits(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<Option<ReadResult<crate::types::ForgeCommitList>>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        if !provider.reads_commits() {
            return Ok(None);
        }
        Ok(Some(
            match provider.commits(reference, cancellation).await {
                Ok(list) => ReadResult::Value(list),
                Err(failure) => ReadResult::Failure(failure),
            },
        ))
    }

    /// Read the diff at one head commit, passing the latest status's base
    /// commit when it names that head. A `stale` answer nudges a watched poll.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub async fn diff(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
    ) -> Result<ReadResult<String>, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        let base = self
            .latest(reference)
            .and_then(|update| update.snapshot)
            .filter(|snapshot| snapshot.head_sha == head_sha)
            .and_then(|snapshot| snapshot.base_sha);
        match provider
            .diff(reference, head_sha, cancellation, base.as_deref())
            .await
        {
            Ok(diff) => Ok(ReadResult::Value(diff)),
            Err(failure) => {
                if failure.code == "stale" {
                    self.inner
                        .watches
                        .stale_read(reference, head_sha, &failure.code, now_ms());
                    self.inner.wake.notify_one();
                }
                Ok(ReadResult::Failure(failure))
            }
        }
    }

    /// Build the web URL of one file at a commit.
    ///
    /// # Errors
    ///
    /// No provider serves the family.
    pub fn file_url(
        &self,
        reference: &ChangeRequestRef,
        commit: &str,
        path: &str,
    ) -> Result<String, ForgeError> {
        let provider = self.provider_for(reference.repository.forge)?;
        Ok(provider.file_url(reference, commit, path))
    }

    /// Describe a registered family.
    #[must_use]
    pub fn describe(&self, forge: Forge) -> Option<ForgeDescription> {
        let providers = self.providers();
        let provider = providers.get(&forge)?;
        Some(ForgeDescription {
            forge,
            label: provider.label().to_owned(),
            change_request_noun: provider.change_request_noun(),
        })
    }

    /// Map a Git remote URL through the provider that serves its host.
    #[must_use]
    pub fn repository_from_remote(&self, url: &str) -> Option<RepositoryRef> {
        self.providers()
            .values()
            .find_map(|provider| provider.repository_from_remote(url))
    }

    /// Map a change-request web URL through the provider that serves its host.
    #[must_use]
    pub fn change_request_from_url(&self, url: &str) -> Option<ChangeRequestRef> {
        self.providers()
            .values()
            .find_map(|provider| provider.change_request_from_url(url))
    }

    /// Build the canonical URL of a change request.
    ///
    /// # Errors
    ///
    /// No provider serves the change request's family.
    pub fn change_request_url(&self, reference: &ChangeRequestRef) -> Result<String, ForgeError> {
        let providers = self.providers();
        let provider = providers
            .get(&reference.repository.forge)
            .ok_or_else(|| ForgeError::missing(reference.repository.forge))?;
        Ok(provider.change_request_url(reference))
    }

    /// Report whether the provider for the repository's family can reach its
    /// host.
    ///
    /// # Errors
    ///
    /// No provider serves the family, or the provider cannot probe.
    pub async fn readiness(
        &self,
        repository: &RepositoryRef,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeError> {
        let provider = {
            let providers = self.providers();
            Arc::clone(
                providers
                    .get(&repository.forge)
                    .ok_or_else(|| ForgeError::missing(repository.forge))?,
            )
        };
        provider
            .readiness(&repository.host, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))
    }

    /// Find open change requests whose head is `branch`.
    ///
    /// # Errors
    ///
    /// No provider serves the repository's family, or the lookup fails.
    pub async fn find_by_head(
        &self,
        repository: &RepositoryRef,
        branch: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeError> {
        let provider = {
            let providers = self.providers();
            Arc::clone(
                providers
                    .get(&repository.forge)
                    .ok_or_else(|| ForgeError::missing(repository.forge))?,
            )
        };
        provider
            .find_by_head(repository, branch, cancellation)
            .await
            .map_err(|failure| ForgeError(failure.message))
    }
}

async fn sleep_until(next: Option<u64>) {
    let Some(next) = next else {
        std::future::pending::<()>().await;
        return;
    };
    let now = now_ms();
    tokio::time::sleep(std::time::Duration::from_millis(next.saturating_sub(now))).await;
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn admit(
    providers: &HashMap<Forge, Arc<dyn ForgeProvider>>,
    provider: &dyn ForgeProvider,
) -> Result<(), ForgeError> {
    let forge = provider.forge();
    for (key, size) in [
        ("snapshotBatchSize", provider.snapshot_batch_size()),
        ("briefBatchSize", provider.brief_batch_size()),
    ] {
        if size == Some(0) {
            return Err(ForgeError(format!(
                "forge: {key} of the \"{forge}\" provider must be a positive safe integer"
            )));
        }
    }
    if providers.contains_key(&forge) {
        return Err(ForgeError(format!(
            "forge: a provider for \"{forge}\" is already registered"
        )));
    }
    for (other_forge, other) in providers {
        if *other_forge == forge {
            continue;
        }
        let taken: Vec<String> = other
            .hosts()
            .iter()
            .map(|host| host.to_ascii_lowercase())
            .collect();
        if let Some(host) = provider.hosts().iter().find(|host| {
            taken
                .iter()
                .any(|taken| taken == &host.to_ascii_lowercase())
        }) {
            return Err(ForgeError(format!(
                "forge: host \"{host}\" is already served by the \"{other_forge}\" provider"
            )));
        }
    }
    Ok(())
}

/// One registered provider's lifecycle.
pub struct ForgeRegistration {
    service: Arc<ForgeService>,
    forge: Forge,
    active: AtomicBool,
}

impl std::fmt::Debug for ForgeRegistration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForgeRegistration")
            .field("forge", &self.forge)
            .field("active", &self.active.load(Ordering::Acquire))
            .finish()
    }
}

impl ForgeRegistration {
    /// Replace the registered provider in one step.
    ///
    /// # Errors
    ///
    /// The registration is withdrawn, the provider serves another family, or
    /// another family owns one of its hosts.
    pub fn replace(&self, provider: Arc<dyn ForgeProvider>) -> Result<(), ForgeError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(ForgeError(format!(
                "forge: the withdrawn registration of \"{}\" cannot replace its provider",
                self.forge
            )));
        }
        if provider.forge() != self.forge {
            return Err(ForgeError(format!(
                "forge: the registration of \"{}\" cannot serve \"{}\"",
                self.forge,
                provider.forge()
            )));
        }
        let mut providers = self.service.providers();
        let mut others = providers.clone();
        others.remove(&self.forge);
        let mut without_self = others;
        admit(&without_self, provider.as_ref())?;
        without_self.insert(self.forge, provider);
        *providers = without_self;
        self.service.bump_generation(self.forge);
        Ok(())
    }

    /// Remove the provider and mark the handle withdrawn.
    pub fn dispose(&self) {
        if !self.active.swap(false, Ordering::AcqRel) {
            return;
        }
        self.service.providers().remove(&self.forge);
        self.service.bump_generation(self.forge);
    }
}

impl Drop for ForgeRegistration {
    fn drop(&mut self) {
        // The Node handle stays callable until invoked; Rust drop is the
        // natural withdrawal, matching the oracle's effect cleanup.
        self.dispose();
    }
}
