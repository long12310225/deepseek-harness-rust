//! Poll lanes and the parts one provider call reads.
//!
//! Ports `levelOf`, `laneOf`, `partsOf`, and `waitOf` from
//! `packages/experimental/forge/src/index.ts`. A fetch reads the snapshot while
//! a snapshot watcher remains and the brief otherwise; a provider that names a
//! batch size reads each host's due change requests in calls of at most that
//! size.

use crate::service::ForgeProvider;
use crate::types::Forge;

/// What one fetch reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusLevel {
    /// The complete change request.
    Snapshot,
    /// The brief facts.
    Brief,
}

/// The level a watch reads: the snapshot while a snapshot watcher remains.
#[must_use]
pub fn level_of(snapshot_listeners: usize) -> StatusLevel {
    if snapshot_listeners > 0 {
        StatusLevel::Snapshot
    } else {
        StatusLevel::Brief
    }
}

/// Name the fetch lane of one family at one level.
#[must_use]
pub fn lane_of(forge: Forge, level: StatusLevel) -> String {
    let level = match level {
        StatusLevel::Snapshot => "snapshot",
        StatusLevel::Brief => "brief",
    };
    format!("{level}:{forge}")
}

/// When the next poll is due and the midpoint of its wait, after a status.
#[must_use]
pub fn wait_of(settled_at: u64, delay: Option<u64>) -> (Option<u64>, Option<u64>) {
    match delay {
        Some(delay) => (
            Some(settled_at.saturating_add(delay)),
            Some(settled_at.saturating_add(delay / 2)),
        ),
        None => (None, None),
    }
}

/// The provider's batch bound for one level.
///
/// A brief fetch through a provider that reads briefs uses `briefBatchSize`;
/// when that is not named, or the provider reads no briefs, the snapshot bound
/// applies. No bound reads the whole batch.
#[must_use]
pub fn batch_size(provider: Option<&dyn ForgeProvider>, level: StatusLevel) -> Option<usize> {
    let provider = provider?;
    match level {
        StatusLevel::Snapshot => provider.snapshot_batch_size(),
        StatusLevel::Brief if provider.fetches_briefs() => provider.brief_batch_size(),
        StatusLevel::Brief => provider.snapshot_batch_size(),
    }
}

/// Split one fetch's batch into the indices one provider call reads each.
///
/// Hosts are compared without case and grouped in first-appearance order; each
/// host's group is split into parts of at most the provider's bound for the
/// level. Without a provider or a bound, the whole batch is one part.
#[must_use]
pub fn parts_of<T, F>(
    batch: &[T],
    host_of: F,
    provider: Option<&dyn ForgeProvider>,
    level: StatusLevel,
) -> Vec<Vec<usize>>
where
    F: Fn(&T) -> &str,
{
    let Some(size) = batch_size(provider, level) else {
        return if batch.is_empty() {
            Vec::new()
        } else {
            vec![(0..batch.len()).collect()]
        };
    };
    let mut hosts: Vec<String> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, item) in batch.iter().enumerate() {
        let host = host_of(item).to_ascii_lowercase();
        match hosts.iter().position(|seen| *seen == host) {
            Some(position) => groups[position].push(index),
            None => {
                hosts.push(host);
                groups.push(vec![index]);
            }
        }
    }
    let mut parts = Vec::new();
    for group in groups {
        for chunk in group.chunks(size.max(1)) {
            parts.push(chunk.to_vec());
        }
    }
    parts
}
