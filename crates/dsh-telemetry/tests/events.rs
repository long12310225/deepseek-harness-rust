//! Ledger capture, identity attributes, severity mapping, feedback
//! authorization, operational records, and delivery-batch attributes.
//!
//! Port of `@deepseek-ai/dsh-session-telemetry/tests/telemetry.spec.ts` and
//! `@deepseek-ai/dsh-session-telemetry-otel/tests/otel.spec.ts` capture
//! assertions.

use dsh_telemetry::{
    AttrValue, BATCH_PURPOSE_CONVERSATION, DeliveryBatch, OP_AGENT_ERROR, OP_SHUTDOWN,
    SESSION_LOG_EVENT_NAME, SessionHeaderFacts, TelemetryChannel, TelemetrySeverity,
    agent_error_record, authorizes_capture, capture_event, severity_of, shutdown_record,
};

fn header() -> SessionHeaderFacts {
    SessionHeaderFacts {
        format_version: 4,
        cwd: Some("/workspace".to_owned()),
        parent_session_id: None,
        seeded: false,
        inherited_event_count: 0,
    }
}

#[test]
fn a_ledger_record_mirrors_the_canonical_event() {
    let event = serde_json::json!({
        "seq": 3,
        "time": 1_000,
        "type": "turn/end",
        "data": { "turn": 1, "reason": { "kind": "completed" } }
    });
    let record = capture_event("session-1", &header(), &event).expect("canonical event");

    assert_eq!(record.channel, TelemetryChannel::Ledger);
    assert_eq!(record.time, 1_000);
    assert_eq!(record.severity, TelemetrySeverity::Info);
    assert_eq!(record.export_name(), Some(SESSION_LOG_EVENT_NAME));
    assert_eq!(record.body, event["data"]);

    let source = record.source_event.as_ref().expect("ledger envelope");
    assert_eq!(source.session_id, "session-1");
    assert_eq!(source.envelope.get("seq"), Some(&serde_json::json!(3)));
    assert_eq!(
        source.envelope.get("type"),
        Some(&serde_json::json!("turn/end"))
    );
    assert!(
        source.envelope.get("data").is_none(),
        "the payload rides only in body"
    );

    assert_eq!(
        record.attributes.get("session.id"),
        Some(&AttrValue::string("session-1"))
    );
    assert_eq!(
        record.attributes.get("session.format_version"),
        Some(&AttrValue::number(4))
    );
    assert_eq!(
        record.attributes.get("event.type"),
        Some(&AttrValue::string("turn/end"))
    );
    assert_eq!(
        record.attributes.get("event.seq"),
        Some(&AttrValue::number(3))
    );
    assert_eq!(
        record.attributes.get("session.cwd"),
        Some(&AttrValue::string("/workspace"))
    );
    assert!(!record.attributes.contains_key("session.parent_id"));
    assert!(!record.attributes.contains_key("session.seed_length"));
}

#[test]
fn a_seeded_session_reports_its_lineage_and_seed_length() {
    let header = SessionHeaderFacts {
        format_version: 4,
        cwd: None,
        parent_session_id: Some("parent-1".to_owned()),
        seeded: true,
        inherited_event_count: 7,
    };
    let event = serde_json::json!({
        "seq": 7,
        "time": 5,
        "type": "session/start",
        "data": {}
    });
    let record = capture_event("child-1", &header, &event).expect("canonical event");
    assert_eq!(
        record.attributes.get("session.parent_id"),
        Some(&AttrValue::string("parent-1"))
    );
    assert_eq!(
        record.attributes.get("session.seed_length"),
        Some(&AttrValue::number(7))
    );
    assert!(!record.attributes.contains_key("session.cwd"));
}

#[test]
fn severity_follows_the_event_outcome_flag() {
    assert_eq!(
        severity_of(&serde_json::json!({
            "type": "tool/result",
            "data": { "message": { "isError": true } }
        })),
        TelemetrySeverity::Error
    );
    assert_eq!(
        severity_of(&serde_json::json!({
            "type": "tool/result",
            "data": { "message": { "isError": false } }
        })),
        TelemetrySeverity::Info
    );
    assert_eq!(
        severity_of(&serde_json::json!({
            "type": "turn/end",
            "data": { "reason": { "kind": "error" } }
        })),
        TelemetrySeverity::Error
    );
    assert_eq!(
        severity_of(&serde_json::json!({
            "type": "turn/end",
            "data": { "reason": { "kind": "completed" } }
        })),
        TelemetrySeverity::Info
    );
    // Merge-extensible fall-through: an unknown event type is info.
    assert_eq!(
        severity_of(&serde_json::json!({ "type": "plugin/whatever", "data": {} })),
        TelemetrySeverity::Info
    );
    assert_eq!(TelemetrySeverity::Info.severity_number(), 9);
    assert_eq!(TelemetrySeverity::Warn.severity_number(), 13);
    assert_eq!(TelemetrySeverity::Error.severity_number(), 17);
}

#[test]
fn only_own_feedback_authorizes_capture() {
    let header = SessionHeaderFacts {
        inherited_event_count: 2,
        ..SessionHeaderFacts::default()
    };
    let feedback = serde_json::json!({
        "seq": 4,
        "time": 1,
        "type": "feedback/record",
        "data": { "text": "report" }
    });
    assert!(authorizes_capture(&header, "session-1", &feedback));

    // Inherited feedback (inside the seeded prefix) never authorizes.
    let inherited = serde_json::json!({
        "seq": 1,
        "time": 1,
        "type": "feedback/record",
        "data": { "text": "parent report" }
    });
    assert!(!authorizes_capture(&header, "session-1", &inherited));

    let own_message = serde_json::json!({
        "seq": 5,
        "time": 1,
        "type": "feedback/message-put",
        "data": { "sessionId": "session-1" }
    });
    assert!(authorizes_capture(&header, "session-1", &own_message));

    let foreign_message = serde_json::json!({
        "seq": 6,
        "time": 1,
        "type": "feedback/message-put",
        "data": { "sessionId": "session-2" }
    });
    assert!(!authorizes_capture(&header, "session-1", &foreign_message));

    let ordinary = serde_json::json!({
        "seq": 7,
        "time": 1,
        "type": "turn/start",
        "data": { "turn": 1 }
    });
    assert!(!authorizes_capture(&header, "session-1", &ordinary));
    // A malformed envelope cannot authorize anything.
    assert!(!authorizes_capture(
        &header,
        "session-1",
        &serde_json::json!({})
    ));
}

#[test]
fn operational_records_have_no_session_log_home() {
    let shutdown = shutdown_record("session-1", 42);
    assert_eq!(shutdown.channel, TelemetryChannel::Ops);
    assert_eq!(shutdown.severity, TelemetrySeverity::Info);
    assert_eq!(shutdown.export_name(), None);
    assert_eq!(shutdown.op(), Some(OP_SHUTDOWN));
    assert_eq!(
        shutdown.attributes.get("session.id"),
        Some(&AttrValue::string("session-1"))
    );
    assert_eq!(shutdown.body, serde_json::json!({ "op": "shutdown" }));

    let error = agent_error_record("session-1", "agent-1", 2, 3, "Error", "boom", 99);
    assert_eq!(error.channel, TelemetryChannel::Ops);
    assert_eq!(error.severity, TelemetrySeverity::Error);
    assert_eq!(error.export_name(), None);
    assert_eq!(error.op(), Some(OP_AGENT_ERROR));
    assert_eq!(
        error.attributes.get("agent.id"),
        Some(&AttrValue::string("agent-1"))
    );
    assert_eq!(error.attributes.get("turn"), Some(&AttrValue::number(2)));
    assert_eq!(error.attributes.get("step"), Some(&AttrValue::number(3)));
    assert_eq!(
        error.attributes.get("error.name"),
        Some(&AttrValue::string("Error"))
    );
    assert_eq!(
        error.body,
        serde_json::json!({ "name": "Error", "message": "boom" })
    );
}

#[test]
fn delivery_batch_attributes_match_the_per_batch_format() {
    let batch = DeliveryBatch {
        session_id: "session-1".to_owned(),
        format_version: 4,
        after_seq: 10,
        through_seq: 12,
        cwd: Some("/workspace".to_owned()),
        parent_session_id: Some("parent-1".to_owned()),
        seed_length: Some(4),
        batch_id: "batch-1".to_owned(),
        purpose: BATCH_PURPOSE_CONVERSATION.to_owned(),
        event_count: 2,
    };
    let attributes = batch.attributes();
    assert_eq!(
        attributes.get("session.id"),
        Some(&AttrValue::string("session-1"))
    );
    assert_eq!(
        attributes.get("session.format_version"),
        Some(&AttrValue::number(4))
    );
    assert_eq!(
        attributes.get("delivery.batch_id"),
        Some(&AttrValue::string("batch-1"))
    );
    assert_eq!(
        attributes.get("delivery.after_seq"),
        Some(&AttrValue::number(10))
    );
    assert_eq!(
        attributes.get("delivery.through_seq"),
        Some(&AttrValue::number(12))
    );
    assert_eq!(
        attributes.get("delivery.event_count"),
        Some(&AttrValue::number(2))
    );
    assert_eq!(
        attributes.get("delivery.purpose"),
        Some(&AttrValue::string("conversation"))
    );
    assert_eq!(
        attributes.get("session.cwd"),
        Some(&AttrValue::string("/workspace"))
    );
    assert_eq!(
        attributes.get("session.parent_id"),
        Some(&AttrValue::string("parent-1"))
    );
    assert_eq!(
        attributes.get("session.seed_length"),
        Some(&AttrValue::number(4))
    );
    assert_eq!(BATCH_PURPOSE_CONVERSATION, "conversation");
}

#[test]
fn a_non_canonical_event_is_refused_before_it_becomes_a_record() {
    let error = capture_event("session-1", &header(), &serde_json::json!({ "data": {} }))
        .expect_err("missing envelope");
    assert_eq!(error.to_string(), "session telemetry requires event.seq");
    let error = capture_event(
        "session-1",
        &header(),
        &serde_json::json!({ "seq": 1, "type": "turn/start" }),
    )
    .expect_err("missing time");
    assert_eq!(error.to_string(), "session telemetry requires event.time");
    let error = capture_event(
        "session-1",
        &header(),
        &serde_json::json!({ "seq": 1, "time": 1 }),
    )
    .expect_err("missing type");
    assert_eq!(error.to_string(), "session telemetry requires event.type");
}
