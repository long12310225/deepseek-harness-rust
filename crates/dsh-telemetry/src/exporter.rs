//! The exporter seam: validated transport settings, an in-memory/file batch
//! writer, and a disabled-by-default pipeline.
//!
//! Port of `@deepseek-ai/dsh-session-telemetry-otel/src/index.ts` (mode and
//! exporter validation, resource identity, shutdown deadline),
//! `@deepseek-ai/dsh-otel/src/session-log.ts` (the byte/count queue, the
//! single-record rejection, and its warning texts), and
//! `src/session-log-batch.ts` (the per-record field mapping).
//!
//! ## No network
//!
//! The oracle delegates HTTP to the OTel SDK. The port owns no HTTP client:
//! [`ExportSink`] is the transport seam, and the shipped
//! [`BatchExporter`] writes to a caller-supplied sink only. A deployment that
//! wants OTLP-over-HTTP implements the sink; nothing in this crate opens a
//! socket, and constructing the pipeline with [`SessionTelemetryMode::Disabled`]
//! constructs no batch writer at all.
//!
//! ## What a record carries
//!
//! One ledger record becomes `eventName: "session-log"` with the collector
//! Session identity (`sessionId`), the complete event envelope as a JSON string
//! (`content`), and the legacy `session.id` / `event.seq` / `event.type`
//! metadata. Ops records (`agent-error`, `shutdown`) have no Session-log home:
//! the channel drops them with the oracle's withheld-sourceEvent warning.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::consent::{ConsentState, SessionTelemetryMode, SharingStatus};
use crate::error::{ExportError, TelemetryError};
use crate::event::{
    AttrValue, SESSION_LOG_EVENT_NAME, TelemetryChannel, TelemetryRecord,
    WARNING_DISABLED_FEEDBACK, WARNING_WITHHELD_SOURCE_EVENT,
};
use crate::redact::RedactionPipeline;

/// Collector request ceiling in uncompressed UTF-8 bytes.
pub const SESSION_LOG_MAX_REQUEST_BYTES: u64 = 4_000_000;

/// Default outer allowance for the SDK's complete shutdown sequence.
pub const DEFAULT_SHUTDOWN_TIMEOUT_MILLIS: u64 = 3_000;

/// Default queue bound.
pub const DEFAULT_MAX_QUEUE_SIZE: usize = 2_048;

/// Default records per request.
pub const DEFAULT_MAX_EXPORT_BATCH_SIZE: usize = 512;

/// Timer-delay ceiling Node and this port share.
pub const MAX_TIMER_DELAY_MILLIS: u64 = 2_147_483_647;

/// Validated exporter and batching settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExporterConfig {
    /// Full OTLP logs endpoint; required while uploading.
    pub url: Option<String>,
    /// Outer shutdown deadline.
    pub shutdown_timeout_ms: u64,
    /// Uncompressed request byte limit, at most 4,000,000.
    pub max_request_bytes: u64,
    /// Queued records before a new record is rejected.
    pub max_queue_size: usize,
    /// Records per request.
    pub max_export_batch_size: usize,
    /// Delay before exporting a partial batch.
    pub scheduled_delay_ms: u64,
    /// Per-request watchdog.
    pub export_timeout_ms: u64,
}

impl ExporterConfig {
    /// Uploading configuration for one endpoint, with the oracle defaults.
    #[must_use]
    pub fn enabled(url: impl Into<String>) -> Self {
        Self {
            url: Some(url.into()),
            ..Self::default()
        }
    }

    /// Disabled configuration: no endpoint and no transport.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            url: None,
            ..Self::default()
        }
    }

    /// Validate the endpoint and every queue bound before transport setup.
    ///
    /// # Errors
    ///
    /// Reports the oracle's exact validation text for a missing or malformed
    /// endpoint, a non-positive queue value, a batch larger than the queue, or a
    /// request limit above the collector ceiling.
    pub fn validate(&self) -> Result<(), TelemetryError> {
        let Some(url) = &self.url else {
            return Err(TelemetryError::invalid(
                "session-telemetry-otel: exporter.url is required (the full OTLP logs endpoint)",
            ));
        };
        if url.is_empty() {
            return Err(TelemetryError::invalid(
                "session-telemetry-otel: exporter.url is required (the full OTLP logs endpoint)",
            ));
        }
        let parsed = url::Url::parse(url).map_err(|_unparsable| {
            TelemetryError::invalid(format!(
                "session-telemetry-otel: exporter.url is not a valid URL: {url:?}"
            ))
        })?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(TelemetryError::invalid(format!(
                "session-telemetry-otel: exporter.url must be http(s), got {}:",
                parsed.scheme()
            )));
        }
        if self.shutdown_timeout_ms == 0 || self.shutdown_timeout_ms > MAX_TIMER_DELAY_MILLIS {
            return Err(TelemetryError::invalid(format!(
                "session-telemetry-otel: shutdownTimeoutMillis must be a positive finite number no greater than {MAX_TIMER_DELAY_MILLIS}, got {}",
                self.shutdown_timeout_ms
            )));
        }
        if self.max_request_bytes == 0 || self.max_request_bytes > SESSION_LOG_MAX_REQUEST_BYTES {
            return Err(TelemetryError::invalid(format!(
                "session log maxRequestBytes must be an integer between 1 and {SESSION_LOG_MAX_REQUEST_BYTES}"
            )));
        }
        for (name, value) in [
            ("maxQueueSize", self.max_queue_size as u64),
            ("maxExportBatchSize", self.max_export_batch_size as u64),
            ("scheduledDelayMillis", self.scheduled_delay_ms),
            ("exportTimeoutMillis", self.export_timeout_ms),
        ] {
            if value == 0 || value > MAX_TIMER_DELAY_MILLIS {
                return Err(TelemetryError::invalid(format!(
                    "session log processor.{name} must be a positive integer no greater than {MAX_TIMER_DELAY_MILLIS}"
                )));
            }
        }
        if self.max_export_batch_size > self.max_queue_size {
            return Err(TelemetryError::invalid(
                "session log maxExportBatchSize must not exceed maxQueueSize",
            ));
        }
        Ok(())
    }
}

impl Default for ExporterConfig {
    fn default() -> Self {
        Self {
            url: None,
            shutdown_timeout_ms: DEFAULT_SHUTDOWN_TIMEOUT_MILLIS,
            max_request_bytes: SESSION_LOG_MAX_REQUEST_BYTES,
            max_queue_size: DEFAULT_MAX_QUEUE_SIZE,
            max_export_batch_size: DEFAULT_MAX_EXPORT_BATCH_SIZE,
            scheduled_delay_ms: 10_000,
            export_timeout_ms: 1_500,
        }
    }
}

/// One OTel log record, as the Session-log channel serializes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRecord {
    /// Record name; `session-log` for the ledger channel.
    pub event_name: String,
    /// Unix epoch milliseconds.
    pub time: u64,
    /// OTel severity number.
    pub severity_number: u32,
    /// Collector identity, content, and legacy metadata.
    pub attributes: BTreeMap<String, AttrValue>,
}

impl ExportRecord {
    /// Project one ledger record onto the channel's wire fields, or `None` when
    /// it has no Session-log home (an ops record).
    #[must_use]
    pub fn from_telemetry(record: &TelemetryRecord) -> Option<Self> {
        let source = record.source_event.as_ref()?;
        if record.channel != TelemetryChannel::Ledger {
            return None;
        }
        let mut attributes = record.attributes.clone();
        attributes.insert(
            "sessionId".to_owned(),
            AttrValue::string(source.session_id.as_str()),
        );
        let mut event = source.envelope.clone();
        event.insert("data".to_owned(), record.body.clone());
        let content = serde_json::to_string(&event).unwrap_or_else(|_| "null".to_owned());
        attributes.insert("content".to_owned(), AttrValue::string(content));
        Some(Self {
            event_name: SESSION_LOG_EVENT_NAME.to_owned(),
            time: record.time,
            severity_number: record.severity.severity_number(),
            attributes,
        })
    }
}

/// The transport seam a deployment implements.
pub trait ExportSink: Send {
    /// Deliver one serialized request (newline-delimited JSON records).
    ///
    /// # Errors
    ///
    /// Reports a transport failure without recording the request content.
    fn write_batch(&mut self, request: &[u8]) -> Result<(), ExportError>;

    /// Release transport resources; the batch writer already flushed.
    ///
    /// # Errors
    ///
    /// Reports a teardown failure.
    fn shutdown(&mut self) -> Result<(), ExportError> {
        Ok(())
    }
}

impl ExportSink for Box<dyn ExportSink> {
    fn write_batch(&mut self, request: &[u8]) -> Result<(), ExportError> {
        (**self).write_batch(request)
    }

    fn shutdown(&mut self) -> Result<(), ExportError> {
        (**self).shutdown()
    }
}

/// A sink that keeps every request in memory, for tests and dry runs.
#[derive(Debug, Default)]
pub struct MemorySink {
    requests: Vec<Vec<u8>>,
}

impl MemorySink {
    /// The delivered requests, in order.
    #[must_use]
    pub fn requests(&self) -> &[Vec<u8>] {
        &self.requests
    }

    /// The delivered requests as text.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.requests
            .iter()
            .map(|request| String::from_utf8_lossy(request).into_owned())
            .collect()
    }
}

impl ExportSink for MemorySink {
    fn write_batch(&mut self, request: &[u8]) -> Result<(), ExportError> {
        self.requests.push(request.to_vec());
        Ok(())
    }
}

/// A sink that appends each request to one file.
#[derive(Debug)]
pub struct FileSink {
    file: std::fs::File,
}

impl FileSink {
    /// Open (or create) the request file.
    ///
    /// # Errors
    ///
    /// Reports the filesystem failure.
    pub fn open(path: &std::path::Path) -> Result<Self, ExportError> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|error| ExportError::new(format!("telemetry file sink: {error}")))?;
        Ok(Self { file })
    }
}

impl ExportSink for FileSink {
    fn write_batch(&mut self, request: &[u8]) -> Result<(), ExportError> {
        use std::io::Write;
        // The batch writer terminates every record with a newline, so the
        // request is already a complete newline-delimited block.
        self.file
            .write_all(request)
            .map_err(|error| ExportError::new(format!("telemetry file sink: {error}")))
    }
}

/// Byte- and count-bounded batching over one [`ExportSink`].
#[derive(Debug)]
pub struct BatchExporter<S: ExportSink> {
    sink: S,
    config: ExporterConfig,
    queue: Vec<Vec<u8>>,
    queue_bytes: usize,
    requests: u64,
    processed: u64,
    diagnostics: Vec<String>,
}

impl<S: ExportSink> BatchExporter<S> {
    /// Build one writer after validating the queue bounds.
    ///
    /// # Errors
    ///
    /// Reports the oracle's validation text for every refused bound.
    pub fn new(sink: S, config: ExporterConfig) -> Result<Self, TelemetryError> {
        config.validate()?;
        Ok(Self {
            sink,
            config,
            queue: Vec::new(),
            queue_bytes: 0,
            requests: 0,
            processed: 0,
            diagnostics: Vec::new(),
        })
    }

    /// Enqueue one record; returns whether it was accepted.
    ///
    /// A record with no Session-log home, an unserializable record, and a record
    /// larger than the request limit are each rejected with the oracle's
    /// diagnostic and never truncated.
    ///
    /// # Errors
    ///
    /// Reports a transport failure raised by a full-batch flush.
    pub fn push(&mut self, record: &TelemetryRecord) -> Result<bool, TelemetryError> {
        let Some(export) = ExportRecord::from_telemetry(record) else {
            self.diagnostics
                .push(WARNING_WITHHELD_SOURCE_EVENT.to_owned());
            return Ok(false);
        };
        let line = serde_json::to_vec(&export).map_err(|_error| {
            self.diagnostics
                .push("Session log serialization failed; record rejected".to_owned());
            TelemetryError::invalid("Session log serialization failed; record rejected")
        })?;
        if line.len() as u64 > self.config.max_request_bytes {
            self.diagnostics.push(format!(
                "Session log record rejected; content was not truncated: Session log record exceeds maxRequestBytes: {} > {}",
                line.len(),
                self.config.max_request_bytes
            ));
            return Ok(false);
        }
        if self.queue.len() >= self.config.max_queue_size {
            self.diagnostics
                .push("Session log queue is full; record rejected".to_owned());
            return Ok(false);
        }
        if self.queue.len() >= self.config.max_export_batch_size
            || self.queue_bytes + line.len() > self.config.max_request_bytes as usize
        {
            self.flush()?;
        }
        self.queue_bytes += line.len();
        self.queue.push(line);
        self.processed = self.processed.saturating_add(1);
        if self.queue.len() >= self.config.max_export_batch_size
            || self.queue_bytes >= self.config.max_request_bytes as usize
        {
            self.flush()?;
        }
        Ok(true)
    }

    /// Deliver the queued records as one request; returns the record count.
    ///
    /// # Errors
    ///
    /// Reports a transport failure raised by the sink.
    pub fn flush(&mut self) -> Result<usize, TelemetryError> {
        if self.queue.is_empty() {
            return Ok(0);
        }
        let mut request = Vec::new();
        for line in &self.queue {
            request.extend_from_slice(line);
            request.push(b'\n');
        }
        let count = self.queue.len();
        self.sink
            .write_batch(&request)
            .map_err(|error| TelemetryError::invalid(error.message))?;
        self.requests = self.requests.saturating_add(1);
        self.queue.clear();
        self.queue_bytes = 0;
        Ok(count)
    }

    /// Flush the queue and shut the sink down.
    ///
    /// # Errors
    ///
    /// Reports a transport failure raised by the flush or the sink teardown.
    pub fn shutdown(&mut self) -> Result<usize, TelemetryError> {
        let count = self.flush()?;
        self.sink
            .shutdown()
            .map_err(|error| TelemetryError::invalid(error.message))?;
        Ok(count)
    }

    /// Records accepted so far.
    #[must_use]
    pub fn processed(&self) -> u64 {
        self.processed
    }

    /// Requests delivered so far.
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requests
    }

    /// Records still queued.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    /// Diagnostics collected from rejections.
    #[must_use]
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    /// Consume the writer and return its sink.
    #[must_use]
    pub fn into_sink(self) -> S {
        self.sink
    }
}

/// Consent-gated capture: the only path into the exporter.
///
/// `emit` is a no-op in every mode (the oracle's backend drops direct records so
/// nothing can bypass feedback authorization). [`Self::capture_session`] is what
/// a submitted feedback event authorizes: it captures the contiguous canonical
/// prefix through the feedback event, redacts every record, and hands it to the
/// batch writer. Later records wait for the next feedback.
pub struct TelemetryPipeline<S: ExportSink> {
    consent: ConsentState,
    redaction: RedactionPipeline,
    exporter: Option<BatchExporter<S>>,
    diagnostics: Vec<String>,
    cursors: BTreeMap<String, u64>,
    copied_exporter_diagnostics: usize,
}

impl<S: ExportSink> TelemetryPipeline<S> {
    /// Build a pipeline for one consent state.
    ///
    /// `DISABLED` constructs no batch writer at all, so no exporter option is
    /// validated and nothing can leave the process. `FEEDBACK_ONLY` needs a
    /// validated [`ExporterConfig`] and a sink.
    ///
    /// # Errors
    ///
    /// Reports the exporter configuration refusal while uploading.
    pub fn new(
        consent: ConsentState,
        redaction: RedactionPipeline,
        exporter: Option<(ExporterConfig, S)>,
    ) -> Result<Self, TelemetryError> {
        let exporter = match consent.effective_mode() {
            SessionTelemetryMode::Disabled => None,
            SessionTelemetryMode::FeedbackOnly => match exporter {
                Some((config, sink)) => Some(BatchExporter::new(sink, config)?),
                None => {
                    return Err(TelemetryError::invalid(
                        "session-telemetry-otel: exporter.url is required (the full OTLP logs endpoint)",
                    ));
                }
            },
        };
        Ok(Self {
            consent,
            redaction,
            exporter,
            diagnostics: Vec::new(),
            cursors: BTreeMap::new(),
            copied_exporter_diagnostics: 0,
        })
    }

    /// The sharing disclosure of this pipeline.
    #[must_use]
    pub fn sharing(&self) -> SharingStatus {
        self.consent.sharing()
    }

    /// Whether a transport exists.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.exporter.is_some()
    }

    /// Direct records never reach the transport in any mode.
    ///
    /// This mirrors the oracle backend's `emit` no-op: only
    /// [`Self::capture_session`] can hand a record over.
    pub fn emit(&mut self, _record: &TelemetryRecord) {}

    /// Capture the canonical prefix through a submitted feedback event.
    ///
    /// This is the consent-enforcing entry point: an event that
    /// [`crate::event::authorizes_capture`] rejects captures nothing, so
    /// ordinary activity, inherited fork feedback, and a message feedback event
    /// naming another Session can never upload anything.
    ///
    /// # Errors
    ///
    /// Reports a malformed event envelope, a redaction failure, or a transport
    /// failure.
    pub fn capture_feedback(
        &mut self,
        session_id: &str,
        header: &crate::event::SessionHeaderFacts,
        events: &[serde_json::Value],
        feedback: &serde_json::Value,
    ) -> Result<usize, TelemetryError> {
        if !crate::event::authorizes_capture(header, session_id, feedback) {
            return Ok(0);
        }
        let through_seq = feedback
            .get("seq")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| TelemetryError::invalid("session telemetry requires event.seq"))?;
        self.capture_session(session_id, header, events, through_seq)
    }

    /// Capture the canonical prefix through `through_seq` after a feedback
    /// submission, returning the number of records accepted by the writer.
    ///
    /// The caller has already established that the event at `through_seq`
    /// authorizes capture ([`crate::event::authorizes_capture`]). A disabled
    /// pipeline records the oracle's local warning instead of connecting.
    ///
    /// # Errors
    ///
    /// Reports a redaction transform or transport failure.
    pub fn capture_session(
        &mut self,
        session_id: &str,
        header: &crate::event::SessionHeaderFacts,
        events: &[serde_json::Value],
        through_seq: u64,
    ) -> Result<usize, TelemetryError> {
        let Some(exporter) = self.exporter.as_mut() else {
            self.diagnostics.push(WARNING_DISABLED_FEEDBACK.to_owned());
            return Ok(0);
        };
        let start = self
            .cursors
            .get(session_id)
            .copied()
            .map_or(0, |seq| seq.saturating_add(1));
        let mut accepted = 0;
        let mut highest = None;
        for event in events {
            let seq = event
                .get("seq")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            if seq < start || seq > through_seq {
                continue;
            }
            let record = crate::event::capture_event(session_id, header, event)?;
            let Some(redacted) = self.redaction.apply(&record) else {
                self.diagnostics
                    .push("session telemetry withheld a record: redaction rule failed".to_owned());
                continue;
            };
            if redacted.source_event.is_none() {
                self.diagnostics
                    .push(WARNING_WITHHELD_SOURCE_EVENT.to_owned());
                continue;
            }
            if exporter.push(&redacted)? {
                accepted += 1;
            }
            highest = Some(seq);
        }
        let previous = self.cursors.get(session_id).copied().unwrap_or(0);
        let highest = highest.unwrap_or(through_seq).max(previous);
        self.cursors.insert(session_id.to_owned(), highest);
        let (new_diagnostics, total) = {
            let all = exporter.diagnostics();
            (all[self.copied_exporter_diagnostics..].to_vec(), all.len())
        };
        self.diagnostics.extend(new_diagnostics);
        self.copied_exporter_diagnostics = total;
        Ok(accepted)
    }

    /// Flush queued records; returns the record count.
    ///
    /// # Errors
    ///
    /// Reports a transport failure.
    pub fn flush(&mut self) -> Result<usize, TelemetryError> {
        match self.exporter.as_mut() {
            None => Ok(0),
            Some(exporter) => exporter.flush(),
        }
    }

    /// Flush and release the transport.
    ///
    /// # Errors
    ///
    /// Reports a transport failure.
    pub fn shutdown(&mut self) -> Result<usize, TelemetryError> {
        match self.exporter.as_mut() {
            None => Ok(0),
            Some(exporter) => exporter.shutdown(),
        }
    }

    /// Diagnostics from rejected records and disabled feedback.
    #[must_use]
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    /// The exporter, when one exists.
    #[must_use]
    pub fn exporter(&self) -> Option<&BatchExporter<S>> {
        self.exporter.as_ref()
    }

    /// The exporter, mutably.
    #[must_use]
    pub fn exporter_mut(&mut self) -> Option<&mut BatchExporter<S>> {
        self.exporter.as_mut()
    }

    /// Take the writer back out of the pipeline.
    #[must_use]
    pub fn into_exporter(self) -> Option<BatchExporter<S>> {
        self.exporter
    }
}
