//! Schedule delivery runtime: turns due or manually requested tasks into
//! Session inbox messages and advances the durable occurrence.
//!
//! Ports the observable semantics of the oracle `ScheduleRuntime` (due scan,
//! reminder framing, durable acknowledgment, manual `run now`) without the
//! Cordis inbox plumbing. Batching recurring deliveries that share one Session
//! and the delivery floor intervals are not ported yet; each due task is
//! delivered separately.

use std::sync::Arc;

use crate::domain::{TaskStatus, render_reminder_framing};
use crate::instant::{format_four_digit_year_instant, four_digit_year_epoch};
use crate::service::{CatalogEntry, ScheduleError, ScheduleService};
use crate::store::{DeliveryReceipt, ScheduleTarget, ScheduleTask};

/// One Session acknowledgement returned by a delivery sink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveredMessage {
    /// Session that accepted the reminder.
    pub session_id: String,
    /// Identity of the appended message.
    pub message_id: String,
}

/// Host Session surface the runtime delivers into.
pub trait ScheduleSink: Send + Sync {
    /// Resolve the target Session (creating it for `new`/unused `new_once`
    /// targets) and append one reminder message.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the target cannot be resolved or the message
    /// cannot be persisted.
    fn deliver(&self, target: &ScheduleTarget, text: &str) -> Result<DeliveredMessage, String>;
}

/// Resolved retention and admission limits.
#[derive(Clone, Debug)]
pub struct ScheduleRuntimeConfig {
    /// Retained delivery-history window in days.
    pub retention_days: i64,
    /// Maximum retained delivery-history records.
    pub retention_records: usize,
    /// Minimum spacing between deliveries that create Sessions.
    pub new_session_interval_seconds: u64,
}

impl Default for ScheduleRuntimeConfig {
    fn default() -> Self {
        Self {
            retention_days: crate::store::DEFAULT_DELIVERY_HISTORY_DAYS,
            retention_records: crate::store::DEFAULT_DELIVERY_HISTORY_RECORDS,
            new_session_interval_seconds: 60,
        }
    }
}

/// Due/manual delivery over one durable service and Session sink.
pub struct ScheduleRuntime {
    service: Arc<ScheduleService>,
    sink: Arc<dyn ScheduleSink>,
    config: ScheduleRuntimeConfig,
}

impl std::fmt::Debug for ScheduleRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScheduleRuntime")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl ScheduleRuntime {
    /// Build the runtime over one service and Session sink.
    #[must_use]
    pub fn new(service: Arc<ScheduleService>, sink: Arc<dyn ScheduleSink>) -> Self {
        Self {
            service,
            sink,
            config: ScheduleRuntimeConfig::default(),
        }
    }

    /// Override the resolved limits.
    #[must_use]
    pub fn with_config(mut self, config: ScheduleRuntimeConfig) -> Self {
        self.config = config;
        self
    }

    /// The durable service behind the runtime.
    #[must_use]
    pub fn service(&self) -> &Arc<ScheduleService> {
        &self.service
    }

    /// Scan due active tasks and deliver each one, returning the delivered
    /// identities. A failed delivery leaves the occurrence in place for the
    /// next scan.
    pub fn run_due(&self) -> Vec<String> {
        let now = self.service.now();
        let mut delivered = Vec::new();
        for entry in self.service.catalog() {
            let task = entry.task();
            if task.status != TaskStatus::Active {
                continue;
            }
            let scheduled = match four_digit_year_epoch(task.record.scheduled_at()) {
                Ok(epoch) => epoch,
                Err(_) => continue,
            };
            if scheduled > now {
                continue;
            }
            match self.deliver(task, task.record.scheduled_at(), false) {
                Ok(_) => delivered.push(task.record.id().to_owned()),
                Err(error) => eprintln!(
                    "schedule: task {} was not delivered: {error}",
                    task.record.id()
                ),
            }
        }
        delivered
    }

    /// Deliver one task now without consuming its scheduled occurrence.
    ///
    /// # Errors
    ///
    /// Returns the service failure when the acknowledgment cannot be stored.
    pub fn run_now(&self, id: &str) -> Result<Option<CatalogEntry>, ScheduleError> {
        let Some(task) = self.service.task(id) else {
            return Ok(None);
        };
        let now = format_four_digit_year_instant(self.service.now()).unwrap_or_default();
        if self
            .deliver(&task, &now, true)
            .map_err(|error| ScheduleError::Storage(error.to_string()))?
            .is_none()
        {
            return Ok(None);
        }
        Ok(self.service.task(id).map(CatalogEntry::new))
    }

    /// One newest-first page of saved deliveries.
    ///
    /// # Errors
    ///
    /// Returns the service failure for a cursor miss or storage error.
    pub fn history(
        &self,
        id: &str,
        limit: usize,
        before: Option<&str>,
    ) -> Result<serde_json::Value, ScheduleError> {
        self.service.history(id, limit, before)
    }

    fn deliver(
        &self,
        task: &ScheduleTask,
        occurrence_at: &str,
        manual: bool,
    ) -> Result<Option<DeliveryReceipt>, String> {
        let framed = task.record.with_scheduled_at(occurrence_at);
        let text = render_reminder_framing(&framed);
        let delivered = self.sink.deliver(&task.target, &text)?;
        let receipt = DeliveryReceipt {
            scheduled_at: occurrence_at.to_owned(),
            delivered_at: format_four_digit_year_instant(self.service.now()).unwrap_or_default(),
            message_id: delivered.message_id,
            target_session_id: delivered.session_id,
        };
        if manual {
            self.service
                .record_manual_delivery(task.record.id(), &receipt)
                .map_err(|error| error.to_string())?;
        } else {
            self.service
                .record_delivery(task.record.id(), &receipt)
                .map_err(|error| error.to_string())?;
        }
        Ok(Some(receipt))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::domain::ScheduleTiming;
    use crate::service::{CreateRequest, TargetRequest, TargetSession, TargetSessions};
    use crate::store::{CreateSpec, MemoryStore, ScheduleTarget, ScheduleTask};
    use serde_json::json;

    struct AllowTargets;
    impl TargetSessions for AllowTargets {
        fn session(&self, _session_id: &str) -> Option<TargetSession> {
            Some(TargetSession {
                delegation_depth: 0,
            })
        }
        fn creation_available(&self) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        deliveries: Mutex<Vec<(ScheduleTarget, String)>>,
    }

    impl ScheduleSink for RecordingSink {
        fn deliver(&self, target: &ScheduleTarget, text: &str) -> Result<DeliveredMessage, String> {
            self.deliveries
                .lock()
                .unwrap()
                .push((target.clone(), text.to_owned()));
            Ok(DeliveredMessage {
                session_id: "session-1".to_owned(),
                message_id: format!("message-{}", self.deliveries.lock().unwrap().len()),
            })
        }
    }

    fn service_with_task(create_now: i64, clock_now: i64) -> Arc<ScheduleService> {
        let service = ScheduleService::open(Arc::new(MemoryStore::new()), Arc::new(AllowTargets))
            .expect("service")
            .with_clock(Arc::new(move || clock_now));
        let created = service
            .create(
                &CreateRequest {
                    title: "Daily check".to_owned(),
                    prompt: "Check the queue".to_owned(),
                    timing: ScheduleTiming::Every { every_seconds: 60 },
                    target: Some(TargetRequest::NewOnce {
                        create: CreateSpec::default(),
                    }),
                },
                None,
                create_now,
            )
            .expect("create");
        assert_eq!(created.task().status, TaskStatus::Active);
        Arc::new(service)
    }

    fn epoch(value: &str) -> i64 {
        four_digit_year_epoch(value).expect("epoch")
    }

    #[test]
    fn delivers_a_due_task_once_and_advances_the_occurrence() {
        let service = service_with_task(
            epoch("2026-09-16T00:59:00.000Z"),
            epoch("2026-09-16T01:00:05.000Z"),
        );
        let sink = Arc::new(RecordingSink::default());
        let runtime = ScheduleRuntime::new(Arc::clone(&service), sink.clone());
        let delivered = runtime.run_due();
        assert_eq!(delivered.len(), 1);
        let task: ScheduleTask = service.task(&delivered[0]).expect("task");
        assert_eq!(
            task.last_delivery.as_ref().unwrap().scheduled_at,
            "2026-09-16T01:00:00.000Z"
        );
        assert_eq!(task.record.scheduled_at(), "2026-09-16T01:01:00.000Z");
        assert_eq!(
            task.target,
            ScheduleTarget::Session {
                session_id: "session-1".to_owned()
            }
        );
        assert_eq!(sink.deliveries.lock().unwrap().len(), 1);
        // A second scan with the advanced occurrence is no longer due.
        assert!(runtime.run_due().is_empty());
    }

    #[test]
    fn manual_run_does_not_advance_the_occurrence() {
        let service = service_with_task(
            epoch("2026-09-16T00:30:00.000Z"),
            epoch("2026-09-16T00:30:05.000Z"),
        );
        let sink = Arc::new(RecordingSink::default());
        let runtime = ScheduleRuntime::new(Arc::clone(&service), sink.clone());
        let id = service.catalog()[0].task().record.id().to_owned();
        runtime.run_now(&id).expect("run").expect("entry");
        let task = service.task(&id).expect("task");
        assert_eq!(task.record.scheduled_at(), "2026-09-16T00:31:00.000Z");
        assert_eq!(
            task.last_delivery.as_ref().unwrap().target_session_id,
            "session-1"
        );
        assert_eq!(
            task.target,
            ScheduleTarget::Session {
                session_id: "session-1".to_owned()
            }
        );
        assert_eq!(sink.deliveries.lock().unwrap().len(), 1);
    }

    #[test]
    fn history_pages_newest_first() {
        let service = service_with_task(
            epoch("2026-09-16T00:30:00.000Z"),
            epoch("2026-09-16T00:30:05.000Z"),
        );
        let sink = Arc::new(RecordingSink::default());
        let runtime = ScheduleRuntime::new(Arc::clone(&service), sink);
        let id = service.catalog()[0].task().record.id().to_owned();
        runtime.run_now(&id).expect("run");
        let page = runtime.history(&id, 10, None).expect("history");
        assert_eq!(page["records"].as_array().unwrap().len(), 1);
        assert_eq!(page["records"][0]["prompt"], json!("Check the queue"));
    }
}
