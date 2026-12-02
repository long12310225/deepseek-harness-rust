//! The browser sign-in: the initialization, the callback, the exchange, the
//! committed records, and every way an attempt ends without a grant.

mod support;

use dsh_account::{
    AccountErrorCode, AccountStatus, DeviceRecord, HttpMethod, LoginSource, SignInPhase,
    StoredGrant, device_key, grant_key,
};
use dsh_credentials::CredentialRecord;
use serde_json::json;
use support::{
    CALLBACK_ORIGIN, INFERENCE_ORIGIN, MockTransport, ORIGIN, Reply, TestStore, business_failure,
    client, config, exchange, initialization, mount, until,
};

#[tokio::test]
async fn signs_in_through_the_browser_and_commits_the_grant_and_device() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![
        initialization("authorize-1", 600.0),
        exchange("dsh_mock_signin"),
    ]);
    let account = mount(config(), transport.clone(), store.clone());
    assert_eq!(
        account.state().await.expect("state").status,
        AccountStatus::SignedOut
    );

    let state = account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt starts");
    let attempt = state.attempt.clone().expect("an attempt is reported");
    assert_eq!(attempt.phase, SignInPhase::WaitingBrowser);
    assert_eq!(
        attempt.authorize_url.as_deref(),
        Some(format!("{ORIGIN}/dsh/authorize?authorize_id=authorize-1").as_str())
    );
    assert!(attempt.expires_at.is_some_and(|at| at > 0));

    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    let init = &requests[0];
    assert_eq!(init.method, HttpMethod::Post);
    assert_eq!(init.url, format!("{ORIGIN}/auth-api/v0/dsh/auth_init"));
    assert_eq!(init.headers["content-type"], "application/json");
    assert!(!init.headers.contains_key("authorization"));
    assert_eq!(init.headers["x-client-bundle-id"], "");
    assert_eq!(init.headers["x-client-platform"], "web");
    assert_eq!(init.headers["x-client-version"], "1.2.3");
    assert_eq!(init.headers["x-client-locale"], "en_US");
    assert_eq!(init.headers["x-client-timezone-offset"], "28800");
    let init_body = init.json_body().expect("an initialization body");
    assert_eq!(init_body["code_challenge_method"], "S256");
    assert_eq!(
        init_body["redirect_uri"],
        format!("{CALLBACK_ORIGIN}/oauth/callback")
    );
    assert_eq!(init_body["locale"], "en_US");
    assert_eq!(init_body["login_source"], "desktop");
    let challenge = init_body["code_challenge"].as_str().expect("a challenge");
    assert_eq!(challenge.len(), 43);
    let state_param = init_body["state"].as_str().expect("a state value");
    assert_eq!(state_param.len(), 43);

    let reply = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    assert_eq!(reply.status, 302);
    assert_eq!(reply.headers["cache-control"], "no-store");
    assert_eq!(
        reply.headers["location"],
        format!("{ORIGIN}/dsh/authorized?result=a%2Fb&locale=zh_CN&login_source=desktop")
    );

    let exchange_requests = transport.requests_to("/auth_exchange");
    assert_eq!(exchange_requests.len(), 1);
    let exchange_body = exchange_requests[0].json_body().expect("an exchange body");
    assert_eq!(exchange_body["code"], "the-code");
    let verifier = exchange_body["code_verifier"].as_str().expect("a verifier");
    assert_eq!(challenge, dsh_account::code_challenge(verifier));
    assert_eq!(
        exchange_body["redirect_uri"],
        format!("{CALLBACK_ORIGIN}/oauth/callback")
    );
    let device = store.read(&device_key()).expect("a device record");
    let device_id = device.payload().expect("a payload")["id"]
        .as_str()
        .expect("a device id")
        .to_owned();
    assert!(uuid::Uuid::parse_str(&device_id).is_ok());
    assert_eq!(exchange_body["device_id"], device_id);
    assert_eq!(
        exchange_body["device_model"],
        support::fixed_device().model.as_str()
    );
    assert_eq!(exchange_body["os_version"], "test 1.0");

    assert_eq!(
        store.read(&grant_key()),
        Some(CredentialRecord::grant(json!({
            "version": 1,
            "token": "dsh_mock_signin",
            "issuer": ORIGIN,
        })))
    );
    let document = store.document();
    assert!(document.contains("deepseek-account-platform/default"));
    assert!(document.contains("deepseek-account-platform/device"));
    assert!(document.contains("dsh_mock_signin"));

    let state = account.state().await.expect("state");
    assert_eq!(state.status, AccountStatus::CredentialStored);
    assert_eq!(
        state.attempt.expect("an attempt").phase,
        SignInPhase::Succeeded
    );
    assert_eq!(state.links.usage_url, format!("{ORIGIN}/usage"));
    assert_eq!(state.links.top_up_url, format!("{ORIGIN}/top_up"));
}

#[tokio::test]
async fn joins_the_attempt_already_running_instead_of_initializing_twice() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![initialization("authorize-1", 600.0)]);
    let account = mount(config(), transport.clone(), store);

    let first = account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Web)
        .await
        .expect("the attempt starts");
    let second = account
        .start_sign_in(&client("zh-CN"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt is joined");
    assert_eq!(
        first.attempt.as_ref().expect("an attempt").id,
        second.attempt.as_ref().expect("an attempt").id
    );
    assert_eq!(transport.requests_to("/auth_init").len(), 1);
    // A joining caller never replaces the initiating attempt's metadata.
    let init_body = transport.bodies_to("/auth_init").remove(0);
    assert_eq!(init_body["login_source"], "web");
    assert_eq!(init_body["locale"], "en_US");
}

#[tokio::test]
async fn refuses_a_callback_the_user_withdrew_or_that_never_belonged_to_the_attempt() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![
        initialization("authorize-1", 600.0),
        exchange("dsh_mock_signin"),
    ]);
    let account = mount(config(), transport.clone(), store.clone());
    let state = account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Web)
        .await
        .expect("the attempt starts");
    let attempt = state.attempt.expect("an attempt");

    // The user closed the consent page: the browser returns no code.
    let withdrawn = account
        .handle_callback(
            "GET",
            &format!(
                "{CALLBACK_ORIGIN}/oauth/callback?error=access_denied&state={}",
                "x"
            ),
        )
        .await;
    assert_eq!(withdrawn.status, 400);
    assert_eq!(withdrawn.body, "");
    // A state the attempt never minted.
    let init_body = transport.bodies_to("/auth_init").remove(0);
    let state_param = init_body["state"].as_str().expect("a state value");
    let forged = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state=forged"),
        )
        .await;
    assert_eq!(forged.status, 400);
    // Another authority, another path, and a non-GET method.
    assert_eq!(
        account
            .handle_callback("GET", "http://127.0.0.1:4999/oauth/callback?code=c&state=s")
            .await
            .status,
        dsh_account::callback::NOT_HANDLED
    );
    assert_eq!(
        account
            .handle_callback(
                "GET",
                &format!("{CALLBACK_ORIGIN}/elsewhere?code=c&state={state_param}")
            )
            .await
            .status,
        dsh_account::callback::NOT_HANDLED
    );
    assert_eq!(
        account
            .handle_callback(
                "POST",
                &format!("{CALLBACK_ORIGIN}/oauth/callback?code=c&state={state_param}")
            )
            .await
            .status,
        400
    );
    // Nothing was exchanged, and the attempt still waits for its browser.
    assert!(transport.requests_to("/auth_exchange").is_empty());
    assert_eq!(
        account
            .state()
            .await
            .expect("state")
            .attempt
            .expect("an attempt")
            .phase,
        SignInPhase::WaitingBrowser
    );

    // Cancelling, then returning: the late callback never signs the user in.
    let cancelled = account.cancel_sign_in(&attempt.id).await.expect("cancel");
    assert_eq!(
        cancelled.attempt.expect("an attempt").phase,
        SignInPhase::Cancelled
    );
    let late = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    assert_eq!(late.status, 410);
    assert!(transport.requests_to("/auth_exchange").is_empty());
    assert_eq!(store.read(&grant_key()), None);
    until(|| !transport.requests_to("/auth_cancel").is_empty()).await;
}

#[tokio::test]
async fn expires_an_attempt_whose_initialization_outlives_its_deadline() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![initialization("authorize-1", 600.0).delayed(40)]);
    let account = mount(
        config().with_attempt_timeout_ms(10),
        transport.clone(),
        store.clone(),
    );

    let state = account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt settles");
    let attempt = state.attempt.expect("an attempt");
    assert_eq!(attempt.phase, SignInPhase::Expired);
    assert_eq!(attempt.error_code, Some(AccountErrorCode::Expired));
    assert_eq!(attempt.authorize_url, None);
    assert_eq!(state.status, AccountStatus::SignedOut);
    // Initialization never settled, so Platform has no authorize id to cancel.
    assert!(transport.requests_to("/auth_exchange").is_empty());
    assert_eq!(store.read(&grant_key()), None);
}

#[tokio::test]
async fn expires_the_browser_wait_and_cancels_the_platform_attempt() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![initialization("authorize-1", 0.01)]);
    let account = mount(config(), transport.clone(), store.clone());
    let state = account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt starts");
    assert_eq!(
        state.attempt.expect("an attempt").phase,
        SignInPhase::WaitingBrowser
    );
    let init_body = transport.bodies_to("/auth_init").remove(0);
    let state_param = init_body["state"]
        .as_str()
        .expect("a state value")
        .to_owned();
    let verifier_free_body = init_body["code_challenge"].as_str().expect("a challenge");

    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let late = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    assert_eq!(late.status, 410);
    assert!(transport.requests_to("/auth_exchange").is_empty());
    assert_eq!(store.read(&grant_key()), None);
    let state = account.state().await.expect("state");
    assert_eq!(state.status, AccountStatus::SignedOut);
    let attempt = state.attempt.expect("an attempt");
    assert_eq!(attempt.phase, SignInPhase::Expired);
    assert_eq!(attempt.error_code, Some(AccountErrorCode::Expired));
    assert!(!verifier_free_body.is_empty());

    until(|| !transport.requests_to("/auth_cancel").is_empty()).await;
    let cancel = transport.bodies_to("/auth_cancel").remove(0);
    assert_eq!(cancel["authorize_id"], "authorize-1");
    assert_eq!(cancel["code_verifier"].as_str().map(str::len), Some(43));
    assert!(transport.requests_to("/auth_exchange").is_empty());
}

#[tokio::test]
async fn never_stores_an_exchange_that_settles_after_the_deadline() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![
        initialization("authorize-1", 0.02),
        exchange("dsh_mock_late").delayed(80),
    ]);
    let account = mount(config(), transport.clone(), store.clone());
    account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt starts");
    let init_body = transport.bodies_to("/auth_init").remove(0);
    let state_param = init_body["state"]
        .as_str()
        .expect("a state value")
        .to_owned();

    let reply = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    // A native client keeps its own login surface; the browser tab gets a page.
    assert_eq!(reply.status, 204);
    assert_eq!(store.read(&grant_key()), None);
    let attempt = account
        .state()
        .await
        .expect("state")
        .attempt
        .expect("an attempt");
    assert_eq!(attempt.phase, SignInPhase::Expired);
    assert_eq!(attempt.error_code, Some(AccountErrorCode::Expired));
    until(|| !transport.requests_to("/auth_cancel").is_empty()).await;
}

#[tokio::test]
async fn answers_the_browser_failure_page_and_never_stores_a_rejected_exchange() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![
        initialization("authorize-1", 600.0),
        Reply::body(business_failure(17)),
    ]);
    let account = mount(config(), transport.clone(), store.clone());
    account
        .start_sign_in(&client("zh-CN"), CALLBACK_ORIGIN, LoginSource::Web)
        .await
        .expect("the attempt starts");
    let init_body = transport.bodies_to("/auth_init").remove(0);
    assert_eq!(init_body["locale"], "zh_CN");
    let state_param = init_body["state"]
        .as_str()
        .expect("a state value")
        .to_owned();

    let reply = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.headers["content-type"], "text/html; charset=utf-8");
    assert!(
        reply
            .body
            .contains("登录失败，请关闭此标签页并在原页面重试。")
    );
    assert!(reply.body.contains("<html lang=\"zh-CN\">"));
    assert!(reply.headers.contains_key("content-security-policy"));
    let state = account.state().await.expect("state");
    assert_eq!(state.status, AccountStatus::SignedOut);
    let attempt = state.attempt.expect("an attempt");
    assert_eq!(attempt.phase, SignInPhase::Failed);
    assert_eq!(attempt.error_code, Some(AccountErrorCode::Protocol));
    assert_eq!(store.read(&grant_key()), None);
}

#[tokio::test]
async fn rejects_an_invalid_initialization_and_an_invalid_exchange_token() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![
        Reply::data(
            json!({"authorize_url": format!("{ORIGIN}/dsh/authorize"), "authorize_id": null, "expires_in": 600}),
        ),
        initialization("authorize-1", 600.0),
        Reply::data(
            json!({"token": ["not", "a", "string"], "authorized_url": format!("{ORIGIN}/dsh/authorized")}),
        ),
    ]);
    let account = mount(config(), transport.clone(), store.clone());

    let state = account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt settles");
    let attempt = state.attempt.expect("an attempt");
    assert_eq!(attempt.phase, SignInPhase::Failed);
    assert_eq!(attempt.error_code, Some(AccountErrorCode::Protocol));

    account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Web)
        .await
        .expect("the next attempt starts");
    let init_body = transport.bodies_to("/auth_init").remove(1);
    let state_param = init_body["state"]
        .as_str()
        .expect("a state value")
        .to_owned();
    let reply = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    assert_eq!(reply.status, 200);
    assert!(reply.body.contains("Sign-in failed."));
    assert_eq!(store.read(&grant_key()), None);
}

#[tokio::test]
async fn reports_a_commit_failure_without_redirecting_to_success() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![
        initialization("authorize-1", 600.0),
        exchange("dsh_mock_signin"),
    ]);
    let account = mount(config(), transport.clone(), store.clone());
    account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt starts");
    let state_param = transport.bodies_to("/auth_init").remove(0)["state"]
        .as_str()
        .expect("a state value")
        .to_owned();
    store.fail_writes(true);

    let reply = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    assert_eq!(reply.status, 204);
    let attempt = account
        .state()
        .await
        .expect("state")
        .attempt
        .expect("an attempt");
    assert_eq!(attempt.phase, SignInPhase::Failed);
    assert_eq!(attempt.error_code, Some(AccountErrorCode::Storage));
    assert_eq!(
        account.state().await.expect("state").status,
        AccountStatus::SignedOut
    );
}

#[tokio::test]
async fn rejects_a_device_record_of_the_wrong_kind_before_exchanging() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &device_key(),
        CredentialRecord::api_key(Some("wrong-kind".to_owned()), None),
    );
    let transport = MockTransport::new(vec![initialization("authorize-1", 600.0)]);
    let account = mount(config(), transport.clone(), store);
    account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt starts");
    let state_param = transport.bodies_to("/auth_init").remove(0)["state"]
        .as_str()
        .expect("a state value")
        .to_owned();
    let reply = account
        .handle_callback(
            "GET",
            &format!("{CALLBACK_ORIGIN}/oauth/callback?code=the-code&state={state_param}"),
        )
        .await;
    assert_eq!(reply.status, 204);
    assert!(transport.requests_to("/auth_exchange").is_empty());
    let attempt = account
        .state()
        .await
        .expect("state")
        .attempt
        .expect("an attempt");
    assert_eq!(attempt.error_code, Some(AccountErrorCode::Storage));
}

#[tokio::test]
async fn refuses_a_callback_origin_that_is_not_loopback_and_a_closed_service() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport.clone(), store);

    for origin in [
        "https://example.com",
        "http://example.com:8080",
        "http://127.0.0.1:8080/path",
        "http://127.0.0.1",
    ] {
        let error = account
            .start_sign_in(&client("en"), origin, LoginSource::Web)
            .await
            .expect_err("the origin is refused");
        assert_eq!(error.code, AccountErrorCode::Protocol);
        assert_eq!(error.to_string(), "account: protocol");
    }
    assert!(transport.requests().is_empty());

    account.close().await;
    let error = account
        .start_sign_in(&client("en"), CALLBACK_ORIGIN, LoginSource::Web)
        .await
        .expect_err("a closed service refuses");
    assert_eq!(error.code, AccountErrorCode::Protocol);
    let error = account
        .sign_out(&client("en"))
        .await
        .expect_err("a closed service refuses sign-out");
    assert_eq!(error.code, AccountErrorCode::Protocol);
}

#[tokio::test]
async fn never_sends_a_grant_to_the_official_api_from_a_development_issuer() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &grant_key(),
        StoredGrant::new("test-account-token", ORIGIN).record(),
    );
    let transport = MockTransport::new(vec![]);
    let account = mount(config(), transport, store);
    assert!(
        account
            .resolve_request_credential("https://api.deepseek.com/v1")
            .await
            .expect("no credential")
            .is_none()
    );
    assert!(
        account
            .resolve_request_credential(INFERENCE_ORIGIN)
            .await
            .expect("a credential")
            .is_some()
    );
}

#[tokio::test]
async fn keeps_the_wire_locale_reduction_for_the_callback_page() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![initialization("authorize-1", 600.0)]);
    let account = mount(config(), transport.clone(), store);
    account
        .start_sign_in(&client("zh_TW"), CALLBACK_ORIGIN, LoginSource::Desktop)
        .await
        .expect("the attempt starts");
    assert_eq!(
        transport.bodies_to("/auth_init").remove(0)["locale"],
        "zh_CN"
    );
    assert!(DeviceRecord::parse(&json!({"id": "not-a-uuid"})).is_err());
}
