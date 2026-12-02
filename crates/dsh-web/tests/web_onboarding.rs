//! Oracle-pinned contract tests for the onboarding / API-key gate: the
//! `credentials` namespace over a real credential store, the `settings`
//! namespace read that drives the Models page, the first-run readiness state
//! machine, and every fail-closed path a host without those providers takes.

use dsh_credentials::{
    CredentialInfo, CredentialProviderConfig, CredentialRef, CredentialsError,
    LocalCredentialProvider,
};
use dsh_settings::{NamespaceSpec, Schema, SettingsStore, SettingsStoreConfig};
use dsh_web::{
    CREDENTIAL_PROVIDER_ABSENT_MESSAGE, CredentialStore, CredentialsApi,
    DEEPSEEK_OFFICIAL_PROVIDER, DEEPSEEK_SETTINGS_NS, DEFAULT_DEEPSEEK_REFERENCE, ModelsJoin,
    ModelsStatus, OnboardingReadiness, OnboardingUnavailable, ProviderDirectoryEntry, ProviderRow,
    SETTINGS_PROVIDER_ABSENT_MESSAGE, SettingsView, WELCOME_NOTICE_VERSION, WebAuth,
    WebServerConfig, WebServerHandle, derive_key_ref, join_provider_directory, missing_credential,
    onboarding_readiness, provider_usable, start_server, welcome_notice_pending,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

async fn call(server: &WebServerHandle, endpoint: &str, args: Value) -> Value {
    let body = json!({
        "type": "client-request",
        "rpcId": "rpc-1",
        "method": endpoint,
        "payload": { "args": args },
    });
    let response = client()
        .post(format!("{}/api/{endpoint}", server.url()))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .expect("send");
    let text = response.text().await.expect("body");
    serde_json::from_str(&text).expect("json")
}

fn value_of(body: &Value) -> Value {
    assert_eq!(body["result"]["ok"], true, "{body}");
    body["result"]["value"].clone()
}

fn failure_of(body: &Value) -> (String, String, Value) {
    assert_eq!(body["result"]["ok"], false, "{body}");
    (
        body["result"]["error"]["code"]
            .as_str()
            .expect("code")
            .to_owned(),
        body["result"]["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned(),
        body["result"]["error"]["details"].clone(),
    )
}

/// The official route's settings namespace schema, as the adapter declares it.
fn deepseek_schema() -> Schema {
    Schema::object([
        (
            "apiKeyEnv",
            Schema::string()
                .volatile()
                .default(json!(DEFAULT_DEEPSEEK_REFERENCE)),
        ),
        (
            "models",
            Schema::array(Schema::string())
                .volatile()
                .default(json!(["deepseek-chat"])),
        ),
    ])
    .volatile()
}

struct Fixture {
    _dirs: Vec<TempDir>,
    server: WebServerHandle,
    credentials_path: std::path::PathBuf,
}

async fn fixture() -> Fixture {
    let dist = tempfile::tempdir().expect("dist");
    std::fs::write(dist.path().join("index.html"), "<html></html>").expect("index");
    let home = tempfile::tempdir().expect("home");
    let credentials_path = home.path().join(".credentials.yaml");
    let provider = LocalCredentialProvider::open(
        CredentialProviderConfig::for_path(&credentials_path).without_watch(),
    )
    .expect("provider");
    let store: Arc<dyn CredentialStore> = Arc::new(Mutex::new(provider));
    let settings = SettingsStore::open(
        SettingsStoreConfig::new(home.path(), "test")
            .with_namespace(NamespaceSpec::new(DEEPSEEK_SETTINGS_NS, deepseek_schema())),
    )
    .expect("settings");
    let server = start_server(
        WebServerConfig::loopback(dist.path(), WebAuth::Anonymous)
            .with_sessions(Arc::new(dsh_web::MemorySessions::new()))
            .with_credentials(CredentialsApi::with_store(store))
            .with_settings(SettingsView::with_store(Arc::new(Mutex::new(settings)))),
    )
    .await
    .expect("server");
    Fixture {
        _dirs: vec![dist, home],
        server,
        credentials_path,
    }
}

async fn bare_fixture() -> (TempDir, WebServerHandle) {
    let dist = tempfile::tempdir().expect("dist");
    std::fs::write(dist.path().join("index.html"), "<html></html>").expect("index");
    let server = start_server(
        WebServerConfig::loopback(dist.path(), WebAuth::Anonymous)
            .with_sessions(Arc::new(dsh_web::MemorySessions::new())),
    )
    .await
    .expect("server");
    (dist, server)
}

// ---------------------------------------------------------------------------
// The gate's join, exactly as the first-run page builds it
// ---------------------------------------------------------------------------

/// Join the Models page from the wire answers the step actually reads.
fn join_from_answers(describe: &Value, settings: &Value, reference: &str) -> ModelsJoin {
    let credential: CredentialInfo =
        serde_json::from_value(describe[reference].clone()).expect("credential info");
    let directory = vec![dsh_web::ConfigurableProvider {
        provider: DEEPSEEK_OFFICIAL_PROVIDER.to_owned(),
        display_name: "DeepSeek API".to_owned(),
        settings_ns: DEEPSEEK_SETTINGS_NS.to_owned(),
        settings_path: Vec::new(),
    }];
    let registered = vec![dsh_web::RegisteredProvider {
        id: DEEPSEEK_OFFICIAL_PROVIDER.to_owned(),
        name: "DeepSeek API".to_owned(),
    }];
    let rows: Vec<ProviderRow> = join_provider_directory(&registered, &directory)
        .into_iter()
        .map(|entry| ProviderRow {
            entry,
            api_key_env: Some(reference.to_owned()),
            credential: Some(credential.clone()),
            account_available: false,
        })
        .collect();
    ModelsJoin {
        status: ModelsStatus::Ready,
        error: None,
        credential_error: None,
        writable: settings["writable"].as_bool().unwrap_or(false),
        rows,
    }
}

// ---------------------------------------------------------------------------
// State transitions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_gate_opens_once_the_key_is_stored_and_closes_again_on_unset() {
    let fixture = fixture().await;
    let reference = DEFAULT_DEEPSEEK_REFERENCE;

    // First run: nothing stored, the reference is writable.
    let described = value_of(
        &call(
            &fixture.server,
            "credentials/describe",
            json!({ "refs": [reference] }),
        )
        .await,
    );
    assert_eq!(
        described,
        json!({ "DEEPSEEK_API_KEY": { "configured": false, "writable": true } })
    );
    let settings = value_of(&call(&fixture.server, "settings/describe", json!({})).await);
    assert_eq!(settings["writable"], true);
    let namespaces = settings["namespaces"].as_array().expect("namespaces");
    assert_eq!(namespaces.len(), 1);
    assert_eq!(namespaces[0]["ns"], "llm-deepseek");
    assert_eq!(namespaces[0]["value"]["apiKeyEnv"], "DEEPSEEK_API_KEY");
    assert_eq!(namespaces[0]["revision"], 0);
    assert_eq!(namespaces[0]["applies"], "live");

    let join = join_from_answers(&described, &settings, reference);
    assert_eq!(
        onboarding_readiness(&join),
        OnboardingReadiness::CredentialMissing
    );

    // The step stores the key through `credentials/set`.
    let stored = value_of(
        &call(
            &fixture.server,
            "credentials/set",
            json!({ "ref": reference, "value": "sk-first-run-key" }),
        )
        .await,
    );
    assert_eq!(stored, Value::Null);
    let document = std::fs::read_to_string(&fixture.credentials_path).expect("document");
    assert!(document.contains(reference), "{document}");
    assert!(document.contains("sk-first-run-key"), "{document}");

    // Presence is readable without the value; the preview is masked.
    let described = value_of(
        &call(
            &fixture.server,
            "credentials/describe",
            json!({ "refs": [reference] }),
        )
        .await,
    );
    let info = &described[reference];
    assert_eq!(info["configured"], true);
    assert_eq!(info["source"], "file");
    assert_eq!(info["writable"], true);
    let masked = info["masked"].as_str().expect("masked");
    assert!(masked.chars().all(|character| character == '•'), "{masked}");
    assert_eq!(masked.chars().count(), "sk-first-run-key".chars().count());

    // Gate open: the official route can now serve requests.
    let join = join_from_answers(&described, &settings, reference);
    assert_eq!(
        onboarding_readiness(&join),
        OnboardingReadiness::ProviderReady
    );
    assert_eq!(
        onboarding_readiness(&join).to_wire(),
        json!({ "kind": "provider-ready" })
    );

    // Removing the key closes the gate again.
    let unset = value_of(
        &call(
            &fixture.server,
            "credentials/unset",
            json!({ "ref": reference }),
        )
        .await,
    );
    assert_eq!(unset, Value::Null);
    let described = value_of(
        &call(
            &fixture.server,
            "credentials/describe",
            json!({ "refs": [reference] }),
        )
        .await,
    );
    assert_eq!(
        described,
        json!({ "DEEPSEEK_API_KEY": { "configured": false, "writable": true } })
    );
    let join = join_from_answers(&described, &settings, reference);
    assert_eq!(
        onboarding_readiness(&join),
        OnboardingReadiness::CredentialMissing
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_mounted_settings_provider_serves_the_namespace_read_and_revisioned_writes() {
    let fixture = fixture().await;
    let written = value_of(
        &call(
            &fixture.server,
            "settings/mutate",
            json!({
                "ns": DEEPSEEK_SETTINGS_NS,
                "ops": [{ "op": "set", "path": ["models"], "value": ["deepseek-reasoner"] }],
                "expectedRevision": 0,
            }),
        )
        .await,
    );
    assert_eq!(written["revision"], 1);
    assert_eq!(written["user"]["models"], json!(["deepseek-reasoner"]));
    assert_eq!(written["value"]["models"], json!(["deepseek-reasoner"]));

    // A stale fence is its own outcome, not a malformed request.
    let (code, message, details) = failure_of(
        &call(
            &fixture.server,
            "settings/mutate",
            json!({
                "ns": DEEPSEEK_SETTINGS_NS,
                "ops": [{ "op": "set", "path": ["models"], "value": ["stale"] }],
                "expectedRevision": 0,
            }),
        )
        .await,
    );
    assert_eq!(code, "settings/conflict");
    assert!(message.contains("changed since it was read"), "{message}");
    assert_eq!(
        details,
        json!({ "ns": DEEPSEEK_SETTINGS_NS, "expected": 0, "actual": 1 })
    );

    // An unknown namespace is the seam's refusal, not a transport failure.
    let (code, message, details) = failure_of(
        &call(
            &fixture.server,
            "settings/update",
            json!({ "ns": "nope", "patch": { "apiKeyEnv": "X" } }),
        )
        .await,
    );
    assert_eq!(code, "settings/rejected");
    assert!(message.contains("nope"), "{message}");
    assert_eq!(details, json!({ "ns": "nope" }));
    fixture.server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Invalid key requests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn invalid_key_requests_are_rejected_with_the_controller_refusals() {
    let fixture = fixture().await;
    let (code, message, details) = failure_of(
        &call(
            &fixture.server,
            "credentials/set",
            json!({ "ref": DEFAULT_DEEPSEEK_REFERENCE, "value": "" }),
        )
        .await,
    );
    assert_eq!(code, "gateway/bad-request");
    assert_eq!(message, "invalid payload for credentials.set");
    assert_eq!(details, json!({ "issues": [] }));

    let (code, message, _) = failure_of(
        &call(
            &fixture.server,
            "credentials/set",
            json!({ "ref": "not-a-ref", "value": "sk-1" }),
        )
        .await,
    );
    assert_eq!(code, "gateway/bad-request");
    assert_eq!(message, "invalid payload for credentials.set");

    let (code, message, _) = failure_of(
        &call(
            &fixture.server,
            "credentials/unset",
            json!({ "ref": "1BAD" }),
        )
        .await,
    );
    assert_eq!(code, "gateway/bad-request");
    assert_eq!(message, "invalid payload for credentials.unset");

    // The gateway's own descriptor check refuses unknown and missing fields.
    let (code, message, _) = failure_of(
        &call(
            &fixture.server,
            "credentials/set",
            json!({ "ref": "DEEPSEEK_API_KEY", "value": "sk-1", "extra": true }),
        )
        .await,
    );
    assert_eq!(code, "gateway/arguments-invalid");
    assert_eq!(
        message,
        "typert gateway: credentials/set: args fields do not match the descriptor: unexpected \"extra\""
    );

    // The stored document never received a rejected value.
    let document = std::fs::read_to_string(&fixture.credentials_path).unwrap_or_default();
    assert!(!document.contains("sk-1"), "{document}");
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn describe_is_bounded_and_never_returns_a_value() {
    let fixture = fixture().await;
    let mut too_many = Vec::new();
    for index in 0..=dsh_web::MAX_DESCRIBE_REFS {
        too_many.push(format!("KEY_{index}"));
    }
    let (code, message, _) = failure_of(
        &call(
            &fixture.server,
            "credentials/describe",
            json!({ "refs": too_many }),
        )
        .await,
    );
    assert_eq!(code, "gateway/bad-request");
    assert_eq!(message, "invalid payload for credentials.describe");

    value_of(
        &call(
            &fixture.server,
            "credentials/set",
            json!({ "ref": DEFAULT_DEEPSEEK_REFERENCE, "value": "sk-secret-value" }),
        )
        .await,
    );
    let described = call(
        &fixture.server,
        "credentials/describe",
        json!({ "refs": [DEFAULT_DEEPSEEK_REFERENCE] }),
    )
    .await;
    let text = described.to_string();
    assert!(!text.contains("sk-secret-value"), "{text}");
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_provider_write_refusal_is_credential_rejected_without_the_value() {
    struct Refusing;
    impl CredentialStore for Refusing {
        fn describe(&self, _reference: &CredentialRef) -> Result<CredentialInfo, CredentialsError> {
            Ok(CredentialInfo::unconfigured(false))
        }

        fn set(&self, _reference: &CredentialRef, _value: &str) -> Result<(), CredentialsError> {
            Err(CredentialsError::new(
                "CREDENTIALS_READ_ONLY",
                "credentials-local: the document is read-only",
            ))
        }

        fn unset(&self, _reference: &CredentialRef) -> Result<(), CredentialsError> {
            Ok(())
        }
    }
    let dir = tempfile::tempdir().expect("dist");
    std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_credentials(CredentialsApi::with_store(Arc::new(Refusing))),
    )
    .await
    .expect("server");
    let (code, message, details) = failure_of(
        &call(
            &server,
            "credentials/set",
            json!({ "ref": DEFAULT_DEEPSEEK_REFERENCE, "value": "sk-typed" }),
        )
        .await,
    );
    assert_eq!(code, "credential/rejected");
    assert_eq!(message, "credentials-local: the document is read-only");
    assert_eq!(details, json!({ "ref": DEFAULT_DEEPSEEK_REFERENCE }));
    assert!(!details.to_string().contains("sk-typed"));
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Fail-closed paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_host_without_providers_fails_closed_with_the_composition_diagnostics() {
    let (_dist, server) = bare_fixture().await;

    let (code, message, details) = failure_of(
        &call(
            &server,
            "credentials/describe",
            json!({ "refs": [DEFAULT_DEEPSEEK_REFERENCE] }),
        )
        .await,
    );
    assert_eq!(code, "gateway/internal");
    assert_eq!(message, CREDENTIAL_PROVIDER_ABSENT_MESSAGE);
    assert_eq!(details, json!({}));

    let (code, message, _) = failure_of(
        &call(
            &server,
            "credentials/set",
            json!({ "ref": DEFAULT_DEEPSEEK_REFERENCE, "value": "sk-1" }),
        )
        .await,
    );
    assert_eq!(code, "gateway/internal");
    assert_eq!(message, CREDENTIAL_PROVIDER_ABSENT_MESSAGE);

    let (code, _message, _) = failure_of(
        &call(
            &server,
            "credentials/unset",
            json!({ "ref": DEFAULT_DEEPSEEK_REFERENCE }),
        )
        .await,
    );
    assert_eq!(code, "gateway/internal");

    // The read of an uncomposed provider stays the documented empty view.
    assert_eq!(
        value_of(&call(&server, "settings/describe", json!({})).await),
        json!({ "writable": false, "hasDocument": true, "namespaces": [] })
    );

    // A write fails closed with the configuration API's own diagnostic.
    let (code, message, _) = failure_of(
        &call(
            &server,
            "settings/update",
            json!({ "ns": DEEPSEEK_SETTINGS_NS, "patch": { "apiKeyEnv": "X" } }),
        )
        .await,
    );
    assert_eq!(code, "gateway/internal");
    assert_eq!(message, SETTINGS_PROVIDER_ABSENT_MESSAGE);

    // The byte carrier is unexported, exactly like an unknown endpoint.
    let (code, message, details) = failure_of(
        &call(
            &server,
            "workspaceFiles/readBytes",
            json!({ "workspaceFileScopeId": "s", "path": "f", "options": {} }),
        )
        .await,
    );
    assert_eq!(code, "gateway/invocation-unavailable");
    assert_eq!(
        message,
        "typert gateway: workspaceFiles/readBytes: no active Remote method exports this endpoint"
    );
    assert_eq!(details, json!({ "endpoint": "workspaceFiles/readBytes" }));
    server.shutdown().await;
}

#[tokio::test]
async fn the_settings_namespace_write_is_refused_without_a_revision_fence_only_for_unknown_ids() {
    let (_dist, server) = bare_fixture().await;
    let (code, message, details) =
        failure_of(&call(&server, "settings/mutate", json!({ "ns": "", "ops": [] })).await);
    assert_eq!(code, "gateway/bad-request");
    assert_eq!(message, "invalid payload for settings.mutate");
    assert_eq!(details["issues"][0]["path"], json!(["ns"]));
    let (code, message, _) = failure_of(
        &call(
            &server,
            "settings/mutate",
            json!({ "ns": "x", "ops": "nope" }),
        )
        .await,
    );
    assert_eq!(code, "gateway/arguments-invalid");
    assert_eq!(
        message,
        "typert gateway: settings/mutate: args field \"ops\" must be an array of path operations"
    );
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// The gate projection, pinned directly against the oracle's cases
// ---------------------------------------------------------------------------

#[test]
fn the_join_and_gate_match_the_oracle_client_state_machine() {
    assert_eq!(
        derive_key_ref("deepseek-official"),
        "DEEPSEEK_OFFICIAL_API_KEY"
    );
    assert_eq!(derive_key_ref("minimax-cn"), "MINIMAX_CN_API_KEY");

    let entry = ProviderDirectoryEntry {
        provider: DEEPSEEK_OFFICIAL_PROVIDER.to_owned(),
        display_name: "DeepSeek".to_owned(),
        settings_ns: DEEPSEEK_SETTINGS_NS.to_owned(),
        settings_path: Vec::new(),
        active: true,
    };
    let missing = ProviderRow {
        entry: entry.clone(),
        api_key_env: Some(DEFAULT_DEEPSEEK_REFERENCE.to_owned()),
        credential: Some(CredentialInfo::unconfigured(true)),
        account_available: false,
    };
    let ready = ProviderRow {
        credential: Some(CredentialInfo::configured("file", None)),
        ..missing.clone()
    };
    assert!(!provider_usable(&missing));
    assert!(provider_usable(&ready));

    let join = ModelsJoin {
        status: ModelsStatus::Ready,
        writable: true,
        rows: vec![missing.clone()],
        ..ModelsJoin::default()
    };
    assert_eq!(
        onboarding_readiness(&join),
        OnboardingReadiness::CredentialMissing
    );
    let open = ModelsJoin {
        rows: vec![ready],
        ..join.clone()
    };
    assert_eq!(
        onboarding_readiness(&open).to_wire(),
        json!({ "kind": "provider-ready" })
    );
    let read_only = ModelsJoin {
        writable: false,
        ..join.clone()
    };
    assert_eq!(
        onboarding_readiness(&read_only),
        OnboardingReadiness::Unavailable(OnboardingUnavailable::SettingsReadOnly)
    );
    let failed = ModelsJoin {
        status: ModelsStatus::Error,
        ..ModelsJoin::default()
    };
    assert_eq!(
        onboarding_readiness(&failed).to_wire(),
        json!({ "kind": "unavailable", "reason": "load-failed" })
    );
    assert_eq!(
        onboarding_readiness(&ModelsJoin::default()),
        OnboardingReadiness::Loading
    );
    assert_eq!(
        onboarding_readiness(&ModelsJoin {
            status: ModelsStatus::Ready,
            ..ModelsJoin::default()
        }),
        OnboardingReadiness::AdapterAbsent
    );
}

#[test]
fn the_api_key_gate_and_the_welcome_notice_are_pinned() {
    let failure = missing_credential(DEFAULT_DEEPSEEK_REFERENCE);
    assert_eq!(failure.code, "MISSING_CREDENTIAL");
    assert_eq!(
        failure.message,
        "llm-deepseek: no API key for provider route \"deepseek-official\"; store DEEPSEEK_API_KEY through the credentials service (the web Models page writes it), or export DEEPSEEK_API_KEY in the launching environment"
    );
    assert!(welcome_notice_pending(&json!({})));
    assert!(!welcome_notice_pending(
        &json!({ "welcomeNoticeVersion": WELCOME_NOTICE_VERSION })
    ));
}
