//! Pure protocol and vocabulary checks that need no Node process.

use dsh_ptc::{
    PtcCallLimits, PtcProgramFormat, PtcRunRequest, PtcTimeoutChoice, WireFrame, decode,
    encode_call, encode_error, encode_notify, encode_result, read_program_result,
    tool_call_limit_message, truncate_json_string_bytes, validate_bindings,
};
use serde_json::json;

#[test]
fn frames_round_trip_the_birpc_shape() {
    assert_eq!(
        encode_call("1", "run", &[json!("cwd"), json!({"code": ""})]),
        "{\"t\":\"q\",\"i\":\"1\",\"m\":\"run\",\"a\":[\"cwd\",{\"code\":\"\"}]}\n"
    );
    assert_eq!(
        encode_notify("log", &[json!("hi")]),
        "{\"t\":\"q\",\"m\":\"log\",\"a\":[\"hi\"]}\n"
    );
    assert_eq!(
        encode_result("1", &json!({"value": null})),
        "{\"t\":\"s\",\"i\":\"1\",\"r\":{\"value\":null}}\n"
    );
    assert_eq!(
        encode_error("1", "denied"),
        "{\"t\":\"s\",\"i\":\"1\",\"e\":{\"message\":\"denied\"}}\n"
    );
    assert_eq!(
        decode(r#"{"t":"q","m":"log","a":["hi"]}"#),
        Ok(WireFrame::Notify {
            method: "log".to_owned(),
            args: vec![json!("hi")],
        })
    );
    assert_eq!(
        decode(r#"{"t":"s","i":"1","e":{"message":"denied"}}"#),
        Ok(WireFrame::Error {
            id: "1".to_owned(),
            message: "denied".to_owned(),
        })
    );
    assert_eq!(decode(r#"{"t":"unknown"}"#), Ok(WireFrame::Unknown));
}

#[test]
fn a_non_object_line_is_a_protocol_failure() {
    let error = decode("null").expect_err("not an object");
    assert_eq!(
        error.0,
        "control message is not a JSON object; the Node bootstrap may be from another release"
    );
    assert!(decode(" {").is_err());
}

#[test]
fn program_results_are_validated_without_trust() {
    assert_eq!(
        read_program_result(&json!({"value": null}))
            .expect("value")
            .value,
        Some(serde_json::Value::Null)
    );
    assert_eq!(read_program_result(&json!({})).expect("empty").value, None);
    let error = read_program_result(&json!({"error": {"kind": "weird", "message": "x"}}))
        .expect_err("invalid terminal error");
    assert_eq!(error.0, "invalid terminal error");
    let failure = read_program_result(&json!({
        "error": {"kind": "output-limit", "message": "completion value exceeded 4 bytes"}
    }))
    .expect("bounded failure");
    assert_eq!(
        failure.error.expect("failure").kind,
        dsh_ptc::PtcFailureKind::OutputLimit
    );
}

#[test]
fn the_allowance_is_derived_from_the_resolved_deadline() {
    let limits = PtcCallLimits::default();
    assert_eq!(limits.allowance(Some(120_000)), Some(2_048));
    assert_eq!(limits.allowance(Some(59_999)), Some(0));
    assert_eq!(limits.allowance(None), None);
    assert_eq!(
        tool_call_limit_message("run_code", 2_048, 2_049, 1_024),
        "run_code exceeded its limit of 2048 tool calls (1024 per minute of its timeout); \
call 2049 was not dispatched. The run_code program may contain an infinite loop. \
Check loop termination or split the work into smaller run_code calls."
    );
}

#[test]
fn json_string_truncation_respects_escapes_and_multibyte_text() {
    // Two quote bytes plus two asterisks fit a four-byte budget.
    assert_eq!(truncate_json_string_bytes("**", 4), "**");
    assert_eq!(truncate_json_string_bytes("***", 4), "**");
    // An escaped newline costs two bytes.
    assert_eq!(truncate_json_string_bytes("\n\nx", 4), "\n");
    // A three-byte character fits only when the budget allows it.
    assert_eq!(truncate_json_string_bytes("你", 4), "");
    assert_eq!(truncate_json_string_bytes("你", 5), "你");
}

#[test]
fn binding_names_are_validated_before_start() {
    let request = PtcRunRequest {
        program: "return 1".to_owned(),
        bindings: vec![dsh_ptc::binding_namespace("inspect", Vec::new())],
        cwd: Some(std::env::temp_dir()),
        timeout_ms: PtcTimeoutChoice::Default,
        ..PtcRunRequest::default()
    };
    let error = validate_bindings(&request, PtcProgramFormat::FunctionBody, "provider")
        .expect_err("reserved global");
    assert_eq!(
        error.message,
        "provider: reserved binding global \"inspect\""
    );
    assert_eq!(error.code, "PTC_RUNTIME_INVALID_ARGUMENT");

    let duplicate = PtcRunRequest {
        program: "return 1".to_owned(),
        bindings: vec![
            dsh_ptc::binding_namespace("tools", Vec::new()),
            dsh_ptc::binding_namespace("tools", Vec::new()),
        ],
        ..PtcRunRequest::default()
    };
    let error = validate_bindings(&duplicate, PtcProgramFormat::FunctionBody, "provider")
        .expect_err("duplicate global");
    assert_eq!(
        error.message,
        "provider: duplicate binding global \"tools\""
    );
    assert!(dsh_ptc::is_identifier("tools"));
    assert!(!dsh_ptc::is_identifier("1tools"));
    assert!(!dsh_ptc::is_identifier(""));
}

#[test]
fn the_output_ledger_charges_json_bytes() {
    let mut ledger = dsh_ptc::OutputLedger::new(8);
    assert!(ledger.admit(dsh_ptc::PtcOutput::Text("ab".to_owned())));
    // `"ab"` costs four bytes against the two-byte array; four remain, so a
    // second four-byte entry needs the separator and no longer fits.
    assert!(!ledger.admit(dsh_ptc::PtcOutput::Text("cd".to_owned())));
    assert!(ledger.truncated());
    let result = ledger.success(None);
    assert!(result.output_truncated);
    assert_eq!(result.output.len(), 1);
    assert!(result.value.is_none());
}
