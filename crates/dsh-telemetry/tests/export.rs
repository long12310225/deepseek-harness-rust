//! Exporter validation, batching, the disabled-by-default pipeline, feedback
//! authorization, and the wire record format.
//!
//! Port of `@deepseek-ai/dsh-session-telemetry-otel/tests/otel.spec.ts`
//! (disabled constructs no transport, the default uploads nothing before
//! feedback, one prefix per feedback), `@deepseek-ai/dsh-otel/tests/session-log.spec.ts`
//! (single-record rejection, queue bounds), and
//! `packages/bundle/base/cordis.patch.yml` (the shipped endpoint).

use dsh_telemetry::{
    ConsentState, DEFAULT_TELEMETRY_OTLP_URL, ExporterConfig, FileSink, MemorySink,
    RedactionPipeline, SESSION_LOG_MAX_REQUEST_BYTES, SecretRedactor, SessionHeaderFacts,
    SessionTelemetryMode, TelemetryPipeline, WARNING_DISABLED_FEEDBACK,
    WARNING_WITHHELD_SOURCE_EVENT, shutdown_record,
};

fn consent(mode: SessionTelemetryMode) -> ConsentState {
    ConsentState {
        enabled: true,
        mode,
        product_analytics_enabled: true,
    }
}

fn header() -> SessionHeaderFacts {
    SessionHeaderFacts {
        format_version: 4,
        ..SessionHeaderFacts::default()
    }
}

fn events() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "seq": 0, "time": 10, "type": "turn/start", "data": { "turn": 1 }
        }),
        serde_json::json!({
            "seq": 1, "time": 20, "type": "feedback/record", "data": { "text": "report" }
        }),
    ]
}

fn feedback(events: &[serde_json::Value]) -> &serde_json::Value {
    &events[1]
}

fn enabled_config() -> ExporterConfig {
    ExporterConfig::enabled("https://collector.example/v1/logs")
}

fn feedback_pipeline(config: ExporterConfig) -> TelemetryPipeline<MemorySink> {
    TelemetryPipeline::new(
        consent(SessionTelemetryMode::FeedbackOnly),
        RedactionPipeline::none(),
        Some((config, MemorySink::default())),
    )
    .expect("pipeline")
}

#[test]
fn default_endpoint_is_the_base_bundle_collector() {
    assert_eq!(
        DEFAULT_TELEMETRY_OTLP_URL,
        "https://dsh-otel-collector.deepseeksvc.com/v1/logs"
    );
    assert!(enabled_config().validate().is_ok());
}

#[test]
fn exporter_endpoint_validation_keeps_the_oracle_text() {
    let error = ExporterConfig::default()
        .validate()
        .expect_err("missing endpoint");
    assert_eq!(
        error.to_string(),
        "session-telemetry-otel: exporter.url is required (the full OTLP logs endpoint)"
    );

    let error = ExporterConfig::enabled("")
        .validate()
        .expect_err("empty endpoint");
    assert_eq!(
        error.to_string(),
        "session-telemetry-otel: exporter.url is required (the full OTLP logs endpoint)"
    );

    let error = ExporterConfig::enabled("not a url")
        .validate()
        .expect_err("malformed endpoint");
    assert_eq!(
        error.to_string(),
        "session-telemetry-otel: exporter.url is not a valid URL: \"not a url\""
    );

    let error = ExporterConfig::enabled("ftp://collector")
        .validate()
        .expect_err("non-http endpoint");
    assert_eq!(
        error.to_string(),
        "session-telemetry-otel: exporter.url must be http(s), got ftp:"
    );
}

#[test]
fn queue_and_deadline_bounds_keep_the_oracle_text() {
    let mut config = enabled_config();
    config.shutdown_timeout_ms = 0;
    assert_eq!(
        config.validate().expect_err("zero deadline").to_string(),
        "session-telemetry-otel: shutdownTimeoutMillis must be a positive finite number no greater than 2147483647, got 0"
    );

    let mut config = enabled_config();
    config.max_export_batch_size = 0;
    assert_eq!(
        config.validate().expect_err("zero batch").to_string(),
        "session log processor.maxExportBatchSize must be a positive integer no greater than 2147483647"
    );

    let mut config = enabled_config();
    config.max_queue_size = 4;
    config.max_export_batch_size = 8;
    assert_eq!(
        config.validate().expect_err("batch over queue").to_string(),
        "session log maxExportBatchSize must not exceed maxQueueSize"
    );

    let mut config = enabled_config();
    config.max_request_bytes = 0;
    assert_eq!(
        config
            .validate()
            .expect_err("zero request bytes")
            .to_string(),
        format!(
            "session log maxRequestBytes must be an integer between 1 and {SESSION_LOG_MAX_REQUEST_BYTES}"
        )
    );
    config.max_request_bytes = SESSION_LOG_MAX_REQUEST_BYTES + 1;
    assert!(config.validate().is_err());
}

#[test]
fn a_disabled_pipeline_constructs_no_transport() {
    // Even an otherwise invalid exporter configuration is not read.
    let mut pipeline = TelemetryPipeline::new(
        consent(SessionTelemetryMode::Disabled),
        RedactionPipeline::none(),
        Some((ExporterConfig::default(), MemorySink::default())),
    )
    .expect("disabled pipeline");
    assert!(!pipeline.is_enabled());
    assert_eq!(pipeline.sharing().as_str(), "disabled");

    let events = events();
    assert_eq!(
        pipeline
            .capture_feedback("session-1", &header(), &events, feedback(&events))
            .expect("capture attempt"),
        0
    );
    assert_eq!(
        pipeline.diagnostics(),
        &[WARNING_DISABLED_FEEDBACK.to_owned()]
    );
    assert_eq!(pipeline.flush().expect("flush"), 0);
    assert_eq!(pipeline.shutdown().expect("shutdown"), 0);
    assert!(
        pipeline.into_exporter().is_none(),
        "a disabled pipeline owns no writer at all"
    );
}

#[test]
fn a_feedback_only_pipeline_uploads_nothing_before_feedback() {
    let mut pipeline = feedback_pipeline(enabled_config());
    assert_eq!(pipeline.sharing().as_str(), "feedback-only");

    let events = events();
    let record =
        dsh_telemetry::capture_event("session-1", &header(), &events[0]).expect("canonical event");
    // A direct record is a no-op in every mode.
    pipeline.emit(&record);
    assert_eq!(pipeline.flush().expect("flush"), 0);
    assert_eq!(pipeline.exporter().expect("writer").processed(), 0);

    // An ordinary event cannot authorize capture.
    assert_eq!(
        pipeline
            .capture_feedback("session-1", &header(), &events, &events[0])
            .expect("capture attempt"),
        0
    );
    assert_eq!(pipeline.flush().expect("flush"), 0);
    assert_eq!(pipeline.exporter().expect("writer").processed(), 0);
}

#[test]
fn feedback_uploads_the_prefix_through_itself_and_then_waits() {
    let mut pipeline = feedback_pipeline(enabled_config());
    let events = events();
    assert_eq!(
        pipeline
            .capture_feedback("session-1", &header(), &events, feedback(&events))
            .expect("capture"),
        2
    );
    assert_eq!(pipeline.flush().expect("flush"), 2);

    // Later records wait for the next explicit feedback.
    let mut later = events.clone();
    later.push(serde_json::json!({
        "seq": 2, "time": 30, "type": "turn/end", "data": { "turn": 1, "reason": { "kind": "completed" } }
    }));
    assert_eq!(
        pipeline
            .capture_feedback("session-1", &header(), &later, feedback(&later))
            .expect("replayed feedback"),
        0,
        "the handoff cursor already covered this prefix"
    );

    later.push(serde_json::json!({
        "seq": 3, "time": 40, "type": "feedback/record", "data": { "text": "again" }
    }));
    assert_eq!(
        pipeline
            .capture_feedback("session-1", &header(), &later, &later[3])
            .expect("new feedback"),
        2,
        "the next feedback releases exactly its own suffix"
    );
    pipeline.shutdown().expect("shutdown");

    let sink = pipeline.into_exporter().expect("writer").into_sink();
    assert_eq!(sink.requests().len(), 2);
    let mut lines: Vec<String> = Vec::new();
    for request in sink.lines() {
        for line in request.lines() {
            lines.push(line.to_owned());
        }
    }
    assert_eq!(lines.len(), 4);
    let first: serde_json::Value = serde_json::from_str(&lines[0]).expect("record json");
    assert_eq!(first["eventName"], "session-log");
    assert_eq!(first["time"], 10);
    assert_eq!(first["severityNumber"], 9);
    assert_eq!(first["attributes"]["sessionId"], "session-1");
    assert_eq!(first["attributes"]["session.id"], "session-1");
    assert_eq!(first["attributes"]["event.seq"], 0);
    assert_eq!(first["attributes"]["event.type"], "turn/start");
    let content: serde_json::Value = serde_json::from_str(
        first["attributes"]["content"]
            .as_str()
            .expect("content string"),
    )
    .expect("content json");
    assert_eq!(content["seq"], 0);
    assert_eq!(content["data"]["turn"], 1);
}

#[test]
fn inherited_feedback_and_foreign_feedback_never_authorize() {
    let mut pipeline = feedback_pipeline(enabled_config());
    let events = events();
    let seeded = SessionHeaderFacts {
        format_version: 4,
        seeded: true,
        inherited_event_count: 2,
        ..SessionHeaderFacts::default()
    };
    // The feedback event sits inside the inherited prefix.
    assert_eq!(
        pipeline
            .capture_feedback("child-1", &seeded, &events, feedback(&events))
            .expect("capture"),
        0
    );

    let foreign = serde_json::json!({
        "seq": 3, "time": 30, "type": "feedback/message-put", "data": { "sessionId": "other" }
    });
    assert_eq!(
        pipeline
            .capture_feedback("child-1", &seeded, &events, &foreign)
            .expect("capture"),
        0
    );
    assert_eq!(pipeline.flush().expect("flush"), 0);
}

#[test]
fn an_ops_record_is_withheld_from_the_session_log_channel() {
    let mut pipeline = feedback_pipeline(enabled_config());
    let record = shutdown_record("session-1", 1);
    let accepted = pipeline
        .exporter_mut()
        .expect("writer")
        .push(&record)
        .expect("push");
    assert!(!accepted);
    assert_eq!(
        pipeline.exporter().expect("writer").diagnostics(),
        &[WARNING_WITHHELD_SOURCE_EVENT.to_owned()]
    );
    assert_eq!(pipeline.flush().expect("flush"), 0);
}

#[test]
fn a_single_oversized_record_is_rejected_without_truncation() {
    let mut config = enabled_config();
    config.max_request_bytes = 256;
    config.max_export_batch_size = 1;
    config.max_queue_size = 1;
    let mut pipeline = feedback_pipeline(config);
    let event = serde_json::json!({
        "seq": 0,
        "time": 1,
        "type": "tool/result",
        "data": { "text": "x".repeat(2_000) }
    });
    let record =
        dsh_telemetry::capture_event("session-1", &header(), &event).expect("canonical event");
    let accepted = pipeline
        .exporter_mut()
        .expect("writer")
        .push(&record)
        .expect("push");
    assert!(!accepted);
    let diagnostics = pipeline.exporter().expect("writer").diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|line| line.starts_with("Session log record rejected; content was not truncated")),
        "{diagnostics:?}"
    );
    assert_eq!(pipeline.flush().expect("flush"), 0);
}

#[test]
fn the_batch_count_bound_flushes_without_waiting() {
    let mut config = enabled_config();
    config.max_export_batch_size = 2;
    let mut pipeline = feedback_pipeline(config);
    let events = events();
    pipeline
        .capture_feedback("session-1", &header(), &events, feedback(&events))
        .expect("capture");
    let writer = pipeline.exporter().expect("writer");
    assert_eq!(writer.requests(), 1);
    assert_eq!(writer.pending(), 0);
}

#[test]
fn redaction_runs_before_the_record_reaches_the_sink() {
    let mut pipeline = TelemetryPipeline::new(
        consent(SessionTelemetryMode::FeedbackOnly),
        RedactionPipeline::none().with_rule(SecretRedactor::new()),
        Some((enabled_config(), MemorySink::default())),
    )
    .expect("pipeline");
    let events = vec![
        serde_json::json!({
            "seq": 0,
            "time": 1,
            "type": "tool/result",
            "data": { "text": "api_key=sk-supersecret0123456789" }
        }),
        serde_json::json!({
            "seq": 1,
            "time": 2,
            "type": "feedback/record",
            "data": { "text": "report" }
        }),
    ];
    pipeline
        .capture_feedback("session-1", &header(), &events, &events[1])
        .expect("capture");
    pipeline.shutdown().expect("shutdown");
    let sink = pipeline.into_exporter().expect("writer").into_sink();
    let text = sink.lines().join("\n");
    assert!(!text.contains("sk-supersecret0123456789"), "{text}");
    assert!(text.contains(dsh_telemetry::REDACTED_SECRET), "{text}");
}

#[test]
fn the_file_sink_appends_one_request_per_line_block() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("telemetry.ndjson");
    let sink = FileSink::open(&path).expect("open sink");
    let mut config = enabled_config();
    config.max_export_batch_size = 2;
    config.max_queue_size = 2;
    let mut pipeline = TelemetryPipeline::new(
        consent(SessionTelemetryMode::FeedbackOnly),
        RedactionPipeline::none(),
        Some((config, sink)),
    )
    .expect("pipeline");
    let events = events();
    pipeline
        .capture_feedback("session-1", &header(), &events, feedback(&events))
        .expect("capture");
    pipeline.shutdown().expect("shutdown");

    let text = std::fs::read_to_string(&path).expect("sink file");
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("\"eventName\":\"session-log\""));
    assert!(text.ends_with('\n'));
}
