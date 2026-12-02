//! V3 to V4 logical migration.
//!
//! This mirrors the released `session-format-v3-to-v4` stage: producer-owned
//! sources, first-class tool results, namespaced extension content, reference
//! renumbering after interrupted-turn insertion, and opaque event identity.

use crate::{SessionArtifact, SessionEvent, SurfaceOp};
use dsh_types::SessionSeq;
use serde_json::{Map, Value};
use std::collections::HashSet;

const RELEASED_V3_EVENT_TYPES: &[&str] = &[
    "agent-preset/selected",
    "agent/inbox/spliced",
    "approval/asked",
    "approval/decided",
    "approval/policy",
    "assistant/attempt",
    "assistant/message",
    "command/done",
    "command/run",
    "compaction/end",
    "compaction/prune",
    "compaction/start",
    "compaction/summary",
    "deliverables/presented",
    "feedback/message-delete",
    "feedback/message-put",
    "feedback/record",
    "goal/change",
    "hook/invoked",
    "hook/result",
    "image/offload",
    "llm/retry",
    "llm/retry-started",
    "model/selection",
    "permission/preset",
    "plan/mode",
    "request/context",
    "request/header",
    "sandbox/mode",
    "schedule/change",
    "session-log-deepseek/delivery-accepted",
    "session/end-seed",
    "session/title",
    "session/title-llm-request",
    "step/end",
    "step/start",
    "subagent/catalog",
    "subagent/descriptor",
    "subagent/model-selection-policy",
    "system/message",
    "team/member",
    "team/message/delivered",
    "team/message/queued",
    "team/task",
    "todo/write",
    "tool-workflow/agent-end",
    "tool-workflow/agent-start",
    "tool-workflow/run-end",
    "tool-workflow/run-start",
    "tool/call",
    "tool/ptc-dispatch",
    "tool/ptc-dispatch-start",
    "tool/result",
    "turn/end",
    "turn/start",
    "user/message",
    "web/deepseek-search-llm-request",
    "workspace/changes",
];

const RENAMED_PRODUCERS: &[(&str, &str)] = &[
    ("compact", "compact-checkpoint"),
    ("tools-code-mode", "ptc-mode"),
    ("tools-ptc", "ptc-mode"),
    ("dsh-compaction-basic", "compact-basic"),
    ("@deepseek-ai/dsh-system-prompt", "runtime-context"),
];

const SAME_NAME_PRODUCERS: &[&str] = &[
    "agent-instructions",
    "session-reference",
    "team-message",
    "goal",
    "skill-invocation",
    "skill-catalog",
    "coordinator",
    "subagent-report",
    "subagent-settled",
    "webhook",
    "agent-message",
    "model-selection",
    "plan-mode",
    "time-context",
    "tmux-context",
    "user-approval",
    "repeat-tool-reminder",
    "tool-cordis",
    "cordis-host-runner",
    "tool-goal",
    "tool-jobs",
    "hooks-codex",
    "hooks-claude-code",
    "schedule",
    "dsh-session-title-llm",
];

const V3_BLOCK_TYPES: &[&str] = &[
    "text",
    "reasoning",
    "image",
    "file",
    "tool-call",
    "tool-result",
];

struct Stage {
    mapping: Vec<u64>,
    next_seq: u64,
    turn: Option<u64>,
    step_open: bool,
    next_turn_spliced: bool,
    time: u64,
    cut: Option<u64>,
}

impl Stage {
    fn new(artifact: &SessionArtifact) -> Self {
        Self {
            mapping: Vec::new(),
            next_seq: 0,
            turn: None,
            step_open: false,
            next_turn_spliced: false,
            time: artifact.header.created_at,
            cut: if artifact.header.is_seeded {
                None
            } else {
                Some(0)
            },
        }
    }

    fn observe_restart(&mut self, event: &SessionEvent) -> Option<u64> {
        let data = event.data.as_object();
        let interrupted = if event.event_type == "turn/start"
            && self.turn.is_some()
            && !self.step_open
            && self.next_turn_spliced
            && data
                .and_then(|value| value.get("turn"))
                .and_then(Value::as_u64)
                == self.turn.map(|turn| turn + 1)
        {
            self.turn
        } else {
            None
        };
        self.next_turn_spliced = event.event_type == "agent/inbox/spliced"
            && data
                .and_then(|value| value.get("target"))
                .and_then(Value::as_str)
                == Some("next-turn")
            && data
                .and_then(|value| value.get("inserted"))
                .and_then(Value::as_array)
                .is_some_and(|inserted| !inserted.is_empty());
        match event.event_type.as_str() {
            "turn/start" => {
                if let Some(turn) = data
                    .and_then(|value| value.get("turn"))
                    .and_then(Value::as_u64)
                {
                    self.turn = Some(turn);
                }
            }
            "turn/end" => self.turn = None,
            "step/start" => self.step_open = true,
            "step/end" => self.step_open = false,
            _ => {}
        }
        interrupted
    }

    fn target_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }
}

/// Migrate one complete V3 artifact to the current logical representation.
pub fn migrate_v3_to_v4(mut artifact: SessionArtifact) -> Result<SessionArtifact, String> {
    let source_events = std::mem::take(&mut artifact.events);
    let mut stage = Stage::new(&artifact);
    let known: HashSet<&str> = RELEASED_V3_EVENT_TYPES.iter().copied().collect();
    let mut events = Vec::with_capacity(source_events.len());

    for event in source_events {
        if event.seq.get() != stage.mapping.len() as u64 {
            return Err("V3 source events must be dense".to_owned());
        }
        if let Some(interrupted) = stage.observe_restart(&event) {
            let seq = stage.target_seq();
            let mut data = Map::new();
            data.insert("turn".to_owned(), Value::Number(interrupted.into()));
            let mut reason = Map::new();
            reason.insert("kind".to_owned(), Value::String("interrupted".to_owned()));
            data.insert("reason".to_owned(), Value::Object(reason));
            events.push(SessionEvent {
                seq: SessionSeq::new(seq),
                time: event.time,
                event_type: "turn/end".to_owned(),
                data: Value::Object(data),
                ignorable: false,
                source_event_seqs: Vec::new(),
                surface_op: None,
            });
        }

        let target_seq = stage.target_seq();
        stage.time = event.time;
        if event.event_type == "session/end-seed"
            && event
                .data
                .get("inherited")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            if !artifact.header.is_seeded {
                return Err(
                    "unseeded format v3 Session contains an inherited end-seed marker".to_owned(),
                );
            }
            stage.cut = Some(target_seq);
        }

        if event.ignorable && !known.contains(event.event_type.as_str()) {
            stage.mapping.push(target_seq);
            let mut opaque = event;
            opaque.event_type = format!("plugin:{}", opaque.event_type);
            opaque.seq = SessionSeq::new(target_seq);
            events.push(opaque);
            continue;
        }
        if !known.contains(event.event_type.as_str()) {
            return Err(format!(
                "format v3 contains unknown event type {:?} at seq {}",
                event.event_type, event.seq
            ));
        }

        let mut remapped = remap_references(&event, target_seq, &stage.mapping)?;
        stage.mapping.push(target_seq);
        remapped = map_event_messages(remapped, &mut |message| rewrite_message_source(message));
        remapped = lift_tool_result(remapped)?;
        remapped = migrate_event_content(remapped)?;
        events.push(remapped);
    }

    artifact.events = events;
    artifact.header.version = 4;
    artifact.inherited_event_count = stage.cut;
    Ok(artifact)
}

fn remap_references(
    event: &SessionEvent,
    seq: u64,
    mapping: &[u64],
) -> Result<SessionEvent, String> {
    if seq == event.seq.get() {
        return Ok(event.clone());
    }
    let reference = |value: Option<&Value>| -> Result<u64, String> {
        let source = value
            .and_then(Value::as_u64)
            .ok_or_else(|| "V3 source event reference must be a non-negative integer".to_owned())?;
        if source >= event.seq.get() {
            return Err("V3 reference must name an earlier source event".to_owned());
        }
        mapping
            .get(source as usize)
            .copied()
            .ok_or_else(|| "V3 reference must name an earlier source event".to_owned())
    };
    let references = |value: Option<&Value>| -> Result<Vec<u64>, String> {
        value
            .and_then(Value::as_array)
            .ok_or_else(|| "V3 event references must be an array".to_owned())?
            .iter()
            .map(|item| reference(Some(item)))
            .collect()
    };

    let mut data = event.data.clone();
    if let Some(object) = data.as_object_mut() {
        match event.event_type.as_str() {
            "command/done" => {
                if let Some(value) = object.get("sourceEventSeq").cloned() {
                    object.insert(
                        "sourceEventSeq".to_owned(),
                        Value::Number(reference(Some(&value))?.into()),
                    );
                }
            }
            "compaction/summary" | "compaction/prune" => {
                if let Some(range) = object
                    .get_mut("shadowedRange")
                    .and_then(Value::as_object_mut)
                {
                    let start = range.get("start").cloned();
                    let end = range.get("end").cloned();
                    range.insert(
                        "start".to_owned(),
                        Value::Number(reference(start.as_ref())?.into()),
                    );
                    range.insert(
                        "end".to_owned(),
                        Value::Number(reference(end.as_ref())?.into()),
                    );
                }
                let seqs = references(object.get("shadowedSeqs"))?;
                object.insert("shadowedSeqs".to_owned(), seqs_to_value(&seqs));
            }
            "session/title" | "session/title-llm-request" => {
                let seqs = references(object.get("messageSeqs"))?;
                object.insert("messageSeqs".to_owned(), seqs_to_value(&seqs));
            }
            "image/offload" => {
                if let Some(targets) = object.get_mut("targets").and_then(Value::as_array_mut) {
                    for target in targets {
                        if let Some(target) = target.as_object_mut() {
                            let value = target.get("seq").cloned();
                            target.insert(
                                "seq".to_owned(),
                                Value::Number(reference(value.as_ref())?.into()),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut surface_op = event.surface_op;
    if let Some(SurfaceOp::Replace { start, end }) = surface_op {
        surface_op = Some(SurfaceOp::Replace {
            start: SessionSeq::new(reference(Some(&Value::Number(start.get().into())))?),
            end: SessionSeq::new(reference(Some(&Value::Number(end.get().into())))?),
        });
    }
    let source_event_seqs = if event.source_event_seqs.is_empty() {
        Vec::new()
    } else {
        event
            .source_event_seqs
            .iter()
            .map(|value| reference(Some(&Value::Number((*value).into()))))
            .collect::<Result<Vec<_>, _>>()?
    };
    Ok(SessionEvent {
        seq: SessionSeq::new(seq),
        time: event.time,
        event_type: event.event_type.clone(),
        data,
        ignorable: event.ignorable,
        source_event_seqs,
        surface_op,
    })
}

fn seqs_to_value(seqs: &[u64]) -> Value {
    Value::Array(
        seqs.iter()
            .map(|seq| Value::Number((*seq).into()))
            .collect(),
    )
}

fn map_event_messages<F>(mut event: SessionEvent, transform: &mut F) -> SessionEvent
where
    F: FnMut(&mut Value),
{
    let Some(data) = event.data.as_object_mut() else {
        return event;
    };
    match event.event_type.as_str() {
        "user/message" => transform(&mut event.data),
        "developer/message" | "system/message" | "assistant/message" | "tool/result" => {
            if let Some(message) = data.get_mut("message") {
                transform(message);
            }
        }
        "agent/inbox/spliced" => {
            if let Some(inserted) = data.get_mut("inserted").and_then(Value::as_array_mut) {
                for message in inserted {
                    transform(message);
                }
            }
        }
        "session/title-llm-request" => {
            if let Some(messages) = data.get_mut("messages").and_then(Value::as_array_mut) {
                for message in messages {
                    transform(message);
                }
            }
        }
        _ => {}
    }
    event
}

fn rewrite_message_source(message: &mut Value) {
    let Some(object) = message.as_object_mut() else {
        return;
    };
    let role = object.get("role").cloned();
    let Some(source) = object.get_mut("source").and_then(Value::as_object_mut) else {
        return;
    };
    rewrite_plugin_source(source, role.as_ref());
}

fn rewrite_plugin_source(source: &mut Map<String, Value>, role: Option<&Value>) {
    if source.get("kind").and_then(Value::as_str) != Some("plugin") {
        return;
    }
    let Some(plugin) = source
        .get("plugin")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return;
    };
    let role = role.and_then(Value::as_str);
    let kind = if plugin == "@deepseek-ai/dsh-system-prompt" && role == Some("system") {
        "system-prompt".to_owned()
    } else if let Some((_, renamed)) = RENAMED_PRODUCERS.iter().find(|(name, _)| *name == plugin) {
        (*renamed).to_owned()
    } else if SAME_NAME_PRODUCERS.contains(&plugin.as_str()) {
        plugin.clone()
    } else {
        format!("plugin:{plugin}")
    };
    let entries: Vec<(String, Value)> = source
        .iter()
        .filter(|(key, _)| key.as_str() != "plugin")
        .map(|(key, value)| {
            (
                key.clone(),
                if key == "kind" {
                    Value::String(kind.clone())
                } else {
                    value.clone()
                },
            )
        })
        .collect();
    source.clear();
    for (key, value) in entries {
        source.insert(key, value);
    }
}

fn lift_tool_result(mut event: SessionEvent) -> Result<SessionEvent, String> {
    if event.event_type != "tool/result" {
        return Ok(event);
    }
    let Some(data) = event.data.as_object() else {
        return Ok(event);
    };
    let Some(message) = data.get("message").and_then(Value::as_object) else {
        return Ok(event);
    };
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return Ok(event);
    }
    let source = message.get("source").and_then(Value::as_object);
    let call_id = source
        .and_then(|source| source.get("callId"))
        .and_then(Value::as_str);
    let content = message.get("content").and_then(Value::as_array);
    let block = content.and_then(|content| {
        if content.len() == 1 {
            content[0].as_object()
        } else {
            None
        }
    });
    let id = message.get("id").and_then(Value::as_str);
    if id.is_none()
        || source
            .and_then(|source| source.get("kind"))
            .and_then(Value::as_str)
            != Some("tool")
        || call_id.is_none()
        || block
            .and_then(|block| block.get("type"))
            .and_then(Value::as_str)
            != Some("tool-result")
        || block
            .and_then(|block| block.get("toolCallId"))
            .and_then(Value::as_str)
            != call_id
    {
        return Err(format!(
            "format v3 tool/result at seq {} requires exactly one tool-result wrapper matching its tool source",
            event.seq
        ));
    }
    let wrapper = block.expect("checked above");
    let is_error = wrapper.get("isError");
    if is_error.is_some_and(|value| !value.is_boolean()) {
        return Err(format!(
            "format v3 tool/result at seq {} isError must be boolean",
            event.seq
        ));
    }
    let result_content = wrapper
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!(
                "format v3 tool/result at seq {} content must be an array",
                event.seq
            )
        })?;
    if result_content
        .iter()
        .any(|block| block.get("type").and_then(Value::as_str) == Some("tool-result"))
    {
        return Err(format!(
            "format v3 tool/result at seq {} contains a nested tool-result",
            event.seq
        ));
    }
    let mut target = Map::new();
    target.insert("role".to_owned(), Value::String("tool".to_owned()));
    target.insert(
        "source".to_owned(),
        Value::Object(source.cloned().unwrap_or_default()),
    );
    target.insert(
        "toolCallId".to_owned(),
        Value::String(call_id.unwrap_or_default().to_owned()),
    );
    target.insert("content".to_owned(), Value::Array(result_content.clone()));
    if let Some(is_error) = is_error {
        target.insert("isError".to_owned(), is_error.clone());
    }
    target.insert(
        "id".to_owned(),
        Value::String(id.unwrap_or_default().to_owned()),
    );
    for (key, value) in message {
        if !["id", "role", "source", "content"].contains(&key.as_str()) {
            target.insert(format!("plugin:message:{key}"), value.clone());
        }
    }
    for (key, value) in wrapper {
        if !["type", "toolCallId", "content", "isError"].contains(&key.as_str()) {
            target.insert(format!("plugin:result:{key}"), value.clone());
        }
    }
    let mut event_data = data.clone();
    event_data.insert("message".to_owned(), Value::Object(target));
    event.data = Value::Object(event_data);
    Ok(event)
}

fn migrate_event_content(mut event: SessionEvent) -> Result<SessionEvent, String> {
    event = map_event_messages(event, &mut |message| migrate_message_content(message));
    let Some(data) = event.data.as_object().cloned() else {
        return Ok(event);
    };
    let mut data = data;
    match event.event_type.as_str() {
        "compaction/summary" => {
            migrate_data_content(&mut data, "summary");
            migrate_data_content(&mut data, "rawOutput");
        }
        "tool/ptc-dispatch" => migrate_data_content(&mut data, "content"),
        "team/message/queued" => {
            if let Some(message) = data.get_mut("message") {
                migrate_message_content(message);
            }
        }
        _ => {}
    }
    event.data = Value::Object(data);
    Ok(event)
}

fn migrate_data_content(data: &mut Map<String, Value>, key: &str) {
    if let Some(content) = data.get_mut(key) {
        migrate_content_array(content);
    }
}

fn migrate_message_content(message: &mut Value) {
    if let Some(object) = message.as_object_mut() {
        if let Some(content) = object.get_mut("content") {
            migrate_content_array(content);
        }
    }
}

fn migrate_content_array(content: &mut Value) {
    let Some(blocks) = content.as_array_mut() else {
        return;
    };
    for block in blocks {
        if let Some(object) = block.as_object_mut() {
            if let Some(block_type) = object.get("type").and_then(Value::as_str) {
                if !V3_BLOCK_TYPES.contains(&block_type) {
                    object.insert(
                        "type".to_owned(),
                        Value::String(format!("plugin:{block_type}")),
                    );
                }
            }
        }
    }
}

struct V2Stage {
    header_id: String,
    mapping: Vec<u64>,
    target_seq: u64,
    cut: Option<u64>,
    step: Option<(u64, u64)>,
    head: Option<u64>,
    prompt: String,
    original_ids: HashSet<String>,
    generated_ids: HashSet<String>,
    events: Vec<SessionEvent>,
}

impl V2Stage {
    fn new(artifact: &SessionArtifact, source_events: &[SessionEvent]) -> Self {
        let mut original_ids = HashSet::new();
        for event in source_events {
            collect_message_ids(event, &mut original_ids);
        }
        Self {
            header_id: artifact.header.id.to_string(),
            mapping: Vec::new(),
            target_seq: 0,
            cut: if artifact.header.is_seeded {
                None
            } else {
                Some(0)
            },
            step: None,
            head: None,
            prompt: String::new(),
            original_ids,
            generated_ids: HashSet::new(),
            events: Vec::new(),
        }
    }

    fn emit_system(&mut self, prompt: &str, anchor: &SessionEvent) -> Result<(), String> {
        let Some((turn, step)) = self.step else {
            return Err("format v2 changed request prompt outside an open step cannot retain source chronology".to_owned());
        };
        use sha2::{Digest, Sha256};
        let identity = serde_json::to_string(&serde_json::json!([
            "session-format-v2-to-v3",
            self.header_id,
            anchor.seq.get(),
            anchor.event_type
        ]))
        .map_err(|error| error.to_string())?;
        let digest = Sha256::digest(identity.as_bytes());
        let mut id = String::from("v2-to-v3-system-");
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(id, "{byte:02x}");
        }
        if self.original_ids.contains(&id) || self.generated_ids.contains(&id) {
            return Err(
                "generated system message id collides with an existing message id".to_owned(),
            );
        }
        self.generated_ids.insert(id.clone());
        let seq = self.target_seq;
        self.target_seq += 1;
        let mut message = Map::new();
        message.insert("id".to_owned(), Value::String(id));
        message.insert("role".to_owned(), Value::String("system".to_owned()));
        let mut source = Map::new();
        source.insert("kind".to_owned(), Value::String("plugin".to_owned()));
        source.insert(
            "plugin".to_owned(),
            Value::String("@deepseek-ai/dsh-system-prompt".to_owned()),
        );
        message.insert("source".to_owned(), Value::Object(source));
        message.insert(
            "content".to_owned(),
            if prompt.is_empty() {
                Value::Array(Vec::new())
            } else {
                let mut block = Map::new();
                block.insert("type".to_owned(), Value::String("text".to_owned()));
                block.insert("text".to_owned(), Value::String(prompt.to_owned()));
                Value::Array(vec![Value::Object(block)])
            },
        );
        let mut data = Map::new();
        data.insert("turn".to_owned(), Value::Number(turn.into()));
        data.insert("step".to_owned(), Value::Number(step.into()));
        data.insert("message".to_owned(), Value::Object(message));
        let (surface_op, source_event_seqs) = match self.head {
            None => (Some(SurfaceOp::Append), Vec::new()),
            Some(head) => (
                Some(SurfaceOp::Replace {
                    start: SessionSeq::new(head),
                    end: SessionSeq::new(head),
                }),
                vec![head],
            ),
        };
        self.events.push(SessionEvent {
            seq: SessionSeq::new(seq),
            time: anchor.time,
            event_type: "system/message".to_owned(),
            data: Value::Object(data),
            ignorable: false,
            source_event_seqs,
            surface_op,
        });
        self.head = Some(seq);
        self.prompt = prompt.to_owned();
        Ok(())
    }

    fn run(
        mut self,
        source_events: Vec<SessionEvent>,
    ) -> Result<(Vec<SessionEvent>, Option<u64>), String> {
        for event in source_events {
            if event.seq.get() != self.mapping.len() as u64 {
                return Err("format v2 source events must be dense".to_owned());
            }
            let mut source = event.clone();
            if event.event_type == "request/header" {
                if let Some(data) = source.data.as_object_mut() {
                    if let Some(header) = data.get_mut("header").and_then(Value::as_object_mut) {
                        let prompt = header
                            .remove("system")
                            .and_then(|value| value.as_str().map(str::to_owned))
                            .unwrap_or_default();
                        if prompt != self.prompt {
                            self.emit_system(&prompt, &event)?;
                        }
                    }
                }
            }
            let is_surface = matches!(
                event.event_type.as_str(),
                "system/message" | "user/message" | "assistant/message" | "tool/result"
            );
            if is_surface && self.head.is_none() {
                return Err("format v2 surface before first step cannot acquire a system head without changing chronology".to_owned());
            }
            if event.event_type == "session/end-seed"
                && event
                    .data
                    .get("inherited")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                self.cut = Some(self.target_seq);
            }
            let target = remap_references(&source, self.target_seq, &self.mapping)?;
            let target_seq = self.target_seq;
            self.mapping.push(target_seq);
            self.target_seq += 1;
            let renamed = rename_ptc(target);
            let canonical = canonicalize_v3(renamed)?;
            self.events.push(canonical);
            if event.event_type == "step/start" {
                let data = event.data.as_object();
                let turn = data
                    .and_then(|value| value.get("turn"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let step = data
                    .and_then(|value| value.get("step"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                self.step = Some((turn, step));
                if self.head.is_none() {
                    self.emit_system("", &event)?;
                }
            } else if event.event_type == "step/end" || event.event_type == "turn/end" {
                self.step = None;
            }
        }
        Ok((self.events, self.cut))
    }
}

fn collect_message_ids(event: &SessionEvent, ids: &mut HashSet<String>) {
    let Some(data) = event.data.as_object() else {
        return;
    };
    let messages: Vec<&Value> = match event.event_type.as_str() {
        "user/message" => vec![&event.data],
        "system/message" | "developer/message" | "assistant/message" | "tool/result" => {
            data.get("message").into_iter().collect()
        }
        "agent/inbox/spliced" => data
            .get("inserted")
            .and_then(Value::as_array)
            .map(|items| items.iter().collect())
            .unwrap_or_default(),
        "session/title-llm-request" => data
            .get("messages")
            .and_then(Value::as_array)
            .map(|items| items.iter().collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    for message in messages {
        if let Some(id) = message.get("id").and_then(Value::as_str) {
            ids.insert(id.to_owned());
        }
    }
}

pub fn migrate_v2_to_v3(mut artifact: SessionArtifact) -> Result<SessionArtifact, String> {
    if artifact.header.agent_preset.as_deref() == Some("code") {
        artifact.header.agent_preset = Some("ptc".to_owned());
    }
    let source_events = std::mem::take(&mut artifact.events);
    let stage = V2Stage::new(&artifact, &source_events);
    let (events, cut) = stage.run(source_events)?;
    artifact.events = events;
    artifact.header.version = 3;
    artifact.inherited_event_count = cut;
    Ok(artifact)
}

fn rename_ptc(mut event: SessionEvent) -> SessionEvent {
    match event.event_type.as_str() {
        "agent-preset/selected" => {
            if let Some(data) = event.data.as_object_mut() {
                if data.get("agentPreset").and_then(Value::as_str) == Some("code") {
                    data.insert("agentPreset".to_owned(), Value::String("ptc".to_owned()));
                }
            }
        }
        "tool/code-dispatch-start" => event.event_type = "tool/ptc-dispatch-start".to_owned(),
        "tool/code-dispatch" => event.event_type = "tool/ptc-dispatch".to_owned(),
        "user/message" => rename_tools_code_mode_source(&mut event.data),
        "agent/inbox/spliced" | "session/title-llm-request" => {
            let key = if event.event_type == "agent/inbox/spliced" {
                "inserted"
            } else {
                "messages"
            };
            if let Some(messages) = event
                .data
                .as_object_mut()
                .and_then(|data| data.get_mut(key))
                .and_then(Value::as_array_mut)
            {
                for message in messages {
                    rename_tools_code_mode_source(message);
                }
            }
        }
        _ => {}
    }
    event
}

fn rename_tools_code_mode_source(message: &mut Value) {
    let Some(source) = message
        .as_object_mut()
        .and_then(|message| message.get_mut("source"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if source.get("kind").and_then(Value::as_str) == Some("plugin")
        && source.get("plugin").and_then(Value::as_str) == Some("tools-code-mode")
    {
        source.insert("plugin".to_owned(), Value::String("tools-ptc".to_owned()));
    }
}

fn canonicalize_v3(mut event: SessionEvent) -> Result<SessionEvent, String> {
    if event.event_type == "request/header" {
        if let Some(data) = event.data.as_object_mut() {
            if let Some(header) = data.get_mut("header").and_then(Value::as_object_mut) {
                if header
                    .get("tools")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty)
                {
                    header.remove("tools");
                }
                if header
                    .get("adapterDefaults")
                    .and_then(Value::as_object)
                    .is_some_and(Map::is_empty)
                {
                    header.remove("adapterDefaults");
                }
            }
        }
    }
    Ok(event)
}

pub fn migrate_v0_to_v1(mut artifact: SessionArtifact) -> Result<SessionArtifact, String> {
    let session_id = artifact.header.id.to_string();
    let mut compaction_id: Option<String> = None;
    for event in &mut artifact.events {
        match event.event_type.as_str() {
            "compact/start" => event.event_type = "compaction/start".to_owned(),
            "compact/summary" => event.event_type = "compaction/summary".to_owned(),
            "compact/end" => event.event_type = "compaction/end".to_owned(),
            "compact/prune" => event.event_type = "compaction/prune".to_owned(),
            _ => {}
        }
        if event.event_type == "session/end-seed" {
            compaction_id = None;
            continue;
        }
        if event.event_type == "llm/retry" {
            if let Some(data) = event.data.as_object_mut() {
                if !data.contains_key("retryId") {
                    let id = format!("legacy-retry:{session_id}:{}", event.seq);
                    data.insert("retryId".to_owned(), Value::String(id));
                }
            }
            continue;
        }
        if event.event_type == "compaction/start" {
            if let Some(data) = event.data.as_object_mut() {
                if !data.contains_key("compactionId") {
                    let id = format!("legacy-compaction:{session_id}:{}", event.seq);
                    data.insert("compactionId".to_owned(), Value::String(id.clone()));
                    compaction_id = Some(id);
                } else if let Some(existing) = data.get("compactionId").and_then(Value::as_str) {
                    compaction_id = Some(existing.to_owned());
                }
            }
            continue;
        }
        if event.event_type == "compaction/summary" || event.event_type == "compaction/end" {
            if let Some(id) = &compaction_id {
                if let Some(data) = event.data.as_object_mut() {
                    data.entry("compactionId".to_owned())
                        .or_insert_with(|| Value::String(id.clone()));
                }
            }
            if event.event_type == "compaction/end" {
                compaction_id = None;
            }
            continue;
        }
        if event.event_type == "user/message" {
            if let Some(source) = event
                .data
                .as_object_mut()
                .and_then(|data| data.get_mut("source"))
                .and_then(Value::as_object_mut)
            {
                if source.get("kind").and_then(Value::as_str) == Some("plugin")
                    && source.get("plugin").and_then(Value::as_str) == Some("compact")
                    && !source.contains_key("compactionId")
                {
                    if let Some(id) = &compaction_id {
                        source.insert("compactionId".to_owned(), Value::String(id.clone()));
                    }
                }
            }
        }
    }
    artifact.header.version = 1;
    Ok(artifact)
}

pub fn migrate_v1_to_v2(mut artifact: SessionArtifact) -> Result<SessionArtifact, String> {
    let source_events = std::mem::take(&mut artifact.events);
    let mut mapping: Vec<u64> = Vec::new();
    let mut target_seq: u64 = 0;
    let mut cut = if artifact.header.is_seeded {
        None
    } else {
        Some(0)
    };
    let mut chunks: Vec<SessionEvent> = Vec::new();
    let mut events = Vec::new();
    for event in source_events {
        if event.seq.get() != mapping.len() as u64 {
            return Err("format v1 source events must be dense".to_owned());
        }
        if event.event_type == "assistant/chunk" {
            mapping.push(u64::MAX);
            chunks.push(event);
            continue;
        }
        if event.event_type == "assistant/message" && !chunks.is_empty() {
            let target = target_seq;
            for chunk in &chunks {
                mapping[chunk.seq.get() as usize] = target;
            }
            let mut message = event.clone();
            let stream = build_stream(&chunks)?;
            if let Some(data) = message.data.as_object_mut() {
                data.insert("stream".to_owned(), Value::Array(stream));
            }
            message.source_event_seqs.clear();
            message.seq = SessionSeq::new(target);
            events.push(message);
            mapping.push(target);
            target_seq += 1;
            chunks.clear();
            continue;
        }
        let closes = matches!(
            event.event_type.as_str(),
            "step/end" | "turn/end" | "llm/retry" | "llm/retry-started"
        );
        if closes && !chunks.is_empty() {
            let target = target_seq;
            for chunk in &chunks {
                mapping[chunk.seq.get() as usize] = target;
            }
            let first = chunks.first().expect("non-empty");
            let data = first.data.as_object().cloned().unwrap_or_default();
            let turn = data.get("turn").and_then(Value::as_u64).unwrap_or(0);
            let step = data.get("step").and_then(Value::as_u64).unwrap_or(0);
            let mut attempt = Map::new();
            attempt.insert("turn".to_owned(), Value::Number(turn.into()));
            attempt.insert("step".to_owned(), Value::Number(step.into()));
            attempt.insert("stream".to_owned(), Value::Array(build_stream(&chunks)?));
            events.push(SessionEvent {
                seq: SessionSeq::new(target),
                time: first.time,
                event_type: "assistant/attempt".to_owned(),
                data: Value::Object(attempt),
                ignorable: false,
                source_event_seqs: Vec::new(),
                surface_op: None,
            });
            target_seq += 1;
            chunks.clear();
        }
        let remapped = remap_references(&event, target_seq, &mapping)?;
        if event.event_type == "session/end-seed"
            && event
                .data
                .get("inherited")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            cut = Some(target_seq);
        }
        mapping.push(target_seq);
        target_seq += 1;
        events.push(remapped);
    }
    if !chunks.is_empty() {
        let target = target_seq;
        for chunk in &chunks {
            mapping[chunk.seq.get() as usize] = target;
        }
        let first = chunks.first().expect("non-empty");
        let data = first.data.as_object().cloned().unwrap_or_default();
        let turn = data.get("turn").and_then(Value::as_u64).unwrap_or(0);
        let step = data.get("step").and_then(Value::as_u64).unwrap_or(0);
        let mut attempt = Map::new();
        attempt.insert("turn".to_owned(), Value::Number(turn.into()));
        attempt.insert("step".to_owned(), Value::Number(step.into()));
        attempt.insert("stream".to_owned(), Value::Array(build_stream(&chunks)?));
        events.push(SessionEvent {
            seq: SessionSeq::new(target),
            time: first.time,
            event_type: "assistant/attempt".to_owned(),
            data: Value::Object(attempt),
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: None,
        });
    }
    artifact.events = events;
    artifact.header.version = 2;
    artifact.inherited_event_count = cut;
    Ok(artifact)
}

fn build_stream(chunks: &[SessionEvent]) -> Result<Vec<Value>, String> {
    let mut stream = Vec::new();
    let mut index = 0;
    while index < chunks.len() {
        let chunk = &chunks[index];
        let data = chunk
            .data
            .as_object()
            .ok_or_else(|| "assistant/chunk data must be an object".to_owned())?;
        let body = data
            .get("chunk")
            .and_then(Value::as_object)
            .ok_or_else(|| "assistant/chunk chunk must be an object".to_owned())?;
        let kind = body.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "text-delta" || kind == "reasoning-delta" || kind == "tool-call-delta" {
            let block_index = body.get("index").and_then(Value::as_u64).unwrap_or(0);
            let id = body.get("id").and_then(Value::as_str);
            let name = body.get("name").and_then(Value::as_str);
            let record_type = match kind {
                "text-delta" => "text-chunks",
                "reasoning-delta" => "reasoning-chunks",
                _ => "tool-call-chunks",
            };
            let mut times = Vec::new();
            let mut payload = Vec::new();
            let mut first_time = chunk.time;
            let mut last_time = chunk.time;
            while index < chunks.len() {
                let current = &chunks[index];
                let current_data = current
                    .data
                    .as_object()
                    .ok_or_else(|| "assistant/chunk data must be an object".to_owned())?;
                let current_body = current_data
                    .get("chunk")
                    .and_then(Value::as_object)
                    .ok_or_else(|| "assistant/chunk chunk must be an object".to_owned())?;
                if current_body.get("type").and_then(Value::as_str) != Some(kind)
                    || current_body.get("index").and_then(Value::as_u64) != Some(block_index)
                    || current_body.get("id").and_then(Value::as_str) != id
                    || current_body.get("name").and_then(Value::as_str) != name
                {
                    break;
                }
                if !payload.is_empty() {
                    let gap = current.time.saturating_sub(last_time);
                    times.push(gap);
                } else {
                    first_time = current.time;
                }
                last_time = current.time;
                let member = match kind {
                    "tool-call-delta" => current_body.get("argumentsDelta"),
                    _ => current_body.get("text"),
                }
                .and_then(Value::as_str)
                .unwrap_or("");
                payload.push(Value::String(member.to_owned()));
                index += 1;
            }
            let mut record = Map::new();
            record.insert("type".to_owned(), Value::String(record_type.to_owned()));
            record.insert("time0".to_owned(), Value::Number(first_time.into()));
            record.insert("index".to_owned(), Value::Number(block_index.into()));
            record.insert(
                "dt".to_owned(),
                Value::Array(
                    times
                        .into_iter()
                        .map(|gap| Value::Number(gap.into()))
                        .collect(),
                ),
            );
            if kind == "tool-call-delta" {
                if let Some(id) = id {
                    record.insert("id".to_owned(), Value::String(id.to_owned()));
                }
                if let Some(name) = name {
                    record.insert("name".to_owned(), Value::String(name.to_owned()));
                }
                record.insert("args".to_owned(), Value::Array(payload));
            } else {
                record.insert("texts".to_owned(), Value::Array(payload));
            }
            stream.push(Value::Object(record));
            continue;
        }
        let mut record = Map::new();
        record.insert("type".to_owned(), Value::String("chunk".to_owned()));
        record.insert("time".to_owned(), Value::Number(chunk.time.into()));
        record.insert("chunk".to_owned(), Value::Object(body.clone()));
        stream.push(Value::Object(record));
        index += 1;
    }
    Ok(stream)
}
