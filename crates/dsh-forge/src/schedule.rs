//! Poll cadence for watched change requests.
//!
//! Ports `schedule.ts`.

use crate::types::{ChangeRequestBrief, ChangeRequestState, ChecksRollup, Mergeability};

/// Resolved intervals that pace polling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollIntervals {
    /// Delay while checks run, and once after a status first reports an unknown
    /// mergeability.
    pub active_interval_ms: u64,
    /// Delay for a closed request or an open request whose checks have settled.
    pub idle_interval_ms: u64,
    /// Largest delay after consecutive failures.
    pub max_backoff_ms: u64,
}

/// Choose the delay before the poll after a status.
///
/// Merged requests stop polling; closed ones use the idle cadence to detect
/// reopening. An unknown mergeability earns the active interval for one poll; a
/// change request that reports it again waits the idle interval.
#[must_use]
pub fn next_poll_delay(
    status: ChangeRequestBrief,
    intervals: PollIntervals,
    unknown_before: bool,
) -> Option<u64> {
    if status.state == ChangeRequestState::Merged {
        return None;
    }
    if status.state == ChangeRequestState::Closed {
        return Some(intervals.idle_interval_ms);
    }
    let computing = status.mergeability == Mergeability::Unknown && !unknown_before;
    Some(
        if status.checks_rollup == ChecksRollup::Pending || computing {
            intervals.active_interval_ms
        } else {
            intervals.idle_interval_ms
        },
    )
}

/// The delay after a failed poll: the active interval doubled per consecutive
/// failure, capped at the configured maximum.
#[must_use]
pub fn backoff_delay(failures: u32, intervals: PollIntervals) -> u64 {
    let factor = 2u64.saturating_pow(failures);
    intervals
        .active_interval_ms
        .saturating_mul(factor)
        .min(intervals.max_backoff_ms)
}
