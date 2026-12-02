//! Consent, the session-telemetry event vocabulary, outbound redaction, the
//! exporter seam, and the per-harness-home anonymous identity.
//!
//! Ported from the pinned oracle's `packages/session/session-telemetry`
//! (capture contract, record vocabulary, redaction waterfall),
//! `packages/session/session-telemetry-otel` (modes, feedback authorization,
//! per-batch delivery attributes, identity, shutdown deadline),
//! `packages/telemetry/otel` (byte/count batching, single-record rejection),
//! `packages/host/product-telemetry-otel` (ordinary event channel),
//! `packages/client/product-analytics` (the closed product-event vocabulary),
//! and `packages/identity/anonymous-user-id` (anonymous identity creation and
//! persistence under `$DSH_HOME`).
//!
//! ## What leaves the process
//!
//! Nothing, unless a deployment mounts a transport and a user consents:
//!
//! - [`exporter::TelemetryPipeline`] constructs no transport in
//!   [`consent::SessionTelemetryMode::Disabled`] and never opens a socket of its
//!   own; the transport is the caller's [`exporter::ExportSink`].
//! - In the default [`consent::SessionTelemetryMode::FeedbackOnly`], ordinary
//!   activity never enters the exporter: only
//!   [`exporter::TelemetryPipeline::capture_session`], called after a new
//!   explicit feedback submission, hands the canonical prefix over.
//! - [`event::authorizes_capture`] decides which events authorize that prefix,
//!   and inherited fork feedback never does.
//! - [`redact::RedactionPipeline`] ships no rules (the oracle's policy), so a
//!   deployment owns its rule set; [`redact::SecretRedactor`] is the reference
//!   rule set for secrets, emails, and home paths.
//! - [`product::ProductEvent`] enforces the closed attribute allow-list, so a
//!   caller cannot add a third-party identifier or message content.
//!
//! ## Consent
//!
//! [`consent::ConsentStore`] persists the master switch, the sharing mode, and
//! the product-analytics switch in the `telemetry` settings namespace.
//! [`consent::PrivacySwitches`] reads the launch-time switches, and its
//! [`PrivacySwitches::effective_mode`](consent::PrivacySwitches::effective_mode)
//! always puts `DSH_TELEMETRY_DISABLED` first and `DSH_TELEMETRY_MODE` second,
//! exactly as the oracle's launcher does.
//!
//! ## Port-only decisions
//!
//! 1. **No network.** The oracle delegates OTLP delivery to the OTel SDK's HTTP
//!    exporter. The port owns a `trait ExportSink` and a batch writer; it never
//!    opens a socket, and the shipped writer is in-memory/file only.
//! 2. **Settings-backed consent.** The oracle's mode is composition
//!    configuration. The port also persists consent in the settings document so
//!    an in-product switch exists, while a deployment that never mounts the
//!    settings store behaves exactly like the oracle.
//! 3. **Redaction rules.** The oracle ships none. [`redact::SecretRedactor`] is
//!    the port's reference rule set, documented as deployment-mountable rather
//!    than enabled by default.
//! 4. **Direct records are dropped in every mode.** The oracle backend's
//!    `emit()` is a no-op so nothing bypasses feedback authorization; the port
//!    keeps that contract ([`exporter::TelemetryPipeline::emit`]).

#![forbid(unsafe_code)]

pub mod consent;
pub mod error;
pub mod event;
pub mod exporter;
pub mod identity;
pub mod product;
pub mod redact;

pub use consent::{
    ConsentState, ConsentStore, DEFAULT_TELEMETRY_MODE, DEFAULT_TELEMETRY_OTLP_URL,
    PrivacySwitches, SessionTelemetryMode, SharingStatus, TELEMETRY_DISABLED_ENV,
    TELEMETRY_MODE_ENV, TELEMETRY_OTLP_URL_ENV, TELEMETRY_SETTINGS_NAMESPACE,
    telemetry_settings_schema,
};
pub use error::{ExportError, TelemetryError};
pub use event::{
    AttrValue, BATCH_PURPOSE_CONVERSATION, DeliveryBatch, OP_AGENT_ERROR, OP_SHUTDOWN,
    SESSION_LOG_EVENT_NAME, SessionHeaderFacts, SourceEvent, TelemetryChannel, TelemetryRecord,
    TelemetrySeverity, WARNING_DISABLED_FEEDBACK, WARNING_NON_CANONICAL_EVENT,
    WARNING_WITHHELD_SOURCE_EVENT, agent_error_record, authorizes_capture, capture_event,
    severity_of, shutdown_record,
};
pub use exporter::{
    BatchExporter, DEFAULT_MAX_EXPORT_BATCH_SIZE, DEFAULT_MAX_QUEUE_SIZE,
    DEFAULT_SHUTDOWN_TIMEOUT_MILLIS, ExportRecord, ExportSink, ExporterConfig, FileSink,
    MAX_TIMER_DELAY_MILLIS, MemorySink, SESSION_LOG_MAX_REQUEST_BYTES, TelemetryPipeline,
};
pub use identity::{
    ANONYMOUS_USER_ID_FILE_NAME, AnonymousUserId, anonymous_user_id_path,
    get_or_create_anonymous_user_id, get_or_create_for_dsh_home, read_persisted_id,
    resolve_default_home,
};
pub use product::{
    ENVIRONMENT_ATTRIBUTES, PRODUCT_EVENT_NAMES, ProductEvent, ProductEventName,
    REPORT_ENVELOPE_ATTRIBUTES,
};
pub use redact::{
    HOME_PLACEHOLDER, REDACTED_EMAIL, REDACTED_SECRET, RedactionPipeline, RedactionRule,
    SecretRedactor,
};
