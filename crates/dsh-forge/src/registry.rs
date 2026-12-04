//! Watched change requests, their listeners, and their latest status.
//!
//! Ports the watch lifecycle of `ForgeService` (`watch`, `watchBrief`,
//! `refresh`, `expectChange`, `latest`, `open`, `close`, `staleRead`, and
//! `deliver`) without timers or provider calls: callers pass the current epoch
//! millisecond time, and the polling loop will begin and settle polls here.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::fetch::{StatusLevel, level_of, wait_of};
use crate::keys::change_request_key;
use crate::schedule::{PollIntervals, next_poll_delay};
use crate::types::{ChangeRequestBrief, ChangeRequestRef, ChangeRequestState, Mergeability};
use crate::watch::{
    ChangeRequestBriefUpdate, ChangeRequestUpdate, ForgeFailure, WatchState, settle_brief,
    settle_failure_at, settle_snapshot,
};

/// Snapshot listener; errors are contained as the oracle logs them.
pub type SnapshotListener = Arc<dyn Fn(&ChangeRequestUpdate) + Send + Sync>;
/// Brief listener.
pub type BriefListener = Arc<dyn Fn(&ChangeRequestBriefUpdate) + Send + Sync>;

/// When a watcher needs a status newer than the latest one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchOptions {
    /// Maximum age of the latest status before the watcher polls at once.
    pub max_age_ms: Option<u64>,
}

/// The state a brief watcher last saw, which times its first poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownState {
    /// Last seen brief facts.
    pub brief: ChangeRequestBrief,
    /// Epoch milliseconds when the caller read them.
    pub fetched_at: u64,
}

/// One watch selected for a poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueBatchEntry {
    /// Canonical key.
    pub key: String,
    /// Change request.
    pub reference: ChangeRequestRef,
}

struct Watch {
    reference: ChangeRequestRef,
    snapshot_listeners: HashMap<u64, SnapshotListener>,
    brief_listeners: HashMap<u64, BriefListener>,
    latest: Option<ChangeRequestUpdate>,
    reading: Option<StatusLevel>,
    stale_head: Option<String>,
    state: WatchState,
    polled_at: Option<u64>,
}

#[derive(Default)]
struct Inner {
    watches: HashMap<String, Watch>,
    next_listener: AtomicU64,
}

/// The registry of watched change requests.
#[derive(Clone)]
pub struct WatchRegistry {
    inner: Arc<Mutex<Inner>>,
    intervals: PollIntervals,
}

impl std::fmt::Debug for WatchRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WatchRegistry")
            .field("watches", &self.len())
            .finish()
    }
}

impl WatchRegistry {
    /// Build an empty registry with the poll intervals.
    #[must_use]
    pub fn new(intervals: PollIntervals) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            intervals,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Number of watched change requests.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().watches.len()
    }

    /// Whether no change request is watched.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Watch one change request's snapshot. The first snapshot watcher polls at
    /// once; a later one does when it names a maximum age and the latest result
    /// is older, unless a snapshot poll is already in flight.
    pub fn watch(
        &self,
        reference: &ChangeRequestRef,
        listener: SnapshotListener,
        options: WatchOptions,
        now: u64,
    ) -> WatchSubscription {
        let key = change_request_key(reference);
        let mut inner = self.lock();
        let id = inner.next_listener.fetch_add(1, Ordering::AcqRel);
        let watch = open(&mut inner, &key, reference, Some(now), None, false);
        let outdated = match &watch.latest {
            None => watch.snapshot_listeners.is_empty(),
            Some(latest) => options
                .max_age_ms
                .is_some_and(|max_age| now.saturating_sub(latest.fetched_at) > max_age),
        };
        watch.snapshot_listeners.insert(id, listener);
        if outdated && watch.reading != Some(StatusLevel::Snapshot) {
            watch.state.due_at = Some(now);
        }
        drop(inner);
        WatchSubscription {
            registry: Arc::clone(&self.inner),
            key,
            id,
            brief: false,
        }
    }

    /// Watch one change request's brief, with optional known state timing the
    /// first poll.
    pub fn watch_brief(
        &self,
        reference: &ChangeRequestRef,
        listener: BriefListener,
        known: Option<KnownState>,
        now: u64,
    ) -> WatchSubscription {
        let key = change_request_key(reference);
        let (due_at, join_at, polled_at, unknown) = match known {
            Some(known) => {
                let (due_at, join_at) = wait_of(
                    known.fetched_at,
                    next_poll_delay(known.brief, self.intervals, false),
                );
                (
                    due_at,
                    join_at,
                    Some(known.fetched_at),
                    known.brief.mergeability == Mergeability::Unknown,
                )
            }
            None => (Some(now), None, None, false),
        };
        let mut inner = self.lock();
        let id = inner.next_listener.fetch_add(1, Ordering::AcqRel);
        let watch = open(&mut inner, &key, reference, due_at, join_at, unknown);
        watch.polled_at = polled_at;
        watch.brief_listeners.insert(id, listener);
        drop(inner);
        WatchSubscription {
            registry: Arc::clone(&self.inner),
            key,
            id,
            brief: true,
        }
    }

    /// Poll a watched change request at once.
    pub fn refresh(&self, reference: &ChangeRequestRef, options: WatchOptions, now: u64) {
        let key = change_request_key(reference);
        let mut inner = self.lock();
        let Some(watch) = inner.watches.get_mut(&key) else {
            return;
        };
        if let Some(max_age) = options.max_age_ms {
            if watch.state.due_at.is_none() && watch.reading.is_none() {
                return;
            }
            if watch
                .polled_at
                .is_some_and(|polled_at| now.saturating_sub(polled_at) <= max_age)
            {
                return;
            }
        }
        watch.state.due_at = Some(now);
    }

    /// Keep an announced change at the active cadence until it is read.
    pub fn expect_change(&self, reference: &ChangeRequestRef, now: u64) {
        let key = change_request_key(reference);
        let mut inner = self.lock();
        let Some(watch) = inner.watches.get_mut(&key) else {
            return;
        };
        watch.state.expecting_until = Some(now.saturating_add(self.intervals.idle_interval_ms));
        watch.state.due_at = Some(now);
    }

    /// Poll at once after the first `stale` read/write at a head commit.
    pub fn stale_read(&self, reference: &ChangeRequestRef, head_sha: &str, code: &str, now: u64) {
        if code != "stale" {
            return;
        }
        let key = change_request_key(reference);
        let mut inner = self.lock();
        let Some(watch) = inner.watches.get_mut(&key) else {
            return;
        };
        if watch.stale_head.as_deref() == Some(head_sha) {
            return;
        }
        watch.stale_head = Some(head_sha.to_owned());
        watch.state.due_at = Some(now);
    }

    /// The reference of one watched key.
    #[must_use]
    pub fn reference(&self, key: &str) -> Option<ChangeRequestRef> {
        self.lock()
            .watches
            .get(key)
            .map(|watch| watch.reference.clone())
    }

    /// The latest snapshot result of a watched change request.
    #[must_use]
    pub fn latest(&self, reference: &ChangeRequestRef) -> Option<ChangeRequestUpdate> {
        let key = change_request_key(reference);
        self.lock()
            .watches
            .get(&key)
            .and_then(|watch| watch.latest.clone())
    }

    /// The earliest due time among watches with no poll in flight.
    #[must_use]
    pub fn next_due(&self) -> Option<u64> {
        self.lock()
            .watches
            .values()
            .filter(|watch| watch.reading.is_none())
            .filter_map(|watch| watch.state.due_at)
            .min()
    }

    /// Make every watch of one family due now, as after a provider change.
    pub fn wake_forge(&self, forge: crate::types::Forge) {
        for watch in self.lock().watches.values_mut() {
            if watch.reference.repository.forge == forge {
                watch.state.due_at = Some(0);
            }
        }
    }

    /// When the watch is next due.
    #[must_use]
    pub fn due_at(&self, key: &str) -> Option<u64> {
        self.lock()
            .watches
            .get(key)
            .and_then(|watch| watch.state.due_at)
    }

    /// The midpoint from which a same-lane poll also reads the watch.
    #[must_use]
    pub fn join_at(&self, key: &str) -> Option<u64> {
        self.lock()
            .watches
            .get(key)
            .and_then(|watch| watch.state.join_at)
    }

    /// The level a watch reads now.
    #[must_use]
    pub fn level(&self, key: &str) -> Option<StatusLevel> {
        self.lock()
            .watches
            .get(key)
            .map(|watch| level_of(watch.snapshot_listeners.len()))
    }

    /// Watches grouped by family and level for a poll at `now`.
    ///
    /// A watch whose due time has passed selects its lane; one only past its
    /// join midpoint rides along when another watch of the lane is due.
    #[must_use]
    pub fn due_batches(
        &self,
        now: u64,
    ) -> Vec<(crate::types::Forge, StatusLevel, Vec<DueBatchEntry>)> {
        let inner = self.lock();
        let mut lanes: Vec<(crate::types::Forge, StatusLevel, Vec<DueBatchEntry>, bool)> =
            Vec::new();
        let mut entries: Vec<(&String, &Watch)> = inner.watches.iter().collect();
        entries.sort_by(|left, right| left.0.cmp(right.0));
        for (key, watch) in entries {
            let Some(due_at) = watch.state.due_at else {
                continue;
            };
            if watch.reading.is_some() {
                continue;
            }
            let level = level_of(watch.snapshot_listeners.len());
            let due = due_at <= now;
            if !due && watch.state.join_at.is_none_or(|join_at| join_at > now) {
                continue;
            }
            let forge = watch.reference.repository.forge;
            let position = lanes.iter().position(|(lane_forge, lane_level, _, _)| {
                *lane_forge == forge && *lane_level == level
            });
            let entry = match position {
                Some(position) => &mut lanes[position],
                None => {
                    lanes.push((forge, level, Vec::new(), false));
                    lanes.last_mut().expect("lane")
                }
            };
            entry.2.push(DueBatchEntry {
                key: key.clone(),
                reference: watch.reference.clone(),
            });
            entry.3 |= due;
        }
        lanes
            .into_iter()
            .filter(|(_, _, _, due)| *due)
            .map(|(forge, level, batch, _)| (forge, level, batch))
            .collect()
    }

    /// Keys of watches due at `now`, in key order.
    #[must_use]
    pub fn due_keys(&self, now: u64) -> Vec<String> {
        let inner = self.lock();
        let mut keys: Vec<String> = inner
            .watches
            .iter()
            .filter(|(_, watch)| {
                watch.reading.is_none() && watch.state.due_at.is_some_and(|due| due <= now)
            })
            .map(|(key, _)| key.clone())
            .collect();
        keys.sort();
        keys
    }

    /// Mark a poll as in flight.
    pub fn begin_poll(&self, key: &str, level: StatusLevel, now: u64) -> bool {
        let mut inner = self.lock();
        let Some(watch) = inner.watches.get_mut(key) else {
            return false;
        };
        watch.reading = Some(level);
        watch.polled_at = Some(now);
        watch.state.due_at = None;
        watch.state.join_at = None;
        true
    }

    /// Clear an in-flight poll without settling it, as after a provider change
    /// discarded the result. The watch stays due.
    pub fn abandon_poll(&self, key: &str) {
        if let Some(watch) = self.lock().watches.get_mut(key) {
            watch.reading = None;
        }
    }

    /// Settle one successful snapshot poll and deliver both updates.
    pub fn settle_snapshot(
        &self,
        key: &str,
        snapshot: crate::types::ChangeRequestSnapshot,
        fetched_at: u64,
    ) {
        let (snapshot_update, brief_update, listeners, briefs) = {
            let mut inner = self.lock();
            let Some(watch) = inner.watches.get_mut(key) else {
                return;
            };
            watch.reading = None;
            let refresh_at = watch.state.due_at;
            let (snapshot_update, brief_update) = settle_snapshot(
                key,
                &mut watch.state,
                snapshot,
                fetched_at,
                self.intervals,
                refresh_at,
            );
            watch.latest = Some(snapshot_update.clone());
            let listeners: Vec<SnapshotListener> =
                watch.snapshot_listeners.values().cloned().collect();
            let briefs: Vec<BriefListener> = watch.brief_listeners.values().cloned().collect();
            (snapshot_update, brief_update, listeners, briefs)
        };
        deliver_snapshot(&snapshot_update, &listeners);
        deliver_brief(&brief_update, &briefs);
    }

    /// Settle one successful brief poll and deliver it.
    pub fn settle_brief(&self, key: &str, brief: ChangeRequestBrief, fetched_at: u64) {
        let (update, listeners) = {
            let mut inner = self.lock();
            let Some(watch) = inner.watches.get_mut(key) else {
                return;
            };
            watch.reading = None;
            let refresh_at = watch.state.due_at;
            let update = settle_brief(
                key,
                &mut watch.state,
                brief,
                fetched_at,
                self.intervals,
                refresh_at,
            );
            (
                update,
                watch.brief_listeners.values().cloned().collect::<Vec<_>>(),
            )
        };
        deliver_brief(&update, &listeners);
    }

    /// Settle one failed poll and deliver it to the watchers of its level.
    pub fn settle_failure(
        &self,
        key: &str,
        failure: ForgeFailure,
        level: StatusLevel,
        fetched_at: u64,
    ) {
        let (snapshot_update, brief_update, snapshots, briefs) = {
            let mut inner = self.lock();
            let Some(watch) = inner.watches.get_mut(key) else {
                return;
            };
            watch.reading = None;
            let refresh_at = watch.state.due_at;
            let (snapshot_update, brief_update) = settle_failure_at(
                key,
                &mut watch.state,
                failure,
                level,
                fetched_at,
                self.intervals,
                refresh_at,
            );
            if let Some(update) = &snapshot_update {
                watch.latest = Some(update.clone());
            }
            (
                snapshot_update,
                brief_update,
                watch
                    .snapshot_listeners
                    .values()
                    .cloned()
                    .collect::<Vec<_>>(),
                watch.brief_listeners.values().cloned().collect::<Vec<_>>(),
            )
        };
        if let Some(update) = &snapshot_update {
            deliver_snapshot(update, &snapshots);
        }
        deliver_brief(&brief_update, &briefs);
    }
}

/// One watcher; dropping it withdraws the listener and may close the watch.
pub struct WatchSubscription {
    registry: Arc<Mutex<Inner>>,
    key: String,
    id: u64,
    brief: bool,
}

impl std::fmt::Debug for WatchSubscription {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WatchSubscription")
            .field("key", &self.key)
            .field("brief", &self.brief)
            .finish_non_exhaustive()
    }
}

impl WatchSubscription {
    /// The watched key.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Withdraw explicitly; dropping does the same.
    pub fn dispose(self) {}
}

impl Drop for WatchSubscription {
    fn drop(&mut self) {
        let mut inner = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(watch) = inner.watches.get_mut(&self.key) else {
            return;
        };
        if self.brief {
            watch.brief_listeners.remove(&self.id);
        } else {
            watch.snapshot_listeners.remove(&self.id);
        }
        if watch.snapshot_listeners.is_empty() && watch.brief_listeners.is_empty() {
            inner.watches.remove(&self.key);
        }
    }
}

fn open<'a>(
    inner: &'a mut Inner,
    key: &str,
    reference: &ChangeRequestRef,
    due_at: Option<u64>,
    join_at: Option<u64>,
    unknown_mergeability: bool,
) -> &'a mut Watch {
    inner
        .watches
        .entry(key.to_owned())
        .or_insert_with(|| Watch {
            reference: reference.clone(),
            snapshot_listeners: HashMap::new(),
            brief_listeners: HashMap::new(),
            latest: None,
            reading: None,
            stale_head: None,
            state: WatchState {
                due_at,
                join_at,
                failures: 0,
                unknown_mergeability,
                expecting_until: None,
            },
            polled_at: None,
        })
}

fn deliver_snapshot(update: &ChangeRequestUpdate, listeners: &[SnapshotListener]) {
    for listener in listeners {
        let _ = catch_unwind(AssertUnwindSafe(|| listener(update)));
    }
}

fn deliver_brief(update: &ChangeRequestBriefUpdate, listeners: &[BriefListener]) {
    for listener in listeners {
        let _ = catch_unwind(AssertUnwindSafe(|| listener(update)));
    }
}

/// The brief facts of a known state, for callers that start a brief watch.
#[must_use]
pub fn known_state(
    state: ChangeRequestState,
    mergeability: Mergeability,
    checks_rollup: crate::types::ChecksRollup,
    fetched_at: u64,
) -> KnownState {
    KnownState {
        brief: ChangeRequestBrief {
            state,
            mergeability,
            checks_rollup,
        },
        fetched_at,
    }
}
