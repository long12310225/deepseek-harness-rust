//! Profile and wallet reads over a stored grant.

mod support;

use dsh_account::{StoredGrant, grant_key};
use serde_json::json;
use support::{MockTransport, ORIGIN, Reply, TestStore, client, config, mount};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
}

#[test]
fn projects_profile_and_balance_from_the_platform() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &grant_key(),
        StoredGrant::new("account-token", ORIGIN).record(),
    );
    let transport = MockTransport::new(vec![
        Reply::data(json!({
            "id": "user-1",
            "email": "ada@example.com",
            "id_profile": { "name": "Ada", "picture": "https://img/ada.png" },
        })),
        Reply::data(json!({
            "normal_wallets": [{ "currency": "CNY", "balance": "12.34" }],
            "bonus_wallets": [{ "currency": "USD", "balance": "0E-16" }],
        })),
    ]);
    let account = mount(config(), transport.clone(), store);
    let runtime = runtime();
    let profile = runtime
        .block_on(account.get_profile(&client("en")))
        .expect("profile")
        .expect("signed in");
    assert_eq!(profile["status"], "ready");
    assert_eq!(profile["value"]["name"], "Ada");
    assert_eq!(profile["value"]["contact"], "ada@example.com");
    let balance = runtime
        .block_on(account.get_balance(&client("en")))
        .expect("balance")
        .expect("signed in");
    assert_eq!(balance["status"], "ready");
    assert_eq!(balance["value"][0]["balance"], "12.34");
    assert_eq!(balance["bonusWallets"][0]["balance"], "0E-16");
    let requests = transport.requests();
    assert!(requests[0].url.ends_with("/auth-api/v0/users/current"));
    assert!(requests[1].url.ends_with("/api/v0/users/get_user_summary"));
}

#[test]
fn a_rejected_token_expires_the_grant_and_returns_null() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &grant_key(),
        StoredGrant::new("account-token", ORIGIN).record(),
    );
    let transport = MockTransport::new(vec![Reply::status(401)]);
    let account = mount(config(), transport, store.clone());
    let runtime = runtime();
    let profile = runtime
        .block_on(account.get_profile(&client("en")))
        .expect("profile");
    assert_eq!(profile, None);
    assert_eq!(
        store.read(&grant_key()),
        None,
        "the expired grant is removed"
    );
}

#[test]
fn a_malformed_payload_is_a_failed_outcome() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &grant_key(),
        StoredGrant::new("account-token", ORIGIN).record(),
    );
    let transport = MockTransport::new(vec![Reply::data(json!({ "id": "no-email" }))]);
    let account = mount(config(), transport, store);
    let runtime = runtime();
    let profile = runtime
        .block_on(account.get_profile(&client("en")))
        .expect("profile")
        .expect("signed in");
    assert_eq!(profile, json!({ "status": "failed" }));
}
