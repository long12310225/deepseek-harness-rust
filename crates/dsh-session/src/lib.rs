//! Session log formats, V4 writer, lossless JSONL reading, surface projection,
//! and `deriveMessages`.
//!
//! Wave 1 starts with the V4 physical format: a single header row followed by
//! event rows. Later migrations feed older generations into the same model.

#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod handle;
mod migrate;

pub use handle::SessionHandle;

use dsh_types::{Message, SESSION_FORMAT_VERSION, SessionId, SessionSeq};
use serde_json::{Map, Value};
use std::fmt;

/// A session format or validation failure.
#[derive(Debug, thiserror::Error)]
pub enum SessionFormatError {
    /// The stored generation is newer than this writer.
    #[error("unsupported future session format version {0}")]
    FutureVersion(u64),
    /// The JSON was not a lossless session artifact.
    #[error("malformed session log: {0}")]
    Malformed(String),
    /// The header did not match its physical version.
    #[error("invalid session header: {0}")]
    Header(String),
    /// An event row did not match the physical format.
    #[error("invalid session event at row {row}: {message}")]
    Event {
        /// Zero-based row position after the header.
        row: usize,
        /// What was wrong.
        message: String,
    },
}

/// Storage metadata shared by every supported generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHeader {
    /// Logical format version (the logical header always reports its source version).
    pub version: u64,
    /// Session identity.
    pub id: SessionId,
    /// Unix epoch milliseconds at creation.
    pub created_at: u64,
    /// Canonical absolute working directory.
    pub cwd: Option<String>,
    /// Direct creator or side-conversation source.
    pub parent_session: Option<SessionId>,
    /// Whether the log contains a fork-inherited prefix.
    pub is_seeded: bool,
    /// Released V0/V1 inherited prefix length, when stored on the header.
    pub seed_length: Option<u64>,
    /// Product classification.
    pub origin: Option<String>,
    /// Delegation depth; absent means zero.
    pub delegation_depth: u64,
    /// Agent preset identity.
    pub agent_preset: Option<String>,
}

/// How one surface event entered the ordered model-visible surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceOp {
    /// Append to the tail.
    Append,
    /// Replace surface nodes from `start` through `end` inclusive.
    Replace {
        /// First shadowed surface sequence.
        start: SessionSeq,
        /// Last shadowed surface sequence.
        end: SessionSeq,
    },
}

/// One logical session event.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionEvent {
    /// Contiguous position in the log.
    pub seq: SessionSeq,
    /// Unix epoch milliseconds.
    pub time: u64,
    /// Event discriminator.
    pub event_type: String,
    /// Event payload.
    pub data: Value,
    /// Whether an unknown reader may skip this event.
    pub ignorable: bool,
    /// Known earlier source events, expanded from physical ranges.
    pub source_event_seqs: Vec<u64>,
    /// Surface placement, present only on message-producing events.
    pub surface_op: Option<SurfaceOp>,
}

impl SessionEvent {
    /// The normalized JSON object one v4 JSONL line carries.
    #[must_use]
    pub fn json_row(&self) -> Value {
        let mut row = Map::new();
        row.insert("type".to_owned(), Value::String(self.event_type.clone()));
        row.insert("seq".to_owned(), Value::Number(self.seq.get().into()));
        row.insert("time".to_owned(), Value::Number(self.time.into()));
        row.insert("data".to_owned(), self.data.clone());
        if self.ignorable {
            row.insert("ignorable".to_owned(), Value::Bool(true));
        }
        if !self.source_event_seqs.is_empty() {
            row.insert(
                "sourceEventSeqs".to_owned(),
                encode_source_event_ranges(&self.source_event_seqs),
            );
        }
        if let Some(surface_op) = self.surface_op {
            row.insert("surfaceOp".to_owned(), encode_surface_op(surface_op));
        }
        Value::Object(row)
    }
}

/// Durable sink for one Session's append-only log.
///
/// Called while the handle holds the store lock, so implementations must stay
/// synchronous and must not re-enter the handle.
pub trait SessionPersist: std::fmt::Debug + Send + Sync {
    /// One event was appended behind `header`.
    fn append(&self, header: &SessionHeader, event: &SessionEvent);
    /// The whole artifact was rewritten.
    fn replace(&self, artifact: &SessionArtifact);
}

/// A detached, complete session artifact.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionArtifact {
    /// Validated storage metadata.
    pub header: SessionHeader,
    /// Exact inherited prefix length, when the log carries a tagged marker.
    pub inherited_event_count: Option<u64>,
    /// Events in contiguous sequence order.
    pub events: Vec<SessionEvent>,
}

impl SessionArtifact {
    /// Read one complete logical artifact from a normalized or physical JSONL log.
    pub fn read_jsonl(input: &str) -> Result<Self, SessionFormatError> {
        let mut lines = input
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty());
        let Some((_, first)) = lines.next() else {
            return Err(SessionFormatError::Malformed(
                "empty session log".to_owned(),
            ));
        };
        let header_value = parse_json(first, 0)?;
        let header = parse_header(&header_value)?;
        if header.version > u64::from(SESSION_FORMAT_VERSION) {
            return Err(SessionFormatError::FutureVersion(header.version));
        }

        let mut events = Vec::new();
        let mut inherited_event_count = if header.version < 2 {
            header.seed_length
        } else {
            None
        };
        for (line_number, line) in lines {
            let row = parse_json(line, line_number)?;
            if header.version < 2 {
                if let Some(expanded) = expand_packed_row(&row, events.len(), line_number)? {
                    events.extend(expanded);
                    continue;
                }
            }
            let event = parse_v4_event(&row, events.len(), line_number)?;
            if event.event_type == "session/end-seed"
                && event
                    .data
                    .get("inherited")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                inherited_event_count = Some(event.seq.get());
            }
            events.push(event);
        }
        let artifact = Self {
            header,
            inherited_event_count,
            events,
        };
        let mut artifact = artifact;
        if artifact.header.version == 0 {
            artifact =
                migrate::migrate_v0_to_v1(artifact).map_err(SessionFormatError::Malformed)?;
        }
        if artifact.header.version == 1 {
            artifact =
                migrate::migrate_v1_to_v2(artifact).map_err(SessionFormatError::Malformed)?;
        }
        if artifact.header.version == 2 {
            artifact =
                migrate::migrate_v2_to_v3(artifact).map_err(SessionFormatError::Malformed)?;
        }
        if artifact.header.version == 3 {
            artifact =
                migrate::migrate_v3_to_v4(artifact).map_err(SessionFormatError::Malformed)?;
        }
        Ok(artifact)
    }

    /// Encode this artifact as the current V4 physical JSONL log.
    pub fn write_jsonl_v4(&self) -> Result<String, SessionFormatError> {
        let mut output = String::new();
        let mut header = Map::new();
        header.insert("type".to_owned(), Value::String("session".to_owned()));
        header.insert(
            "version".to_owned(),
            Value::Number(u64::from(SESSION_FORMAT_VERSION).into()),
        );
        header.insert("id".to_owned(), Value::String(self.header.id.to_string()));
        header.insert(
            "createdAt".to_owned(),
            Value::Number(self.header.created_at.into()),
        );
        if let Some(cwd) = &self.header.cwd {
            header.insert("cwd".to_owned(), Value::String(cwd.clone()));
        }
        if let Some(parent) = &self.header.parent_session {
            header.insert(
                "parentSession".to_owned(),
                Value::String(parent.to_string()),
            );
        }
        header.insert("isSeeded".to_owned(), Value::Bool(self.header.is_seeded));
        if let Some(origin) = &self.header.origin {
            header.insert("origin".to_owned(), Value::String(origin.clone()));
        }
        header.insert(
            "delegationDepth".to_owned(),
            Value::Number(self.header.delegation_depth.into()),
        );
        if let Some(preset) = &self.header.agent_preset {
            header.insert("agentPreset".to_owned(), Value::String(preset.clone()));
        }
        output.push_str(&Value::Object(header).to_string());
        output.push('\n');

        for event in &self.events {
            output.push_str(&event.json_row().to_string());
            output.push('\n');
        }
        Ok(output)
    }

    /// Derive the model-visible message list from the folded surface.
    #[must_use]
    pub fn derive_messages(&self) -> Vec<Message> {
        self.derive_surface_messages()
            .into_iter()
            .map(|(_, message)| message)
            .collect()
    }

    /// Derive surface sequence numbers with their model-visible messages.
    #[must_use]
    pub fn derive_surface_messages(&self) -> Vec<(SessionSeq, Message)> {
        let mut nodes: Vec<(SessionSeq, &SessionEvent)> = Vec::new();
        for event in &self.events {
            match event.surface_op {
                None => {}
                Some(SurfaceOp::Append) => nodes.push((event.seq, event)),
                Some(SurfaceOp::Replace { start, end }) => {
                    let Some(first) = nodes.iter().position(|(seq, _)| *seq == start) else {
                        continue;
                    };
                    let Some(last) = nodes.iter().position(|(seq, _)| *seq == end) else {
                        continue;
                    };
                    if last < first {
                        continue;
                    }
                    nodes.splice(first..=last, [(event.seq, event)]);
                }
            }
        }

        let mut messages = Vec::new();
        for (seq, event) in nodes {
            let Some(value) = derive_event_message(event) else {
                continue;
            };
            if let Ok(message) = serde_json::from_value::<Message>(value) {
                messages.push((seq, message));
            }
        }
        messages
    }
}

fn derive_event_message(event: &SessionEvent) -> Option<Value> {
    match event.event_type.as_str() {
        "user/message" => Some(event.data.clone()),
        "system/message" | "developer/message" | "assistant/message" | "tool/result" => {
            let message = event.data.get("message")?;
            let content = message.get("content")?.as_array()?;
            if content.is_empty() {
                None
            } else {
                Some(message.clone())
            }
        }
        _ => None,
    }
}

fn parse_json(line: &str, line_number: usize) -> Result<Value, SessionFormatError> {
    serde_json::from_str(line).map_err(|error| {
        SessionFormatError::Malformed(format!("line {}: {error}", line_number + 1))
    })
}

fn parse_header(value: &Value) -> Result<SessionHeader, SessionFormatError> {
    let object = value
        .as_object()
        .ok_or_else(|| SessionFormatError::Header("header must be a JSON object".to_owned()))?;
    if object.get("type").and_then(Value::as_str) != Some("session") {
        return Err(SessionFormatError::Header(
            "first row must be the session header".to_owned(),
        ));
    }
    let version = object
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            SessionFormatError::Header("version must be a non-negative integer".to_owned())
        })?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| SessionFormatError::Header("id must be a string".to_owned()))?;
    let created_at = object
        .get("createdAt")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            SessionFormatError::Header("createdAt must be a non-negative integer".to_owned())
        })?;
    let is_seeded = object
        .get("isSeeded")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| object.contains_key("seedLength"));
    let delegation_depth = object
        .get("delegationDepth")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let seed_length = object.get("seedLength").and_then(Value::as_u64);
    Ok(SessionHeader {
        version,
        id: SessionId::new(id),
        created_at,
        cwd: optional_string(object, "cwd")?,
        parent_session: optional_string(object, "parentSession")?.map(SessionId::new),
        is_seeded,
        seed_length,
        origin: optional_string(object, "origin")?,
        delegation_depth,
        agent_preset: optional_string(object, "agentPreset")?,
    })
}

fn optional_string(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, SessionFormatError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(SessionFormatError::Header(format!(
            "{key} must be a string when present"
        ))),
    }
}

fn parse_v4_event(
    value: &Value,
    expected_seq: usize,
    row: usize,
) -> Result<SessionEvent, SessionFormatError> {
    let object = value.as_object().ok_or_else(|| SessionFormatError::Event {
        row,
        message: "event row must be a JSON object".to_owned(),
    })?;
    let event_type = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| SessionFormatError::Event {
            row,
            message: "type must be a string".to_owned(),
        })?
        .to_owned();
    let seq = match object.get("seq") {
        Some(value) => value.as_u64().ok_or_else(|| SessionFormatError::Event {
            row,
            message: "seq must be a non-negative integer".to_owned(),
        })?,
        None => expected_seq as u64,
    };
    if seq != expected_seq as u64 {
        return Err(SessionFormatError::Event {
            row,
            message: format!("seq gap: expected {expected_seq}, got {seq}"),
        });
    }
    let time = match object.get("time") {
        Some(value) => value.as_u64().ok_or_else(|| SessionFormatError::Event {
            row,
            message: "time must be a non-negative integer".to_owned(),
        })?,
        None => 0,
    };
    let data = object
        .get("data")
        .cloned()
        .ok_or_else(|| SessionFormatError::Event {
            row,
            message: "data is required".to_owned(),
        })?;
    let ignorable = match object.get("ignorable") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => {
            return Err(SessionFormatError::Event {
                row,
                message: "ignorable must be true when present".to_owned(),
            });
        }
    };
    let source_event_seqs = match object.get("sourceEventSeqs") {
        None => Vec::new(),
        Some(value) => decode_source_event_ranges(value, seq, row)?,
    };
    let surface_op = match object.get("surfaceOp") {
        None => None,
        Some(value) => Some(parse_surface_op(value, row)?),
    };
    Ok(SessionEvent {
        seq: SessionSeq::new(seq),
        time,
        event_type,
        data,
        ignorable,
        source_event_seqs,
        surface_op,
    })
}

fn parse_surface_op(value: &Value, row: usize) -> Result<SurfaceOp, SessionFormatError> {
    if value.as_str() == Some("append") {
        return Ok(SurfaceOp::Append);
    }
    let object = value.as_object().ok_or_else(|| SessionFormatError::Event {
        row,
        message: "surfaceOp must be \"append\" or a replace object".to_owned(),
    })?;
    if object.get("op").and_then(Value::as_str) != Some("replace") {
        return Err(SessionFormatError::Event {
            row,
            message: "surfaceOp.op must be \"replace\"".to_owned(),
        });
    }
    let start = object
        .get("startSeq")
        .or_else(|| object.get("start"))
        .and_then(Value::as_u64)
        .ok_or_else(|| SessionFormatError::Event {
            row,
            message: "surfaceOp.startSeq must be a non-negative integer".to_owned(),
        })?;
    let end = object
        .get("endSeq")
        .or_else(|| object.get("end"))
        .and_then(Value::as_u64)
        .ok_or_else(|| SessionFormatError::Event {
            row,
            message: "surfaceOp.endSeq must be a non-negative integer".to_owned(),
        })?;
    if start > end {
        return Err(SessionFormatError::Event {
            row,
            message: "surfaceOp.startSeq must not exceed endSeq".to_owned(),
        });
    }
    Ok(SurfaceOp::Replace {
        start: SessionSeq::new(start),
        end: SessionSeq::new(end),
    })
}

fn decode_source_event_ranges(
    value: &Value,
    max_seq: u64,
    row: usize,
) -> Result<Vec<u64>, SessionFormatError> {
    let entries = value.as_array().ok_or_else(|| SessionFormatError::Event {
        row,
        message: "sourceEventSeqs must be an array".to_owned(),
    })?;
    let mut output = Vec::new();
    let mut has_range = false;
    for entry in entries {
        if let Some(seq) = entry.as_u64() {
            output.push(seq);
            continue;
        }
        has_range = true;
        let pair = entry.as_array().ok_or_else(|| SessionFormatError::Event {
            row,
            message: "sourceEventSeqs entry must be a number or [start, end]".to_owned(),
        })?;
        if pair.len() != 2 {
            return Err(SessionFormatError::Event {
                row,
                message: "sourceEventSeqs range must have two entries".to_owned(),
            });
        }
        let start = pair[0].as_u64().ok_or_else(|| SessionFormatError::Event {
            row,
            message: "sourceEventSeqs range start must be a non-negative integer".to_owned(),
        })?;
        let end = pair[1].as_u64().ok_or_else(|| SessionFormatError::Event {
            row,
            message: "sourceEventSeqs range end must be a non-negative integer".to_owned(),
        })?;
        if start > end || end >= max_seq {
            return Err(SessionFormatError::Event {
                row,
                message: "sourceEventSeqs range must reference earlier events".to_owned(),
            });
        }
        for seq in start..=end {
            output.push(seq);
        }
    }
    let mut seen = std::collections::HashSet::new();
    for seq in &output {
        if *seq >= max_seq || !seen.insert(*seq) {
            return Err(SessionFormatError::Event {
                row,
                message: "sourceEventSeqs must reference unique earlier events".to_owned(),
            });
        }
    }
    if has_range && output.windows(2).any(|window| window[1] <= window[0]) {
        return Err(SessionFormatError::Event {
            row,
            message: "sourceEventSeqs ranges must be strictly increasing".to_owned(),
        });
    }
    Ok(output)
}

/// Event types that can join the model-visible surface.
fn surface_eligible(event_type: &str) -> bool {
    matches!(
        event_type,
        "system/message"
            | "developer/message"
            | "user/message"
            | "assistant/message"
            | "tool/result"
    )
}

fn encode_source_event_ranges(values: &[u64]) -> Value {
    let strictly_increasing = values.windows(2).all(|window| window[1] > window[0]);
    if !strictly_increasing {
        return Value::Array(
            values
                .iter()
                .map(|value| Value::Number((*value).into()))
                .collect(),
        );
    }
    let mut output = Vec::new();
    let mut index = 0;
    while index < values.len() {
        let start = values[index];
        let mut end = start;
        while index + 1 < values.len() && values[index + 1] == end + 1 {
            index += 1;
            end += 1;
        }
        let length = end - start + 1;
        if length >= 3 {
            output.push(Value::Array(vec![
                Value::Number(start.into()),
                Value::Number(end.into()),
            ]));
        } else {
            for value in start..=end {
                output.push(Value::Number(value.into()));
            }
        }
        index += 1;
    }
    Value::Array(output)
}

fn encode_surface_op(surface_op: SurfaceOp) -> Value {
    match surface_op {
        SurfaceOp::Append => Value::String("append".to_owned()),
        SurfaceOp::Replace { start, end } => {
            let mut object = Map::new();
            object.insert("op".to_owned(), Value::String("replace".to_owned()));
            object.insert("startSeq".to_owned(), Value::Number(start.get().into()));
            object.insert("endSeq".to_owned(), Value::Number(end.get().into()));
            Value::Object(object)
        }
    }
}

impl fmt::Display for SessionEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}#{}", self.event_type, self.seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn fixture_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compat/fixtures/sessions")
    }

    fn normalize_physical(value: &mut Value) {
        if let Some(object) = value.as_object_mut() {
            object.remove("seq");
            object.remove("time");
            object.remove("seq0");
            object.remove("time0");
        }
    }

    fn walk(dir: &Path, output: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, output);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                output.push(path);
            }
        }
    }

    #[test]
    fn v4_fixtures_round_trip_structurally() {
        let root = fixture_root();
        let mut files = Vec::new();
        walk(&root, &mut files);
        assert!(!files.is_empty(), "session fixture corpus is missing");
        let mut checked = 0;
        for path in files {
            let input = fs::read_to_string(&path).expect("fixture is readable");
            let header: Value =
                serde_json::from_str(input.lines().next().expect("fixture has a header"))
                    .expect("fixture header is JSON");
            if header.get("version").and_then(Value::as_u64) != Some(4) {
                continue;
            }
            let artifact = SessionArtifact::read_jsonl(&input)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let output = artifact
                .write_jsonl_v4()
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));

            let mut expected: Vec<Value> = input
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).expect("fixture row is JSON"))
                .collect();
            let mut actual: Vec<Value> = output
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).expect("written row is JSON"))
                .collect();
            for row in &mut expected {
                normalize_physical(row);
            }
            for row in &mut actual {
                normalize_physical(row);
            }
            assert_eq!(
                actual,
                expected,
                "{} did not round-trip through V4",
                path.display()
            );
            checked += 1;
        }
        assert!(
            checked >= 200,
            "expected at least 200 V4 fixtures, checked {checked}"
        );
    }

    #[test]
    fn v0_fixtures_migrate_to_expected_v4() {
        assert_version_migrates(0, 5);
    }

    #[test]
    fn v1_fixtures_migrate_to_expected_v4() {
        assert_version_migrates(1, 1);
    }

    #[test]
    fn v2_fixtures_migrate_to_expected_v4() {
        assert_version_migrates(2, 70);
    }

    #[test]
    fn v3_fixtures_migrate_to_expected_v4() {
        assert_version_migrates(3, 100);
    }

    fn assert_version_migrates(version: u64, minimum: usize) {
        let root = fixture_root();
        let expected_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../compat/fixtures/sessions-expected-v4");
        let mut files = Vec::new();
        walk(&root, &mut files);
        let mut checked = 0;
        for path in files {
            let input = fs::read_to_string(&path).expect("fixture is readable");
            let header: Value =
                serde_json::from_str(input.lines().next().expect("fixture has a header"))
                    .expect("fixture header is JSON");
            if header.get("version").and_then(Value::as_u64) != Some(version) {
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .expect("fixture is under the corpus root");
            let expected_path = expected_root
                .join(relative)
                .with_extension("expected.jsonl");
            let expected_text = fs::read_to_string(&expected_path).unwrap_or_else(|error| {
                panic!("{}: missing oracle expectation: {error}", path.display())
            });
            let artifact = SessionArtifact::read_jsonl(&input)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let output = artifact
                .write_jsonl_v4()
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));

            let mut expected: Vec<Value> = expected_text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).expect("expected row is JSON"))
                .collect();
            let mut actual: Vec<Value> = output
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).expect("written row is JSON"))
                .collect();
            for row in &mut expected {
                normalize_physical(row);
            }
            for row in &mut actual {
                normalize_physical(row);
            }
            if actual != expected {
                let mismatch = actual
                    .iter()
                    .zip(expected.iter())
                    .position(|(left, right)| left != right);
                panic!(
                    "{} did not match the V3 oracle at row {:?}\nactual: {}\nexpected: {}",
                    path.display(),
                    mismatch,
                    mismatch
                        .and_then(|index| actual.get(index))
                        .map_or_else(|| "<missing>".to_owned(), ToString::to_string),
                    mismatch
                        .and_then(|index| expected.get(index))
                        .map_or_else(|| "<missing>".to_owned(), ToString::to_string),
                );
            }
            checked += 1;
        }
        assert!(
            checked >= minimum,
            "expected at least {minimum} V{version} fixtures, checked {checked}"
        );
    }

    #[test]
    fn derive_messages_follows_surface_ops() {
        let log = concat!(
            "{\"type\":\"session\",\"version\":4,\"id\":\"s\",\"createdAt\":1,\"isSeeded\":false,\"delegationDepth\":0}\n",
            "{\"type\":\"user/message\",\"seq\":0,\"time\":0,\"data\":{\"role\":\"user\",\"id\":\"m1\",\"content\":[{\"type\":\"text\",\"text\":\"hi\"}],\"source\":{\"kind\":\"user\"}},\"surfaceOp\":\"append\"}\n",
            "{\"type\":\"assistant/message\",\"seq\":1,\"time\":0,\"data\":{\"turn\":1,\"step\":1,\"message\":{\"role\":\"assistant\",\"id\":\"m2\",\"content\":[],\"source\":{\"kind\":\"model\",\"provider\":\"p\",\"model\":\"m\"}},\"stream\":[]},\"surfaceOp\":\"append\"}\n",
            "{\"type\":\"assistant/message\",\"seq\":2,\"time\":0,\"data\":{\"turn\":1,\"step\":1,\"message\":{\"role\":\"assistant\",\"id\":\"m3\",\"content\":[{\"type\":\"text\",\"text\":\"answer\"}],\"source\":{\"kind\":\"model\",\"provider\":\"p\",\"model\":\"m\"}},\"stream\":[]},\"surfaceOp\":\"append\"}\n"
        );
        let artifact = SessionArtifact::read_jsonl(log).expect("log reads");
        let messages = artifact.derive_messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].id().as_str(), "m1");
        assert_eq!(messages[1].id().as_str(), "m3");
    }
}

#[allow(clippy::items_after_test_module)]
fn expand_packed_row(
    row: &Value,
    expected_seq: usize,
    line_number: usize,
) -> Result<Option<Vec<SessionEvent>>, SessionFormatError> {
    let Some(object) = row.as_object() else {
        return Ok(None);
    };
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        return Ok(None);
    };
    if !matches!(
        kind,
        "text-chunks" | "reasoning-chunks" | "tool-call-chunks"
    ) {
        return Ok(None);
    }
    let data = object
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| SessionFormatError::Event {
            row: line_number,
            message: format!("{kind} requires an object data payload"),
        })?;
    let payload_key = if kind == "tool-call-chunks" {
        "args"
    } else {
        "texts"
    };
    let payload = data
        .get(payload_key)
        .and_then(Value::as_array)
        .ok_or_else(|| SessionFormatError::Event {
            row: line_number,
            message: format!("{kind}.data.{payload_key} must be an array"),
        })?;
    if payload.is_empty() {
        return Err(SessionFormatError::Event {
            row: line_number,
            message: format!("{kind}.data.{payload_key} must not be empty"),
        });
    }
    let mut members = Vec::with_capacity(payload.len());
    for member in payload {
        let Some(member) = member.as_str() else {
            return Err(SessionFormatError::Event {
                row: line_number,
                message: format!("{kind}.data.{payload_key} members must be strings"),
            });
        };
        members.push(member.to_owned());
    }
    let gaps =
        data.get("dt")
            .and_then(Value::as_array)
            .ok_or_else(|| SessionFormatError::Event {
                row: line_number,
                message: format!("{kind}.data.dt must be an array"),
            })?;
    if gaps.len() != members.len() - 1 {
        return Err(SessionFormatError::Event {
            row: line_number,
            message: format!("{kind}.data.dt length must match its payload"),
        });
    }
    let mut offsets = Vec::with_capacity(gaps.len());
    for gap in gaps {
        let Some(gap) = gap.as_u64() else {
            return Err(SessionFormatError::Event {
                row: line_number,
                message: format!("{kind}.data.dt members must be non-negative integers"),
            });
        };
        offsets.push(gap);
    }
    let turn =
        data.get("turn")
            .and_then(Value::as_u64)
            .ok_or_else(|| SessionFormatError::Event {
                row: line_number,
                message: format!("{kind}.data.turn must be a non-negative integer"),
            })?;
    let step =
        data.get("step")
            .and_then(Value::as_u64)
            .ok_or_else(|| SessionFormatError::Event {
                row: line_number,
                message: format!("{kind}.data.step must be a non-negative integer"),
            })?;
    let index =
        data.get("index")
            .and_then(Value::as_u64)
            .ok_or_else(|| SessionFormatError::Event {
                row: line_number,
                message: format!("{kind}.data.index must be a non-negative integer"),
            })?;
    let seq0 = object
        .get("seq0")
        .and_then(Value::as_u64)
        .unwrap_or(expected_seq as u64);
    let mut time = object.get("time0").and_then(Value::as_u64).unwrap_or(0);
    let id = data.get("id").and_then(Value::as_str);
    let name = data.get("name").and_then(Value::as_str);

    let mut events = Vec::with_capacity(members.len());
    for (member_index, member) in members.into_iter().enumerate() {
        if member_index > 0 {
            time += offsets[member_index - 1];
        }
        let mut chunk = Map::new();
        match kind {
            "text-chunks" => {
                chunk.insert("type".to_owned(), Value::String("text-delta".to_owned()));
                chunk.insert("index".to_owned(), Value::Number(index.into()));
                chunk.insert("text".to_owned(), Value::String(member));
            }
            "reasoning-chunks" => {
                chunk.insert(
                    "type".to_owned(),
                    Value::String("reasoning-delta".to_owned()),
                );
                chunk.insert("index".to_owned(), Value::Number(index.into()));
                chunk.insert("text".to_owned(), Value::String(member));
            }
            _ => {
                chunk.insert(
                    "type".to_owned(),
                    Value::String("tool-call-delta".to_owned()),
                );
                chunk.insert("index".to_owned(), Value::Number(index.into()));
                if let Some(id) = id {
                    chunk.insert("id".to_owned(), Value::String(id.to_owned()));
                }
                if let Some(name) = name {
                    chunk.insert("name".to_owned(), Value::String(name.to_owned()));
                }
                chunk.insert("argumentsDelta".to_owned(), Value::String(member));
            }
        }
        let mut event_data = Map::new();
        event_data.insert("turn".to_owned(), Value::Number(turn.into()));
        event_data.insert("step".to_owned(), Value::Number(step.into()));
        event_data.insert("chunk".to_owned(), Value::Object(chunk));
        events.push(SessionEvent {
            seq: SessionSeq::new(seq0 + member_index as u64),
            time,
            event_type: "assistant/chunk".to_owned(),
            data: Value::Object(event_data),
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: None,
        });
    }
    Ok(Some(events))
}

impl SessionHeader {
    /// Build a fresh unseeded V4 header.
    #[must_use]
    pub fn new(id: SessionId, created_at: u64) -> Self {
        Self {
            version: u64::from(SESSION_FORMAT_VERSION),
            id,
            created_at,
            cwd: None,
            parent_session: None,
            is_seeded: false,
            seed_length: None,
            origin: None,
            delegation_depth: 0,
            agent_preset: None,
        }
    }
}

/// Mutable in-memory session that assigns contiguous sequence numbers.
#[derive(Clone, Debug)]
pub struct SessionStore {
    artifact: SessionArtifact,
}

impl SessionStore {
    /// Start a new empty session.
    #[must_use]
    pub fn new(header: SessionHeader) -> Self {
        Self {
            artifact: SessionArtifact {
                header,
                inherited_event_count: None,
                events: Vec::new(),
            },
        }
    }

    /// Continue an existing artifact.
    #[must_use]
    pub fn from_artifact(artifact: SessionArtifact) -> Self {
        Self { artifact }
    }

    /// Read-only view.
    #[must_use]
    pub fn artifact(&self) -> &SessionArtifact {
        &self.artifact
    }

    /// Consume the store.
    #[must_use]
    pub fn into_artifact(self) -> SessionArtifact {
        self.artifact
    }

    /// Number of surface replacements in the log.
    ///
    /// The oracle's `surface.contentGeneration` starts at zero and advances on
    /// every replacement; counting `Replace` operations is the same monotonic
    /// signal for the loop's series decisions.
    #[must_use]
    pub fn surface_generation(&self) -> u64 {
        self.artifact
            .events
            .iter()
            .filter(|event| matches!(event.surface_op, Some(SurfaceOp::Replace { .. })))
            .count() as u64
    }

    /// Next sequence number.
    #[must_use]
    pub fn next_seq(&self) -> SessionSeq {
        SessionSeq::new(self.artifact.events.len() as u64)
    }

    /// Append one event, assigning `seq` and a monotonic `time`.
    pub fn append(
        &mut self,
        event_type: impl Into<String>,
        data: Value,
        surface_op: Option<SurfaceOp>,
        source_event_seqs: Vec<u64>,
    ) -> Result<SessionEvent, SessionFormatError> {
        let now = now_millis();
        let time = self
            .artifact
            .events
            .last()
            .map_or(now, |event| event.time.max(now));
        self.append_at(event_type, time, data, surface_op, source_event_seqs)
    }

    /// Append one ignorable event, the shape a plugin record uses.
    ///
    /// An ignorable event is skipped by a reader that does not know its type;
    /// `append` stays non-ignorable.
    pub fn append_ignorable(
        &mut self,
        event_type: impl Into<String>,
        data: Value,
    ) -> Result<SessionEvent, SessionFormatError> {
        let now = now_millis();
        let time = self
            .artifact
            .events
            .last()
            .map_or(now, |event| event.time.max(now));
        self.append_with(event_type.into(), time, data, None, Vec::new(), true)
    }

    /// Append one event with an explicit time.
    pub fn append_at(
        &mut self,
        event_type: impl Into<String>,
        time: u64,
        data: Value,
        surface_op: Option<SurfaceOp>,
        source_event_seqs: Vec<u64>,
    ) -> Result<SessionEvent, SessionFormatError> {
        self.append_with(
            event_type.into(),
            time,
            data,
            surface_op,
            source_event_seqs,
            false,
        )
    }

    fn append_with(
        &mut self,
        event_type: String,
        time: u64,
        data: Value,
        surface_op: Option<SurfaceOp>,
        source_event_seqs: Vec<u64>,
        ignorable: bool,
    ) -> Result<SessionEvent, SessionFormatError> {
        if event_type.is_empty() {
            return Err(SessionFormatError::Malformed(
                "event type must not be empty".to_owned(),
            ));
        }
        if !data.is_object() {
            return Err(SessionFormatError::Malformed(
                "event data must be a JSON object".to_owned(),
            ));
        }
        if !surface_eligible(&event_type) {
            if surface_op.is_some() {
                return Err(SessionFormatError::Malformed(format!(
                    "session event \"{event_type}\" is not surface-eligible and cannot carry surfaceOp"
                )));
            }
            if !source_event_seqs.is_empty() {
                return Err(SessionFormatError::Malformed(format!(
                    "session event \"{event_type}\" is not surface-eligible and cannot carry sourceEventSeqs"
                )));
            }
        }
        if event_type == "assistant/message" && !source_event_seqs.is_empty() {
            return Err(SessionFormatError::Malformed(
                "assistant/message embeds its source stream and cannot carry sourceEventSeqs"
                    .to_owned(),
            ));
        }
        let seq = self.next_seq();
        let seq_value = seq.get();
        let mut seen = std::collections::HashSet::new();
        for source in &source_event_seqs {
            if *source >= seq_value || !seen.insert(*source) {
                return Err(SessionFormatError::Malformed(
                    "sourceEventSeqs must be unique earlier events".to_owned(),
                ));
            }
        }
        if let Some(SurfaceOp::Replace { start, end }) = surface_op {
            if start.get() > end.get() || end.get() >= seq_value {
                return Err(SessionFormatError::Malformed(
                    "surfaceOp replacement must reference earlier events".to_owned(),
                ));
            }
        }
        let event = SessionEvent {
            seq,
            time,
            event_type,
            data,
            ignorable,
            source_event_seqs,
            surface_op,
        };
        self.artifact.events.push(event.clone());
        Ok(event)
    }

    /// Append a user message with an `append` surface operation.
    pub fn append_user_message(
        &mut self,
        id: impl Into<String>,
        content: Vec<Value>,
        source: Value,
    ) -> Result<SessionEvent, SessionFormatError> {
        self.append(
            "user/message",
            serde_json::json!({
                "role": "user",
                "id": id.into(),
                "content": content,
                "source": source,
            }),
            Some(SurfaceOp::Append),
            Vec::new(),
        )
    }

    /// Derive model-visible messages.
    #[must_use]
    pub fn derive_messages(&self) -> Vec<Message> {
        self.artifact.derive_messages()
    }
}

/// Current Unix epoch milliseconds.
#[must_use]
pub fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod store_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_surface_metadata_on_a_log_only_event() {
        let mut store = SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1));
        let user = store
            .append_user_message(
                "m1",
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
            )
            .expect("user");
        let source = store
            .append(
                "tool/call",
                json!({"turn": 1, "step": 1, "callId": "c1", "name": "read", "arguments": "{}"}),
                None,
                vec![user.seq.get()],
            )
            .expect_err("sourceEventSeqs");
        assert!(source.to_string().contains("not surface-eligible"));

        let marker = store
            .append(
                "tool/call",
                json!({"turn": 1, "step": 1, "callId": "c2", "name": "read", "arguments": "{}"}),
                Some(SurfaceOp::Append),
                Vec::new(),
            )
            .expect_err("surfaceOp");
        assert!(marker.to_string().contains("not surface-eligible"));

        let assistant = store
            .append(
                "assistant/message",
                json!({
                    "turn": 1,
                    "step": 1,
                    "message": {
                        "role": "assistant",
                        "id": "m2",
                        "content": [],
                        "source": {"kind": "model", "provider": "p", "model": "m"},
                    },
                    "stream": [],
                }),
                Some(SurfaceOp::Append),
                vec![user.seq.get()],
            )
            .expect_err("assistant source");
        assert!(
            assistant
                .to_string()
                .contains("cannot carry sourceEventSeqs")
        );
    }

    #[test]
    fn appends_and_round_trips() {
        let mut store = SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1));
        store
            .append_user_message(
                "m1",
                vec![json!({"type": "text", "text": "hi"})],
                json!({"kind": "user"}),
            )
            .expect("user");
        store
            .append(
                "assistant/message",
                json!({
                    "turn": 1,
                    "step": 1,
                    "message": {
                        "role": "assistant",
                        "id": "m2",
                        "content": [{"type": "text", "text": "hello"}],
                        "source": {"kind": "model", "provider": "p", "model": "m"},
                    },
                    "stream": [],
                }),
                Some(SurfaceOp::Append),
                Vec::new(),
            )
            .expect("assistant");
        let artifact = store.into_artifact();
        assert_eq!(artifact.events.len(), 2);
        assert_eq!(artifact.events[1].seq.get(), 1);
        assert_eq!(artifact.derive_messages().len(), 2);
        let text = artifact.write_jsonl_v4().expect("write");
        let back = SessionArtifact::read_jsonl(&text).expect("read");
        assert_eq!(back.events.len(), 2);
    }

    #[test]
    fn rejects_bad_references() {
        let mut store = SessionStore::new(SessionHeader::new(SessionId::new("s1"), 1));
        assert!(
            store
                .append(
                    "system/message",
                    json!({}),
                    Some(SurfaceOp::Replace {
                        start: SessionSeq::new(0),
                        end: SessionSeq::new(0),
                    }),
                    Vec::new(),
                )
                .is_err()
        );
        assert!(
            store
                .append("system/message", json!({}), None, vec![0])
                .is_err()
        );
    }
}
