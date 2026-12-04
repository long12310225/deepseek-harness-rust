//! One batched polling pass over the watches.
//!
//! Ports `ForgeService.poll` and `fetch` without timers: one pass selects the
//! due lanes, reads each lane's parts one after another with a per-call
//! deadline, and settles each part before the next call starts.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::fetch::{StatusLevel, parts_of};
use crate::registry::WatchRegistry;
use crate::service::{ForgeConfig, ForgeProvider};
use crate::types::{ChangeRequestBrief, ChangeRequestRef, ChangeRequestSnapshot, Forge};
use crate::watch::ForgeFailure;

enum Reading {
    Snapshot(HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>),
    Brief(HashMap<String, Result<ChangeRequestBrief, ForgeFailure>>),
}

/// Poll every lane due at the clock's current time once; returns how many
/// watches settled. A part that fails or outlives the fetch deadline settles
/// only its own watches.
pub async fn poll_once(
    registry: &WatchRegistry,
    providers: &HashMap<Forge, Arc<dyn ForgeProvider>>,
    config: &ForgeConfig,
    cancellation: &CancellationToken,
    now: u64,
    generation: &(dyn Fn(Forge) -> u64 + Sync),
) -> usize {
    let batches = registry.due_batches(now);
    let mut settled = 0;
    for (forge, level, batch) in batches {
        let provider = providers.get(&forge).cloned();
        let generation_at_start = generation(forge);
        let parts = parts_of(
            &batch,
            |entry| &entry.reference.repository.host,
            provider.as_deref(),
            level,
        );
        for part in parts {
            let started = now;
            let reading: Vec<_> = part
                .into_iter()
                .map(|index| batch[index].clone())
                .filter(|entry| registry.begin_poll(&entry.key, level, started))
                .collect();
            if reading.is_empty() {
                continue;
            }
            let result = read_part(
                provider.as_deref(),
                &forge,
                level,
                &reading,
                config,
                cancellation,
            )
            .await;
            let fetched_at = now;
            if generation(forge) != generation_at_start {
                for entry in &reading {
                    registry.abandon_poll(&entry.key);
                }
                continue;
            }
            match result {
                Err(message) => {
                    for entry in &reading {
                        registry.settle_failure(
                            &entry.key,
                            ForgeFailure {
                                code: "unavailable".to_owned(),
                                message: message.clone(),
                            },
                            level,
                            fetched_at,
                        );
                        settled += 1;
                    }
                }
                Ok(Reading::Snapshot(results)) => {
                    for entry in &reading {
                        settle_snapshot_result(registry, entry, &results, fetched_at);
                        settled += 1;
                    }
                }
                Ok(Reading::Brief(results)) => {
                    for entry in &reading {
                        settle_brief_result(registry, entry, &results, fetched_at);
                        settled += 1;
                    }
                }
            }
        }
    }
    settled
}

async fn read_part(
    provider: Option<&dyn ForgeProvider>,
    forge: &Forge,
    level: StatusLevel,
    reading: &[crate::registry::DueBatchEntry],
    config: &ForgeConfig,
    cancellation: &CancellationToken,
) -> Result<Reading, String> {
    let Some(provider) = provider else {
        return Err(format!("no provider is registered for \"{forge}\""));
    };
    let references: Vec<ChangeRequestRef> = reading
        .iter()
        .map(|entry| entry.reference.clone())
        .collect();
    let read = async {
        match level {
            StatusLevel::Snapshot => provider
                .fetch(&references, cancellation)
                .await
                .map(Reading::Snapshot),
            StatusLevel::Brief => provider
                .fetch_briefs(&references, cancellation)
                .await
                .map(Reading::Brief),
        }
    };
    tokio::select! {
        biased;
        () = cancellation.cancelled() => Err("cancelled".to_owned()),
        result = tokio::time::timeout(Duration::from_millis(config.fetch_timeout_ms), read) => {
            match result {
                Ok(Ok(reading)) => Ok(reading),
                Ok(Err(failure)) => Err(failure.message),
                Err(_elapsed) => Err(format!(
                    "FORGE_FETCH_TIMEOUT after {}ms",
                    config.fetch_timeout_ms
                )),
            }
        }
    }
}

fn settle_snapshot_result(
    registry: &WatchRegistry,
    entry: &crate::registry::DueBatchEntry,
    results: &HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>,
    fetched_at: u64,
) {
    match results.get(&entry.key) {
        Some(Ok(snapshot)) => registry.settle_snapshot(&entry.key, snapshot.clone(), fetched_at),
        Some(Err(failure)) => {
            registry.settle_failure(
                &entry.key,
                failure.clone(),
                StatusLevel::Snapshot,
                fetched_at,
            );
        }
        None => registry.settle_failure(
            &entry.key,
            missing(&entry.key),
            StatusLevel::Snapshot,
            fetched_at,
        ),
    }
}

fn settle_brief_result(
    registry: &WatchRegistry,
    entry: &crate::registry::DueBatchEntry,
    results: &HashMap<String, Result<ChangeRequestBrief, ForgeFailure>>,
    fetched_at: u64,
) {
    match results.get(&entry.key) {
        Some(Ok(brief)) => registry.settle_brief(&entry.key, *brief, fetched_at),
        Some(Err(failure)) => {
            registry.settle_failure(&entry.key, failure.clone(), StatusLevel::Brief, fetched_at);
        }
        None => registry.settle_failure(
            &entry.key,
            missing(&entry.key),
            StatusLevel::Brief,
            fetched_at,
        ),
    }
}

fn missing(key: &str) -> ForgeFailure {
    ForgeFailure {
        code: "unavailable".to_owned(),
        message: format!("provider returned no result for {key}"),
    }
}
