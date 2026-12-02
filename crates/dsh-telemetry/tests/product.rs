//! The product-analytics vocabulary and its attribute allow-list.
//!
//! Port of `@deepseek-ai/dsh-client-product-analytics/tests/collection.host.spec.ts`
//! (selected event fields only, environment metadata, no identity when absent)
//! and `src/events.ts` (the closed event and attribute names).

use dsh_telemetry::{
    ENVIRONMENT_ATTRIBUTES, PRODUCT_EVENT_NAMES, ProductEvent, ProductEventName,
    REPORT_ENVELOPE_ATTRIBUTES,
};

#[test]
fn every_declared_event_name_round_trips() {
    assert_eq!(PRODUCT_EVENT_NAMES.len(), 25);
    for name in PRODUCT_EVENT_NAMES {
        assert!(
            matches!(ProductEventName::parse(name.as_str()), Ok(parsed) if parsed == name),
            "{}",
            name.as_str()
        );
        assert!(!name.as_str().is_empty());
    }
    assert_eq!(
        ProductEventName::SendButtonClick.as_str(),
        "send_button_click"
    );
    assert_eq!(
        ProductEventName::ContextCompression.as_str(),
        "context_compression"
    );
}

#[test]
fn an_unknown_event_name_is_refused() {
    let error = ProductEventName::parse("free_text_event").expect_err("not declared");
    assert_eq!(
        error.to_string(),
        "product-analytics: unsupported event name \"free_text_event\""
    );
}

#[test]
fn an_event_accepts_only_its_declared_attributes() {
    let event = ProductEvent::new(ProductEventName::SendButtonClick, 1)
        .with_attribute("session_id", "session-1")
        .expect("declared")
        .with_attribute("model_name", "deepseek-flash")
        .expect("declared")
        .with_attribute("thinking_effort", "high")
        .expect("declared")
        .with_attribute("run_mode", "default")
        .expect("declared")
        .with_attribute("msg_type", "default")
        .expect("declared")
        .with_attribute("is_new_session", "true")
        .expect("declared");
    event.validate().expect("valid event");

    let error = ProductEvent::new(ProductEventName::SendButtonClick, 1)
        .with_attribute("message", "the whole prompt")
        .expect_err("message content is never an analytics dimension");
    assert_eq!(
        error.to_string(),
        "product-analytics: attribute \"message\" is not declared for event \"send_button_click\""
    );

    let error = ProductEvent::new(ProductEventName::PluginToggle, 1)
        .with_attribute("session_id", "session-1")
        .expect_err("session_id is not a plugin_toggle dimension");
    assert_eq!(
        error.to_string(),
        "product-analytics: attribute \"session_id\" is not declared for event \"plugin_toggle\""
    );
}

#[test]
fn the_event_free_names_take_no_attributes() {
    for name in [
        ProductEventName::DesktopAppLaunch,
        ProductEventName::AuthPageView,
        ProductEventName::ApiKeySaveClick,
        ProductEventName::DesktopUpgradeClick,
        ProductEventName::DesktopUpgradeInstallRestartClick,
        ProductEventName::PluginAddButtonClick,
    ] {
        assert!(name.attributes().is_empty(), "{}", name.as_str());
        let event = ProductEvent::new(name, 1);
        event.validate().expect("attribute-free event validates");
    }
}

#[test]
fn validate_refuses_an_undeclared_attribute_on_a_hand_built_event() {
    let mut event = ProductEvent::new(ProductEventName::ModelSwitch, 1);
    event.attributes.insert(
        "switch_to".to_owned(),
        dsh_telemetry::AttrValue::string("deepseek-v4-pro"),
    );
    event.validate().expect("declared attribute");
    event.attributes.insert(
        "git_remote".to_owned(),
        dsh_telemetry::AttrValue::string("github.com/acme/secret"),
    );
    let error = event.validate().expect_err("undeclared");
    assert_eq!(
        error.to_string(),
        "product-analytics: attribute \"git_remote\" is not declared for event \"model_switch\""
    );
}

#[test]
fn environment_fields_are_an_explicit_allow_list() {
    assert_eq!(ENVIRONMENT_ATTRIBUTES.len(), 11);
    assert!(REPORT_ENVELOPE_ATTRIBUTES.contains(&"app_version"));
    assert!(REPORT_ENVELOPE_ATTRIBUTES.contains(&"device_id"));
    assert!(REPORT_ENVELOPE_ATTRIBUTES.contains(&"user_id"));
    assert!(REPORT_ENVELOPE_ATTRIBUTES.contains(&"missing_fields"));

    let event = ProductEvent::new(ProductEventName::DesktopAppLaunch, 1)
        .with_environment([
            (
                "os_name".to_owned(),
                dsh_telemetry::AttrValue::string("windows"),
            ),
            (
                "memory_total_bytes".to_owned(),
                dsh_telemetry::AttrValue::number(16_000_000_000),
            ),
        ])
        .expect("approved environment fields");
    assert_eq!(
        event
            .attributes
            .get("os_name")
            .and_then(|value| value.as_str()),
        Some("windows")
    );

    let error = ProductEvent::new(ProductEventName::DesktopAppLaunch, 1)
        .with_environment([(
            "hostname".to_owned(),
            dsh_telemetry::AttrValue::string("alice-laptop"),
        )])
        .expect_err("hostname is not an approved field");
    assert_eq!(
        error.to_string(),
        "product-analytics: attribute \"hostname\" is not an approved environment field"
    );
}

#[test]
fn the_wire_shape_is_camel_case() {
    let event = ProductEvent::new(ProductEventName::AuthPageClick, 42)
        .with_attribute("button_name", "sign_in")
        .expect("declared");
    let json = serde_json::to_value(&event).expect("serializes");
    assert_eq!(json["eventName"], "auth_page_click");
    assert_eq!(json["timestamp"], 42);
    assert_eq!(json["attributes"]["button_name"], "sign_in");
    assert!(json.get("event_name").is_none());
}
