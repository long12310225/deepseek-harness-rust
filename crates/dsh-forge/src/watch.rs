//! Brief-level watch settlement and poll timing.
//!
//! Ports the brief branch of `ForgeService.settle`: one poll result records the
//! failure count, chooses the next due time (or stops after a merged request),
//! keeps an announced change at the active cadence, and reports the brief to
//! brief watchers, including a brief-level failure.

use serde::Serialize;

use crate::schedule::{PollIntervals, backoff_delay, next_poll_delay};
use crate::types::{
    ChangeRequestBrief, ChangeRequestSnapshot, ChangeRequestState, ChecksRollup, Mergeability,
};

/// A provider failure reported to watchers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeFailure {
    /// Machine-readable code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

/// Snapshot-level delivery after a successful snapshot poll or a
/// snapshot-level failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestUpdate {
    /// Change-request identity.
    pub key: String,
    /// Epoch milliseconds when the result was read.
    pub fetched_at: u64,
    /// The snapshot, when the poll returned one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<ChangeRequestSnapshot>,
    /// The failure, when a snapshot-level poll failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<ForgeFailure>,
}

/// Brief-level delivery after one poll.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestBriefUpdate {
    /// Change-request identity.
    pub key: String,
    /// Epoch milliseconds when the result was read.
    pub fetched_at: u64,
    /// The brief, when the poll returned one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief: Option<ChangeRequestBrief>,
    /// The failure, when the poll failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<ForgeFailure>,
}

/// Timing and failure state of one watched change request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchState {
    /// Epoch milliseconds of the next poll; `None` after a terminal state.
    pub due_at: Option<u64>,
    /// Midpoint of the wait, from which a same-lane poll also reads this
    /// request.
    pub join_at: Option<u64>,
    /// Consecutive failed polls.
    pub failures: u32,
    /// Whether the latest status reported unknown mergeability.
    pub unknown_mergeability: bool,
    /// Epoch milliseconds until which an announced change keeps the active
    /// interval.
    pub expecting_until: Option<u64>,
}

impl WatchState {
    /// Timing a new watch starts with.
    #[must_use]
    pub fn new(due_at: Option<u64>, unknown_mergeability: bool) -> Self {
        Self {
            due_at,
            join_at: None,
            failures: 0,
            unknown_mergeability,
            expecting_until: None,
        }
    }
}

/// Record a successful brief poll, choose its next due time, and build the
/// update delivered to brief watchers. A refresh requested after the fetch
/// started makes the request due at that time without a join point.
#[must_use]
pub fn settle_brief(
    key: &str,
    watch: &mut WatchState,
    brief: ChangeRequestBrief,
    fetched_at: u64,
    intervals: PollIntervals,
    refresh_at: Option<u64>,
) -> ChangeRequestBriefUpdate {
    apply_status(watch, brief, fetched_at, intervals, refresh_at);
    ChangeRequestBriefUpdate {
        key: key.to_owned(),
        fetched_at,
        brief: Some(brief),
        failure: None,
    }
}

/// Record a successful snapshot poll and return both the snapshot-level and
/// brief-level deliveries.
#[must_use]
pub fn settle_snapshot(
    key: &str,
    watch: &mut WatchState,
    snapshot: ChangeRequestSnapshot,
    fetched_at: u64,
    intervals: PollIntervals,
    refresh_at: Option<u64>,
) -> (ChangeRequestUpdate, ChangeRequestBriefUpdate) {
    let brief = snapshot.brief();
    apply_status(watch, brief, fetched_at, intervals, refresh_at);
    (
        ChangeRequestUpdate {
            key: key.to_owned(),
            fetched_at,
            snapshot: Some(snapshot),
            failure: None,
        },
        ChangeRequestBriefUpdate {
            key: key.to_owned(),
            fetched_at,
            brief: Some(brief),
            failure: None,
        },
    )
}

fn apply_status(
    watch: &mut WatchState,
    brief: ChangeRequestBrief,
    fetched_at: u64,
    intervals: PollIntervals,
    refresh_at: Option<u64>,
) {
    watch.failures = 0;
    let mut delay = next_poll_delay(brief, intervals, watch.unknown_mergeability);
    if let Some(until) = watch.expecting_until {
        if brief.state != ChangeRequestState::Open
            || brief.checks_rollup == ChecksRollup::Pending
            || fetched_at >= until
        {
            watch.expecting_until = None;
        } else {
            delay = Some(intervals.active_interval_ms);
        }
    }
    apply_wait(watch, fetched_at, delay, refresh_at);
    watch.unknown_mergeability = brief.mergeability == Mergeability::Unknown;
}

/// Record a failed brief poll: back off, clear the join point, and report the
/// failure. An announced change is left for the next successful status.
#[must_use]
pub fn settle_failure(
    key: &str,
    watch: &mut WatchState,
    failure: ForgeFailure,
    fetched_at: u64,
    intervals: PollIntervals,
    refresh_at: Option<u64>,
) -> ChangeRequestBriefUpdate {
    apply_failure(watch, fetched_at, intervals, refresh_at);
    ChangeRequestBriefUpdate {
        key: key.to_owned(),
        fetched_at,
        brief: None,
        failure: Some(failure),
    }
}

/// Record a snapshot-level failure and return both deliveries; a brief-level
/// failure reaches only brief watchers.
#[must_use]
pub fn settle_failure_at(
    key: &str,
    watch: &mut WatchState,
    failure: ForgeFailure,
    level: crate::fetch::StatusLevel,
    fetched_at: u64,
    intervals: PollIntervals,
    refresh_at: Option<u64>,
) -> (Option<ChangeRequestUpdate>, ChangeRequestBriefUpdate) {
    apply_failure(watch, fetched_at, intervals, refresh_at);
    let update = match level {
        crate::fetch::StatusLevel::Snapshot => Some(ChangeRequestUpdate {
            key: key.to_owned(),
            fetched_at,
            snapshot: None,
            failure: Some(failure.clone()),
        }),
        crate::fetch::StatusLevel::Brief => None,
    };
    (
        update,
        ChangeRequestBriefUpdate {
            key: key.to_owned(),
            fetched_at,
            brief: None,
            failure: Some(failure),
        },
    )
}

fn apply_failure(
    watch: &mut WatchState,
    fetched_at: u64,
    intervals: PollIntervals,
    refresh_at: Option<u64>,
) {
    watch.failures = watch.failures.saturating_add(1);
    let delay = Some(backoff_delay(watch.failures, intervals));
    apply_wait(watch, fetched_at, delay, refresh_at);
    watch.join_at = None;
}

fn apply_wait(
    watch: &mut WatchState,
    fetched_at: u64,
    delay: Option<u64>,
    refresh_at: Option<u64>,
) {
    let wait = delay.map(|delay| {
        (
            fetched_at.saturating_add(delay),
            fetched_at.saturating_add(delay / 2),
        )
    });
    match refresh_at {
        Some(refresh_at) => {
            watch.due_at = Some(refresh_at);
            watch.join_at = None;
        }
        None => match wait {
            Some((due_at, join_at)) => {
                watch.due_at = Some(due_at);
                watch.join_at = Some(join_at);
            }
            None => {
                watch.due_at = None;
                watch.join_at = None;
            }
        },
    }
}
