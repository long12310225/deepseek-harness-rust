//! Consent transitions, persisted settings, and launch-time privacy switches.
//!
//! Port of `@deepseek-ai/dsh-session-telemetry-otel/tests/otel.spec.ts` mode
//! and sharing assertions (`FEEDBACK_ONLY` is the default, `DISABLED` discloses
//! `disabled`, an unknown mode is refused) and of the base bundle's launcher
//! switches (`DSH_TELEMETRY_DISABLED`, `DSH_TELEMETRY_MODE`,
//! `DSH_TELEMETRY_OTLP_URL`).

use std::collections::HashMap;

use dsh_telemetry::{
    ConsentState, ConsentStore, DEFAULT_TELEMETRY_MODE, DEFAULT_TELEMETRY_OTLP_URL,
    PrivacySwitches, SessionTelemetryMode, SharingStatus, TELEMETRY_DISABLED_ENV,
    TELEMETRY_MODE_ENV, TELEMETRY_OTLP_URL_ENV, telemetry_settings_schema,
};

fn switches(values: &[(&str, &str)]) -> PrivacySwitches {
    let map: HashMap<String, String> = values
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    PrivacySwitches::from_lookup(|name| map.get(name).cloned()).expect("valid switches")
}

#[test]
fn defaults_are_feedback_only_with_no_launch_switch() {
    let home = tempfile::tempdir().expect("temp home");
    let mut store = ConsentStore::open(home.path(), "default").expect("consent store");

    let consent = store.consent();
    assert_eq!(
        consent,
        ConsentState {
            enabled: true,
            mode: SessionTelemetryMode::FeedbackOnly,
            product_analytics_enabled: true,
        }
    );
    assert_eq!(consent.effective_mode(), SessionTelemetryMode::FeedbackOnly);
    assert_eq!(consent.sharing(), SharingStatus::FeedbackOnly);
    assert_eq!(DEFAULT_TELEMETRY_MODE, SessionTelemetryMode::FeedbackOnly);

    let launch = PrivacySwitches::from_lookup(|_| None).expect("no switches");
    assert_eq!(
        store.effective_consent(&launch).effective_mode(),
        SessionTelemetryMode::FeedbackOnly
    );
}

#[test]
fn consent_transitions_persist_across_reopen() {
    let home = tempfile::tempdir().expect("temp home");
    {
        let mut store = ConsentStore::open(home.path(), "default").expect("consent store");
        store.set_enabled(false).expect("disable consent");
        store
            .set_product_analytics(false)
            .expect("disable analytics");
        assert_eq!(
            store.consent().effective_mode(),
            SessionTelemetryMode::Disabled
        );
    }
    {
        let mut store = ConsentStore::open(home.path(), "default").expect("reopen store");
        let consent = store.consent();
        assert!(!consent.enabled);
        assert!(!consent.product_analytics_enabled);
        assert_eq!(consent.sharing(), SharingStatus::Disabled);
    }
    {
        let mut store = ConsentStore::open(home.path(), "default").expect("reopen store");
        store.set_enabled(true).expect("re-enable consent");
        store
            .set_mode(SessionTelemetryMode::Disabled)
            .expect("select disabled");
        let consent = store.consent();
        assert!(consent.enabled);
        assert_eq!(consent.mode, SessionTelemetryMode::Disabled);
        assert_eq!(consent.sharing(), SharingStatus::Disabled);
    }
}

#[test]
fn a_disabled_process_switch_wins_over_persisted_consent() {
    let home = tempfile::tempdir().expect("temp home");
    let mut store = ConsentStore::open(home.path(), "default").expect("consent store");
    store
        .set_mode(SessionTelemetryMode::FeedbackOnly)
        .expect("feedback-only");

    // Any non-empty value opts out, including the string "0".
    let disabled = switches(&[(TELEMETRY_DISABLED_ENV, "0")]);
    assert!(disabled.disabled());
    assert_eq!(
        disabled.effective_mode(SessionTelemetryMode::FeedbackOnly),
        SessionTelemetryMode::Disabled
    );
    assert_eq!(
        store.effective_consent(&disabled).effective_mode(),
        SessionTelemetryMode::Disabled
    );

    // An empty value is not a switch.
    let empty = switches(&[(TELEMETRY_DISABLED_ENV, "")]);
    assert!(!empty.disabled());
    assert_eq!(
        empty.effective_mode(SessionTelemetryMode::FeedbackOnly),
        SessionTelemetryMode::FeedbackOnly
    );
}

#[test]
fn the_launch_mode_overrides_settings_but_not_the_opt_out() {
    let launch = switches(&[(TELEMETRY_MODE_ENV, "DISABLED")]);
    assert_eq!(launch.mode(), Some(SessionTelemetryMode::Disabled));
    assert_eq!(
        launch.effective_mode(SessionTelemetryMode::FeedbackOnly),
        SessionTelemetryMode::Disabled
    );

    let both = switches(&[
        (TELEMETRY_MODE_ENV, "DISABLED"),
        (TELEMETRY_DISABLED_ENV, "1"),
    ]);
    assert_eq!(
        both.effective_mode(SessionTelemetryMode::FeedbackOnly),
        SessionTelemetryMode::Disabled
    );
}

#[test]
fn an_unsupported_launch_mode_is_refused() {
    let map: HashMap<String, String> = [(TELEMETRY_MODE_ENV.to_owned(), "FULL".to_owned())].into();
    let error = PrivacySwitches::from_lookup(|name| map.get(name).cloned())
        .expect_err("FULL is rejected, not an alias");
    assert_eq!(
        error.to_string(),
        "session-telemetry-otel: unsupported mode \"FULL\""
    );
}

#[test]
fn the_collector_endpoint_defaults_and_can_be_overridden() {
    let default = PrivacySwitches::from_lookup(|_| None).expect("defaults");
    assert_eq!(default.otlp_url(), DEFAULT_TELEMETRY_OTLP_URL);
    assert_eq!(
        DEFAULT_TELEMETRY_OTLP_URL,
        "https://dsh-otel-collector.deepseeksvc.com/v1/logs"
    );

    let overridden = switches(&[(TELEMETRY_OTLP_URL_ENV, "https://collector.example/v1/logs")]);
    assert_eq!(overridden.otlp_url(), "https://collector.example/v1/logs");

    let blank = switches(&[(TELEMETRY_OTLP_URL_ENV, "")]);
    assert_eq!(blank.otlp_url(), DEFAULT_TELEMETRY_OTLP_URL);
}

#[test]
fn sharing_disclosure_spellings_match_the_seam() {
    assert_eq!(SharingStatus::Full.as_str(), "full");
    assert_eq!(SharingStatus::FeedbackOnly.as_str(), "feedback-only");
    assert_eq!(SharingStatus::Disabled.as_str(), "disabled");
    assert_eq!(
        SessionTelemetryMode::FeedbackOnly.sharing(),
        SharingStatus::FeedbackOnly
    );
    assert_eq!(
        SessionTelemetryMode::Disabled.sharing(),
        SharingStatus::Disabled
    );
    assert_eq!(SessionTelemetryMode::FeedbackOnly.as_str(), "FEEDBACK_ONLY");
    assert_eq!(SessionTelemetryMode::Disabled.as_str(), "DISABLED");
}

#[test]
fn the_settings_namespace_exposes_three_live_switches() {
    let schema = telemetry_settings_schema();
    let json = schema.to_json();
    let fields = json["dict"].as_object().expect("object schema");
    assert_eq!(fields.len(), 3);
    for field in ["enabled", "mode", "productAnalytics"] {
        let node = fields.get(field).expect("declared field");
        assert_eq!(node["meta"]["volatile"], true);
    }
    assert_eq!(fields["enabled"]["meta"]["default"], true);
    assert_eq!(fields["mode"]["meta"]["default"], "FEEDBACK_ONLY");
    assert_eq!(fields["productAnalytics"]["meta"]["default"], true);
}
