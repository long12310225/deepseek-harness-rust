//! Sign-out: local removal first, bounded remote revocation second, and the
//! withdrawal signal every released credential carries.

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dsh_account::{
    AccountErrorCode, AccountStatus, DeviceRecord, HttpMethod, SignInPhase, StoredGrant,
    device_key, grant_key,
};
use dsh_credentials::CredentialRecord;
use serde_json::json;
use support::{MockTransport, ORIGIN, Reply, TestStore, client, config, mount, until};

const CREDENTIAL_URL: &str = "https://inference.example.test/v1/messages";

fn seeded(store: &TestStore) {
    store.seed(
        &grant_key(),
        StoredGrant::new("test-platform-grant", ORIGIN).record(),
    );
    store.seed(&device_key(), DeviceRecord::generate().record());
}

#[tokio::test]
async fn removes_the_grant_then_revokes_the_captured_token_and_keeps_the_device() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport.clone(), store.clone());

    let state = account
        .sign_out(&client("en"))
        .await
        .expect("the sign-out settles");
    assert_eq!(state.status, AccountStatus::SignedOut);
    assert_eq!(store.read(&grant_key()), None);
    assert!(
        store.read(&device_key()).is_some(),
        "device identity survives sign-out"
    );

    until(|| !transport.requests_to("/users/logout").is_empty()).await;
    let logout = transport.requests_to("/users/logout");
    assert_eq!(logout.len(), 1);
    assert_eq!(logout[0].method, HttpMethod::Post);
    assert_eq!(logout[0].url, format!("{ORIGIN}/auth-api/v0/users/logout"));
    assert_eq!(logout[0].headers["x-dsh-auth-token"], "test-platform-grant");
    assert_eq!(logout[0].headers["x-client-version"], "1.2.3");
    assert_eq!(logout[0].headers["x-client-locale"], "en_US");
    assert_eq!(logout[0].headers["x-client-timezone-offset"], "28800");
}

#[tokio::test]
async fn withdraws_released_credentials_after_its_listeners_ran() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport, store.clone());
    let credential = account
        .resolve_request_credential(CREDENTIAL_URL)
        .await
        .expect("a credential")
        .expect("a stored grant");
    assert_eq!(
        credential.headers["x-dsh-auth-token"],
        "test-platform-grant"
    );
    assert!(!credential.revoked.is_revoked());

    let observed = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&observed);
    let signal = credential.revoked.clone();
    let _subscription = account.on_signed_out(Arc::new(move || {
        sink.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(signal.is_revoked());
        Ok(())
    }));

    account
        .sign_out(&client("en"))
        .await
        .expect("the sign-out settles");
    assert_eq!(
        *observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![false],
        "listeners run before the signal aborts"
    );
    assert!(credential.revoked.is_revoked());

    // The next sign-in releases its credential on a signal of its own.
    store.seed(
        &grant_key(),
        StoredGrant::new("next-platform-grant", ORIGIN).record(),
    );
    let next = account
        .resolve_request_credential(CREDENTIAL_URL)
        .await
        .expect("a credential")
        .expect("a stored grant");
    assert!(!next.revoked.is_revoked());
    assert_ne!(next.revoked, credential.revoked);
}

#[tokio::test]
async fn withdraws_released_credentials_when_a_signed_out_listener_fails() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport, store);
    let credential = account
        .resolve_request_credential(CREDENTIAL_URL)
        .await
        .expect("a credential")
        .expect("a stored grant");
    let _subscription = account.on_signed_out(Arc::new(|| Err("listener failed".to_owned())));

    let error = account
        .sign_out(&client("en"))
        .await
        .expect_err("the listener failure reaches the caller");
    assert_eq!(error.to_string(), "listener failed");
    assert!(credential.revoked.is_revoked());
}

#[tokio::test]
async fn bounds_failed_revocations_without_restoring_the_grant() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::fails());
    let account = mount(
        config().with_logout_retries(5, 1),
        transport.clone(),
        store.clone(),
    );

    let state = account
        .sign_out(&client("en"))
        .await
        .expect("a remote failure never reaches sign-out");
    assert_eq!(state.status, AccountStatus::SignedOut);
    until(|| transport.requests_to("/users/logout").len() >= 6).await;
    // The first request plus five retries, all carrying the captured token.
    assert_eq!(transport.requests_to("/users/logout").len(), 6);
    for request in transport.requests_to("/users/logout") {
        assert_eq!(request.headers["x-dsh-auth-token"], "test-platform-grant");
    }
    assert_eq!(store.read(&grant_key()), None);
}

#[tokio::test]
async fn stops_retrying_once_platform_accepts_the_logout() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::new(vec![Reply::status(500), Reply::data(json!(null))]);
    let account = mount(config().with_logout_retries(5, 1), transport.clone(), store);
    account
        .sign_out(&client("en"))
        .await
        .expect("the sign-out settles");
    until(|| transport.requests_to("/users/logout").len() >= 2).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(transport.requests_to("/users/logout").len(), 2);
}

#[tokio::test]
async fn rejects_a_foreign_issuer_on_sign_out_and_keeps_it_stored() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport.clone(), store.clone());
    // A record written after mount is refused by sign-out, not deleted by it.
    store.seed(
        &grant_key(),
        StoredGrant::new("real-token", "https://other.example").record(),
    );
    let error = account
        .sign_out(&client("en"))
        .await
        .expect_err("a foreign grant is refused");
    assert_eq!(error.code, AccountErrorCode::Protocol);
    assert_eq!(error.to_string(), "account: protocol");
    assert!(store.read(&grant_key()).is_some());
    assert!(transport.requests().is_empty());
}

#[tokio::test]
async fn rejects_sign_out_of_an_unreadable_record() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport, store.clone());
    store.seed(&grant_key(), CredentialRecord::grant(json!({"version": 0})));
    let error = account
        .sign_out(&client("en"))
        .await
        .expect_err("an unreadable grant is refused");
    assert_eq!(error.code, AccountErrorCode::Storage);
    assert_eq!(error.to_string(), "account: storage");
    assert!(store.read(&grant_key()).is_some());
}

#[tokio::test]
async fn a_failed_local_removal_is_reported_and_leaves_the_grant() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    store.fail_deletes(true);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport.clone(), store.clone());
    let error = account
        .sign_out(&client("en"))
        .await
        .expect_err("the removal failure is visible");
    assert_eq!(error.code, AccountErrorCode::Storage);
    assert!(store.read(&grant_key()).is_some());
    assert!(transport.requests().is_empty());
}

#[tokio::test]
async fn a_rejected_token_removes_only_its_own_grant_and_publishes_the_expiry() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport, store.clone());
    let expiries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&expiries);
    let _subscription = account.on_session_expired(Arc::new(move || {
        counter.fetch_add(1, Ordering::AcqRel);
    }));

    let credential = account
        .resolve_request_credential(CREDENTIAL_URL)
        .await
        .expect("a credential")
        .expect("a stored grant");
    credential.reject().await;
    assert_eq!(expiries.load(Ordering::Acquire), 1);
    assert_eq!(store.read(&grant_key()), None);
    assert!(credential.revoked.is_revoked());
    assert_eq!(
        account.state().await.expect("state").status,
        AccountStatus::SignedOut
    );

    // A refusal for a token that is no longer stored changes nothing.
    credential.reject().await;
    assert_eq!(expiries.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn a_rejected_token_never_removes_a_replacement_login() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport, store.clone());
    let credential = account
        .resolve_request_credential(CREDENTIAL_URL)
        .await
        .expect("a credential")
        .expect("a stored grant");
    store.seed(
        &grant_key(),
        StoredGrant::new("replacement-token", ORIGIN).record(),
    );
    credential.reject().await;
    assert_eq!(
        store
            .read(&grant_key())
            .and_then(|record| record.payload().cloned()),
        Some(json!({"version": 1, "token": "replacement-token", "issuer": ORIGIN}))
    );
}

#[tokio::test]
async fn releases_a_grant_only_for_its_own_inference_origin() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport, store);

    for url in [
        "https://api.deepseek.com/v1",
        "http://inference.example.test/v1",
        "https://inference.example.test.evil.test/v1",
        "https://inference.example.test:8443/v1",
        "https://user@inference.example.test/v1",
    ] {
        assert!(
            account
                .resolve_request_credential(url)
                .await
                .expect("no credential")
                .is_none(),
            "{url} must not receive the account token"
        );
    }
    let malformed = account
        .resolve_request_credential("not a url")
        .await
        .expect_err("a destination that is no URL is refused");
    assert_eq!(malformed.code, AccountErrorCode::Protocol);
}

#[tokio::test]
async fn a_store_failure_while_removing_a_rejected_token_is_contained() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    seeded(&store);
    let transport = MockTransport::always(Reply::data(json!(null)));
    let account = mount(config(), transport, store.clone());
    let credential = account
        .resolve_request_credential(CREDENTIAL_URL)
        .await
        .expect("a credential")
        .expect("a stored grant");
    store.fail_deletes(true);
    // The rejection reports the destination's failure, never this one, and the
    // grant stays for the next rejection to retry.
    credential.reject().await;
    assert!(store.read(&grant_key()).is_some());
    assert!(
        !credential.revoked.is_revoked(),
        "a removal that never completed does not withdraw the credential"
    );

    store.fail_deletes(false);
    credential.reject().await;
    assert_eq!(store.read(&grant_key()), None);
    assert!(credential.revoked.is_revoked());
}

#[tokio::test]
async fn a_signed_out_service_reports_no_finished_attempt() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    let transport = MockTransport::new(vec![
        support::initialization("authorize-1", 600.0),
        support::exchange("dsh_mock_signin"),
        Reply::data(json!(null)),
    ]);
    let account = mount(config(), transport.clone(), store.clone());
    account
        .start_sign_in(
            &client("en"),
            support::CALLBACK_ORIGIN,
            dsh_account::LoginSource::Desktop,
        )
        .await
        .expect("the attempt starts");
    let state_param = transport.bodies_to("/auth_init").remove(0)["state"]
        .as_str()
        .expect("a state value")
        .to_owned();
    account
        .handle_callback(
            "GET",
            &format!(
                "{}/oauth/callback?code=the-code&state={state_param}",
                support::CALLBACK_ORIGIN
            ),
        )
        .await;
    assert_eq!(
        account
            .state()
            .await
            .expect("state")
            .attempt
            .expect("an attempt")
            .phase,
        SignInPhase::Succeeded
    );

    let state = account.sign_out(&client("en")).await.expect("sign-out");
    assert_eq!(state.status, AccountStatus::SignedOut);
    assert!(
        state.attempt.is_none(),
        "sign-out clears the finished attempt"
    );
}
