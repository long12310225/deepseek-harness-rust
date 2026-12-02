//! Redaction: pass-through default, fail-closed withholding, secret and PII
//! scrubbing, and the canonical-copy rule.
//!
//! Port of `@deepseek-ai/dsh-session-telemetry/tests/redact.spec.ts` and the
//! `session-telemetry/record` waterfall contract (no shipped rules; a throwing
//! listener withholds one record; the canonical log is never rewritten).

use dsh_telemetry::{
    AttrValue, HOME_PLACEHOLDER, REDACTED_EMAIL, REDACTED_SECRET, RedactionPipeline, RedactionRule,
    SecretRedactor, SessionHeaderFacts, TelemetryRecord, capture_event,
};

fn record(body: serde_json::Value, cwd: Option<&str>) -> TelemetryRecord {
    let event = serde_json::json!({
        "seq": 1,
        "time": 1,
        "type": "tool/result",
        "data": body,
    });
    let header = SessionHeaderFacts {
        format_version: 4,
        cwd: cwd.map(str::to_owned),
        ..SessionHeaderFacts::default()
    };
    capture_event("session-1", &header, &event).expect("canonical event")
}

#[test]
fn the_shipped_pipeline_ships_no_rules() {
    let pipeline = RedactionPipeline::none();
    assert!(pipeline.is_empty());
    let original = record(serde_json::json!({ "text": "plain output" }), None);
    let exported = pipeline.apply(&original).expect("pass-through");
    assert_eq!(exported, original);
}

#[test]
fn a_rule_that_returns_none_withholds_the_record_fail_closed() {
    struct Withhold;
    impl RedactionRule for Withhold {
        fn redact(&self, _record: TelemetryRecord) -> Option<TelemetryRecord> {
            None
        }
    }

    let pipeline = RedactionPipeline::none().with_rule(Withhold);
    let original = record(serde_json::json!({ "text": "boom" }), None);
    assert_eq!(pipeline.apply(&original), None);
}

#[test]
fn rules_stack_and_each_sees_the_previous_result() {
    struct Append(&'static str);
    impl RedactionRule for Append {
        fn redact(&self, mut record: TelemetryRecord) -> Option<TelemetryRecord> {
            if let Some(text) = record.body.get_mut("text").and_then(|v| v.as_str()) {
                record.body["text"] = serde_json::Value::String(format!("{text}{}", self.0));
            }
            Some(record)
        }
    }

    let pipeline = RedactionPipeline::none()
        .with_rule(Append("-one"))
        .with_rule(Append("-two"));
    let original = record(serde_json::json!({ "text": "base" }), None);
    let exported = pipeline.apply(&original).expect("kept");
    assert_eq!(exported.body["text"], "base-one-two");
    // The canonical record is untouched.
    assert_eq!(original.body["text"], "base");
}

#[test]
fn the_reference_rule_scrubs_secrets_from_body_and_attributes() {
    let pipeline = RedactionPipeline::none()
        .with_rule(SecretRedactor::new().with_home_dir("C:\\Users\\alice"));
    let original = record(
        serde_json::json!({
            "nested": {
                "argv": ["curl", "-H", "Authorization: Bearer abcdef0123456789"],
                "apiKey": "api_key=sk-live0123456789abcdef",
                "path": "C:\\Users\\alice\\project\\.env",
                "contact": "alice@example.com"
            }
        }),
        Some("C:\\Users\\alice\\project"),
    );

    let exported = pipeline.apply(&original).expect("kept");
    let text = exported.body.to_string();
    assert!(!text.contains("sk-live0123456789abcdef"), "{text}");
    assert!(!text.contains("abcdef0123456789"), "{text}");
    assert!(!text.contains("alice@example.com"), "{text}");
    assert!(!text.contains("C:\\\\Users\\\\alice"), "{text}");
    assert!(text.contains(REDACTED_SECRET));
    assert!(text.contains(REDACTED_EMAIL));
    assert!(text.contains(HOME_PLACEHOLDER));
    assert_eq!(
        exported.attributes.get("session.cwd"),
        Some(&AttrValue::string(format!("{HOME_PLACEHOLDER}\\project")))
    );
    // The canonical record still carries the unredacted values.
    assert!(
        original
            .body
            .to_string()
            .contains("sk-live0123456789abcdef")
    );
}

#[test]
fn the_reference_rule_preserves_ordinary_text() {
    let redactor = SecretRedactor::new();
    assert_eq!(
        redactor.scrub_text("cargo test --workspace"),
        "cargo test --workspace"
    );
    assert_eq!(
        redactor.scrub_text("the task is complete"),
        "the task is complete"
    );
}

#[test]
fn the_reference_rule_scrubs_home_like_user_directories() {
    let redactor = SecretRedactor::new();
    assert_eq!(
        redactor.scrub_text("/home/bob/project/src/main.rs"),
        "~/project/src/main.rs"
    );
    assert_eq!(
        redactor.scrub_text("/Users/carol/Library/Logs"),
        "~/Library/Logs"
    );
    assert_eq!(
        redactor.scrub_text("C:\\Users\\dave\\AppData\\Local"),
        "~\\AppData\\Local"
    );
}

#[test]
fn a_withholding_rule_after_a_scrubbing_rule_still_withholds() {
    struct WithholdLarge;
    impl RedactionRule for WithholdLarge {
        fn redact(&self, record: TelemetryRecord) -> Option<TelemetryRecord> {
            let large = record
                .body
                .get("text")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|text| text.len() > 4);
            if large { None } else { Some(record) }
        }
    }

    let pipeline = RedactionPipeline::none()
        .with_rule(SecretRedactor::new())
        .with_rule(WithholdLarge);
    let small = record(serde_json::json!({ "text": "ok" }), None);
    assert!(pipeline.apply(&small).is_some());
    let large = record(serde_json::json!({ "text": "a long result" }), None);
    assert_eq!(pipeline.apply(&large), None);
}
