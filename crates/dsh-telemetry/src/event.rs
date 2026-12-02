//! The session-telemetry event vocabulary: records, identity attributes,
//! severity mapping, feedback authorization, and operational markers.
//!
//! Port of `@deepseek-ai/dsh-session-telemetry/src/index.ts`
//! (`SessionTelemetryRecord`, `SessionTelemetrySeverity`) and
//! `src/coordinator.ts` (`severityOf`, `identityOf`, `shutdownRecord`,
//! `relayAgentError`), plus `@deepseek-ai/dsh-session-telemetry-otel/src/index.ts`
//! (`isFeedback`, the disabled-feedback warning, the non-canonical-event
//! warning) and `src/batch.ts` (`delivery.*` batch attributes,
//! purpose `conversation`).
//!
//! Capture builds one ledger record per canonical Session event. Ops records
//! carry the two signals with no Session-log home (`agent-error`, `shutdown`)
//! and deliberately omit event identity so they can never be mistaken for
//! ledger rows.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::TelemetryError;

/// OTel log record name the Session-log channel emits.
pub const SESSION_LOG_EVENT_NAME: &str = "session-log";

/// Operational record name for a failed agent turn or step.
pub const OP_AGENT_ERROR: &str = "agent-error";

/// Operational record name for a clean Session exit.
pub const OP_SHUTDOWN: &str = "shutdown";

/// Batch delivery purpose for conversation history.
pub const BATCH_PURPOSE_CONVERSATION: &str = "conversation";

/// Local warning emitted when recorded feedback cannot be uploaded.
pub const WARNING_DISABLED_FEEDBACK: &str =
    "OpenTelemetry session upload is DISABLED; this feedback is not uploaded through OpenTelemetry";

/// Local warning emitted for a feedback event that is not in the canonical log.
pub const WARNING_NON_CANONICAL_EVENT: &str =
    "session telemetry ignored an event absent from the canonical session log";

/// Local warning emitted when redaction removed the envelope a record needs.
pub const WARNING_WITHHELD_SOURCE_EVENT: &str =
    "Session log record withheld: redaction removed sourceEvent";

/// Ledger (session-log mirror) or ops (operational signal) channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TelemetryChannel {
    /// One canonical Session event.
    Ledger,
    /// One operational signal with no Session-log home.
    Ops,
}

/// Severity of a telemetry record, pre-mapped at capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TelemetrySeverity {
    /// Ordinary activity.
    Info,
    /// A policy-level warning.
    Warn,
    /// An event whose own outcome flag says it failed.
    Error,
}

impl TelemetrySeverity {
    /// The OTel severity number the channel records.
    #[must_use]
    pub const fn severity_number(self) -> u32 {
        match self {
            Self::Info => 9,
            Self::Warn => 13,
            Self::Error => 17,
        }
    }

    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// One scalar attribute value: a string or a JSON number.
#[derive(Clone, Debug, PartialEq)]
pub enum AttrValue {
    /// A string attribute.
    String(String),
    /// A numeric attribute.
    Number(serde_json::Number),
}

impl AttrValue {
    /// Build a string attribute.
    #[must_use]
    pub fn string(value: impl Into<String>) -> Self {
        Self::String(value.into())
    }

    /// Build an unsigned numeric attribute.
    #[must_use]
    pub fn number(value: u64) -> Self {
        Self::Number(serde_json::Number::from(value))
    }

    /// The string value, when this attribute is a string.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            Self::Number(_) => None,
        }
    }

    /// The numeric value, when this attribute is a number.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::String(_) => None,
            Self::Number(value) => value.as_u64(),
        }
    }
}

impl From<&str> for AttrValue {
    fn from(value: &str) -> Self {
        Self::string(value)
    }
}

impl From<String> for AttrValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<u64> for AttrValue {
    fn from(value: u64) -> Self {
        Self::number(value)
    }
}

impl Serialize for AttrValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::String(value) => serializer.serialize_str(value),
            Self::Number(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AttrValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            String(String),
            Number(serde_json::Number),
        }
        match Wire::deserialize(deserializer)? {
            Wire::String(value) => Ok(Self::String(value)),
            Wire::Number(value) => Ok(Self::Number(value)),
        }
    }
}

/// The canonical envelope a ledger record mirrors, without `data`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceEvent {
    /// Owning Session id.
    pub session_id: String,
    /// The event envelope excluding `data`.
    pub envelope: Map<String, Value>,
}

/// One logical record handed to a backend.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryRecord {
    /// Canonical envelope without data; absent for operational records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_event: Option<SourceEvent>,
    /// Ledger or ops channel.
    pub channel: TelemetryChannel,
    /// Unix epoch milliseconds.
    pub time: u64,
    /// Pre-mapped alerting severity.
    pub severity: TelemetrySeverity,
    /// Identity attributes, deliberately minimal.
    pub attributes: std::collections::BTreeMap<String, AttrValue>,
    /// The complete payload: the event `data` copy, or the op payload.
    pub body: Value,
}

impl TelemetryRecord {
    /// The name this record is exported under, when it can be exported at all.
    ///
    /// The OTel Session-log channel exports ledger records as `session-log`;
    /// an ops record has no Session-log home and is never exported there.
    #[must_use]
    pub const fn export_name(&self) -> Option<&'static str> {
        match self.channel {
            TelemetryChannel::Ledger if self.source_event.is_some() => Some(SESSION_LOG_EVENT_NAME),
            _ => None,
        }
    }

    /// The operational op name, for an ops record.
    #[must_use]
    pub fn op(&self) -> Option<&str> {
        self.attributes
            .get("telemetry.op")
            .and_then(AttrValue::as_str)
    }
}

/// Session header facts a ledger record reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionHeaderFacts {
    /// Session format generation.
    pub format_version: u64,
    /// Working directory, when the header carries one.
    pub cwd: Option<String>,
    /// Parent Session id of a forked Session.
    pub parent_session_id: Option<String>,
    /// Whether this Session inherited a seeded prefix.
    pub seeded: bool,
    /// Exact inherited event count of a seeded Session.
    pub inherited_event_count: u64,
}

/// Build one ledger record from a canonical Session event.
///
/// # Errors
///
/// Fails when the event does not carry the canonical `seq`, `time`, and `type`
/// envelope this channel mirrors.
pub fn capture_event(
    session_id: &str,
    header: &SessionHeaderFacts,
    event: &Value,
) -> Result<TelemetryRecord, TelemetryError> {
    let object = event.as_object().ok_or_else(|| {
        TelemetryError::invalid("session telemetry requires an event object (seq, time, type)")
    })?;
    let seq = object
        .get("seq")
        .and_then(Value::as_u64)
        .ok_or_else(|| TelemetryError::invalid("session telemetry requires event.seq"))?;
    let time = object
        .get("time")
        .and_then(Value::as_u64)
        .ok_or_else(|| TelemetryError::invalid("session telemetry requires event.time"))?;
    let event_type = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| TelemetryError::invalid("session telemetry requires event.type"))?;

    let mut envelope = object.clone();
    envelope.remove("data");

    let mut attributes = std::collections::BTreeMap::new();
    attributes.insert("session.id".to_owned(), AttrValue::string(session_id));
    attributes.insert(
        "session.format_version".to_owned(),
        AttrValue::number(header.format_version),
    );
    attributes.insert("event.type".to_owned(), AttrValue::string(event_type));
    attributes.insert("event.seq".to_owned(), AttrValue::number(seq));
    if let Some(cwd) = &header.cwd {
        attributes.insert("session.cwd".to_owned(), AttrValue::string(cwd));
    }
    if let Some(parent) = &header.parent_session_id {
        attributes.insert("session.parent_id".to_owned(), AttrValue::string(parent));
    }
    if header.seeded {
        attributes.insert(
            "session.seed_length".to_owned(),
            AttrValue::number(header.inherited_event_count),
        );
    }

    Ok(TelemetryRecord {
        source_event: Some(SourceEvent {
            session_id: session_id.to_owned(),
            envelope,
        }),
        channel: TelemetryChannel::Ledger,
        time,
        severity: severity_of(event),
        attributes,
        body: object.get("data").cloned().unwrap_or(Value::Null),
    })
}

/// Map an event's own outcome flag to the pre-baked alerting severity.
#[must_use]
pub fn severity_of(event: &Value) -> TelemetrySeverity {
    match event.get("type").and_then(Value::as_str) {
        Some("tool/result") => {
            if event
                .get("data")
                .and_then(|data| data.get("message"))
                .and_then(|message| message.get("isError"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                TelemetrySeverity::Error
            } else {
                TelemetrySeverity::Info
            }
        }
        Some("turn/end") => {
            if event
                .get("data")
                .and_then(|data| data.get("reason"))
                .and_then(|reason| reason.get("kind"))
                .and_then(Value::as_str)
                == Some("error")
            {
                TelemetrySeverity::Error
            } else {
                TelemetrySeverity::Info
            }
        }
        _ => TelemetrySeverity::Info,
    }
}

/// Whether one event is a feedback submission that authorizes capture.
///
/// Only this Session's own explicit feedback authorizes replay: inherited fork
/// seeds never do, and a message feedback event authorizes only the Session its
/// payload names.
#[must_use]
pub fn authorizes_capture(header: &SessionHeaderFacts, session_id: &str, event: &Value) -> bool {
    let Some(seq) = event.get("seq").and_then(Value::as_u64) else {
        return false;
    };
    if seq < header.inherited_event_count {
        return false;
    }
    match event.get("type").and_then(Value::as_str) {
        Some("feedback/record") => true,
        Some("feedback/message-put" | "feedback/message-delete") => event
            .get("data")
            .and_then(|data| data.get("sessionId"))
            .and_then(Value::as_str)
            .is_some_and(|value| value == session_id),
        _ => false,
    }
}

/// Build the clean-exit operational marker.
#[must_use]
pub fn shutdown_record(session_id: &str, time: u64) -> TelemetryRecord {
    let mut attributes = std::collections::BTreeMap::new();
    attributes.insert("telemetry.op".to_owned(), AttrValue::string(OP_SHUTDOWN));
    attributes.insert("session.id".to_owned(), AttrValue::string(session_id));
    TelemetryRecord {
        source_event: None,
        channel: TelemetryChannel::Ops,
        time,
        severity: TelemetrySeverity::Info,
        attributes,
        body: serde_json::json!({ "op": OP_SHUTDOWN }),
    }
}

/// Build one failed-turn operational record.
#[must_use]
pub fn agent_error_record(
    session_id: &str,
    agent_id: &str,
    turn: u64,
    step: u64,
    error_name: &str,
    error_message: &str,
    time: u64,
) -> TelemetryRecord {
    let mut attributes = std::collections::BTreeMap::new();
    attributes.insert("telemetry.op".to_owned(), AttrValue::string(OP_AGENT_ERROR));
    attributes.insert("session.id".to_owned(), AttrValue::string(session_id));
    attributes.insert("agent.id".to_owned(), AttrValue::string(agent_id));
    attributes.insert("error.name".to_owned(), AttrValue::string(error_name));
    attributes.insert("turn".to_owned(), AttrValue::number(turn));
    attributes.insert("step".to_owned(), AttrValue::number(step));
    TelemetryRecord {
        source_event: None,
        channel: TelemetryChannel::Ops,
        time,
        severity: TelemetrySeverity::Error,
        attributes,
        body: serde_json::json!({ "name": error_name, "message": error_message }),
    }
}

/// The `delivery.*` attributes and Session dimensions of one contiguous batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryBatch {
    /// Session the whole range belongs to.
    pub session_id: String,
    /// Session format generation the sequence numbers belong to.
    pub format_version: u64,
    /// Sequence before this batch's first event.
    pub after_seq: u64,
    /// Highest sequence represented by the batch.
    pub through_seq: u64,
    /// Session working directory at capture time.
    pub cwd: Option<String>,
    /// Parent Session id of a seeded Session.
    pub parent_session_id: Option<String>,
    /// Exact inherited prefix length of a seeded Session.
    pub seed_length: Option<u64>,
    /// Idempotency key unique to this formed batch.
    pub batch_id: String,
    /// Delivery purpose; [`BATCH_PURPOSE_CONVERSATION`] today.
    pub purpose: String,
    /// Number of events the batch carries.
    pub event_count: u64,
}

impl DeliveryBatch {
    /// The record's attribute set.
    #[must_use]
    pub fn attributes(&self) -> std::collections::BTreeMap<String, AttrValue> {
        let mut attributes = std::collections::BTreeMap::new();
        attributes.insert("session.id".to_owned(), AttrValue::string(&self.session_id));
        attributes.insert(
            "session.format_version".to_owned(),
            AttrValue::number(self.format_version),
        );
        attributes.insert(
            "delivery.batch_id".to_owned(),
            AttrValue::string(&self.batch_id),
        );
        attributes.insert(
            "delivery.after_seq".to_owned(),
            AttrValue::number(self.after_seq),
        );
        attributes.insert(
            "delivery.through_seq".to_owned(),
            AttrValue::number(self.through_seq),
        );
        attributes.insert(
            "delivery.event_count".to_owned(),
            AttrValue::number(self.event_count),
        );
        attributes.insert(
            "delivery.purpose".to_owned(),
            AttrValue::string(&self.purpose),
        );
        if let Some(cwd) = &self.cwd {
            attributes.insert("session.cwd".to_owned(), AttrValue::string(cwd));
        }
        if let Some(parent) = &self.parent_session_id {
            attributes.insert("session.parent_id".to_owned(), AttrValue::string(parent));
        }
        if let Some(seed_length) = self.seed_length {
            attributes.insert(
                "session.seed_length".to_owned(),
                AttrValue::number(seed_length),
            );
        }
        attributes
    }
}
