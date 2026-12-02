//! Account state: mount-time issuer checks, unreadable records, the store
//! refresh, the projected JSON, and the deployment configuration refusals.

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use dsh_account::{
    AccountConfig, AccountErrorCode, AccountStatus, AccountUpdateType, DeepSeekAccount,
    DesktopPlatform, StoredGrant, browser_url, device_key, grant_key, inference_origin,
    login_origin, merge_cookies, platform_headers, platform_origin,
};
use dsh_credentials::{CredentialKey, CredentialRecord};
use serde_json::json;
use support::{MockTransport, ORIGIN, TestStore, client, config, mount};

#[test]
fn discards_a_grant_issued_by_another_platform_origin_at_mount() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &grant_key(),
        StoredGrant::new("foreign-token", "https://other.example").record(),
    );
    store.seed(
        &device_key(),
        dsh_account::DeviceRecord::generate().record(),
    );
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport.clone(), store.clone());
    assert_eq!(store.read(&grant_key()), None);
    assert!(
        store.read(&device_key()).is_some(),
        "device identity and API keys survive"
    );
    assert!(transport.requests().is_empty(), "no remote logout at mount");
    let state = futures_lite_block_on(account.state()).expect("state");
    assert_eq!(state.status, AccountStatus::SignedOut);
}

fn futures_lite_block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(future)
}

#[test]
fn refuses_to_mount_over_an_unreadable_account_record() {
    for record in [
        CredentialRecord::api_key(Some("wrong-kind".to_owned()), None),
        CredentialRecord::grant(json!({"version": 0, "token": "x", "issuer": ORIGIN})),
        CredentialRecord::grant(json!({"version": 1, "token": "", "issuer": ORIGIN})),
        CredentialRecord::grant(json!({"version": 1, "token": "x", "issuer": "not a url"})),
        CredentialRecord::grant(json!(null)),
    ] {
        let dir = tempfile::tempdir().expect("a temp dir");
        let store = TestStore::open(dir.path());
        store.seed(&grant_key(), record.clone());
        let transport = MockTransport::new(vec![]);
        let error = DeepSeekAccount::mount(config(), transport, store)
            .expect_err("an unreadable record fails the mount");
        assert_eq!(error.code, AccountErrorCode::Storage, "record {record:?}");
        assert_eq!(error.to_string(), "account: storage");
    }
}

#[tokio::test]
async fn reports_every_account_consumer_refusing_an_unreadable_record() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store.clone());
    // A record this build cannot read, written after the mount.
    store.seed(
        &grant_key(),
        CredentialRecord::api_key(Some("wrong-kind".to_owned()), None),
    );
    for error in [
        account.state().await.expect_err("state fails"),
        account
            .resolve_request_credential("https://inference.example.test/v1")
            .await
            .expect_err("resolution fails"),
        account
            .sign_out(&client("en"))
            .await
            .expect_err("sign-out fails"),
    ] {
        assert_eq!(error.code, AccountErrorCode::Storage);
        assert_eq!(error.to_string(), "account: storage");
    }
}

#[tokio::test]
async fn a_store_failure_on_the_state_read_is_the_storage_failure() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store.clone());
    assert_eq!(
        account.state().await.expect("state").status,
        AccountStatus::SignedOut
    );
    store.fail_reads(true);
    let error = account.state().await.expect_err("the read fails");
    assert_eq!(error.code, AccountErrorCode::Storage);
    assert_eq!(error.to_string(), "account: storage");
}

#[tokio::test]
async fn a_credential_change_refreshes_the_state_and_notifies_the_subscriber() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store.clone());
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    let states = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&states);
    let _subscription = account.on_update(Arc::new(move |update| {
        counter.fetch_add(1, Ordering::AcqRel);
        sink.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(update);
    }));

    store.seed(
        &grant_key(),
        StoredGrant::new("external-token", ORIGIN).record(),
    );
    account.notify_credentials_changed();
    assert_eq!(seen.load(Ordering::Acquire), 1);
    let updates = states
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(updates[0].r#type, AccountUpdateType::CredentialsChanged);
    assert_eq!(updates[0].state.status, AccountStatus::CredentialStored);
    assert_eq!(
        account.state().await.expect("state").status,
        AccountStatus::CredentialStored
    );

    // Removing the record outside this service is observed the same way.
    store.remove(&grant_key());
    account.notify_credentials_changed();
    assert_eq!(
        account.state().await.expect("state").status,
        AccountStatus::SignedOut
    );
}

#[tokio::test]
async fn describes_the_record_and_the_grant_without_exposing_the_value() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store.clone());
    let described = account.describe_record().expect("a description");
    assert!(!described.configured);
    assert!(account.describe_grant().expect("no grant").is_none());

    store.seed(
        &grant_key(),
        StoredGrant::new("described-token", ORIGIN).record(),
    );
    let described = account.describe_record().expect("a description");
    assert!(described.configured);
    assert_eq!(described.kind, Some(dsh_credentials::RecordKind::Grant));
    let grant = account.describe_grant().expect("a grant").expect("stored");
    assert_eq!(grant.token, "described-token");
    assert_eq!(grant.issuer, ORIGIN);
    assert_eq!(account.callback_path(), "/oauth/callback");
}

#[tokio::test]
async fn tracks_running_work_and_keeps_the_callback_path_stable() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store);
    assert!(!account.has_running_account_tasks());
    let report = account.register_running_task_report(Arc::new(|| true));
    assert!(account.has_running_account_tasks());
    drop(report);
    assert!(!account.has_running_account_tasks());
    assert_eq!(account.callback_path(), "/oauth/callback");
}

#[tokio::test]
async fn projects_the_safe_account_state_as_the_remote_namespace_expects() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store);
    let view = account.state().await.expect("state");
    assert_eq!(
        serde_json::to_value(&view).expect("a projection"),
        json!({
            "status": "signed-out",
            "links": {
                "usageUrl": format!("{ORIGIN}/usage"),
                "topUpUrl": format!("{ORIGIN}/top_up"),
            },
            "attempt": null,
        })
    );
}

#[test]
fn validates_the_deployment_configuration() {
    assert_eq!(
        platform_origin("http://127.0.0.1:8081", true, "platformOrigin").expect("loopback"),
        "http://127.0.0.1:8081"
    );
    assert!(platform_origin("http://127.0.0.1:8081", false, "platformOrigin").is_err());
    assert!(platform_origin("http://example.com", true, "platformOrigin").is_err());
    assert!(platform_origin("https://user@example.com", false, "platformOrigin").is_err());
    assert!(platform_origin("https://example.com/path", false, "platformOrigin").is_err());
    assert!(platform_origin("https://example.com?q=1", false, "platformOrigin").is_err());
    assert!(platform_origin("https://example.com#f", false, "platformOrigin").is_err());
    assert!(platform_origin("not a url", false, "platformOrigin").is_err());

    assert_eq!(
        inference_origin("https://api.deepseek.com").expect("an origin"),
        "https://api.deepseek.com"
    );
    for invalid in [
        "ftp://api.example",
        "https://user:password@api.example",
        "https://api.example/path",
        "https://api.example/?query=1",
        "https://api.example/#fragment",
    ] {
        let error = inference_origin(invalid).expect_err("refused");
        assert_eq!(
            error.to_string(),
            "account: inferenceOrigin must be an HTTP(S) origin without credentials, path, \
             query or fragment"
        );
    }

    let base = AccountConfig::for_platform_origin(ORIGIN);
    for config in [
        base.clone().with_request_timeout_ms(0),
        base.clone().with_request_timeout_ms(120_001),
        base.clone().with_attempt_timeout_ms(0),
        base.clone().with_logout_retries(6, 1),
        base.clone().with_logout_retries(0, 0),
    ] {
        let error = config.resolve().expect_err("out of range");
        assert_eq!(error.code, AccountErrorCode::Config);
    }
    base.resolve()
        .expect("the baseline configuration validates");
}

#[test]
fn restricts_browser_destinations_to_the_configured_origin_and_path() {
    assert_eq!(
        browser_url(
            &format!("{ORIGIN}/dsh/authorize?authorize_id=test"),
            ORIGIN,
            "/dsh/authorize",
            false,
        )
        .expect("a platform page"),
        format!("{ORIGIN}/dsh/authorize?authorize_id=test")
    );
    for (value, path) in [
        (
            "https://evil.test/dsh/authorized".to_owned(),
            "/dsh/authorized",
        ),
        (format!("{ORIGIN}/other"), "/dsh/authorized"),
        ("not a url".to_owned(), "/dsh/authorized"),
        (
            format!("{ORIGIN}/dsh/authorized#fragment"),
            "/dsh/authorized",
        ),
        (format!("{ORIGIN}/dsh/authorized"), "/dsh/authorize"),
    ] {
        let error = browser_url(&value, ORIGIN, path, false).expect_err("refused");
        assert_eq!(error.code, AccountErrorCode::Protocol);
    }
    // A development proxy maps any HTTPS page onto the configured origin.
    assert_eq!(
        browser_url(
            "https://platform.deepseek.com/dsh/authorized?result=a%2Fb",
            ORIGIN,
            "/dsh/authorized",
            true,
        )
        .expect("a mapped page"),
        format!("{ORIGIN}/dsh/authorized?result=a%2Fb")
    );
}

#[test]
fn accepts_only_an_explicit_port_loopback_login_origin() {
    assert_eq!(
        login_origin("http://localhost:8081").expect("loopback"),
        "http://localhost:8081"
    );
    assert_eq!(
        login_origin("http://127.0.0.1:8081/").expect("loopback"),
        "http://127.0.0.1:8081"
    );
    assert_eq!(
        login_origin("http://[::1]:8081").expect("loopback"),
        "http://[::1]:8081"
    );
    for invalid in [
        "https://localhost:8081",
        "http://example.com:8081",
        "http://127.0.0.1.evil.test:8081",
        "http://127.0.0.1:0",
        "http://127.0.0.1:99999",
        "http://127.0.0.1",
        "http://127.0.0.1:8081/path",
        "not a url",
    ] {
        assert!(login_origin(invalid).is_err(), "{invalid} must be refused");
    }
}

#[test]
fn validates_deployment_headers_and_merges_cookies_by_name() {
    let mut reserved = BTreeMap::new();
    reserved.insert("Authorization".to_owned(), "Bearer secret".to_owned());
    assert_eq!(
        platform_headers(&reserved)
            .expect_err("reserved")
            .to_string(),
        "account: requestHeaders contains a reserved or duplicate header"
    );
    let mut malformed = BTreeMap::new();
    malformed.insert("x-deployment".to_owned(), "line\nbreak".to_owned());
    assert_eq!(
        platform_headers(&malformed)
            .expect_err("malformed")
            .to_string(),
        "account: requestHeaders contains an invalid header"
    );
    let mut accepted = BTreeMap::new();
    accepted.insert("X-Deployment".to_owned(), " value ".to_owned());
    let headers = platform_headers(&accepted).expect("accepted");
    assert_eq!(headers["x-deployment"], "value");

    let mut request = BTreeMap::new();
    request.insert("Cookie".to_owned(), "base=1; keep=2".to_owned());
    let mut overlay = BTreeMap::new();
    overlay.insert("cookie".to_owned(), "keep=3; account=4".to_owned());
    let mut configuration = config().with_request_headers(request);
    configuration = configuration.with_account_request_headers(overlay);
    let resolved = configuration.resolve().expect("valid headers");
    assert_eq!(
        resolved.account_request_headers["cookie"],
        "base=1; keep=3; account=4"
    );
    assert_eq!(merge_cookies("a=1", "b=2"), "a=1; b=2");
}

#[test]
fn keeps_the_platform_client_headers_a_desktop_composition_reports() {
    let mut configuration = config().with_desktop_platform(DesktopPlatform::Win32);
    configuration = configuration.with_loopback_http(true);
    let resolved = configuration.resolve().expect("a desktop deployment");
    assert_eq!(resolved.desktop_platform, Some(DesktopPlatform::Win32));
}

#[tokio::test]
async fn keeps_the_record_address_stable_for_every_account_consumer() {
    assert_eq!(
        grant_key(),
        CredentialKey::parse("deepseek-account-platform/default").expect("a key")
    );
    assert_eq!(
        device_key(),
        CredentialKey::parse("deepseek-account-platform/device").expect("a key")
    );
    let dir = tempfile::tempdir().expect("a temp dir");
    let store: Arc<TestStore> = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store);
    assert_eq!(
        account.state().await.expect("state").status,
        AccountStatus::SignedOut
    );
}
