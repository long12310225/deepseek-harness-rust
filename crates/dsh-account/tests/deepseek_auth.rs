//! `ctx.deepseekAuth`: billing order, destination binding, the API key, the
//! account sign-in, and every refusal.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dsh_account::{
    ACCOUNT_ROUTE, API_KEY_ROUTE, DeepSeekApiKeyHeader, DeepSeekAuth, DeepSeekAuthBilling,
    DeepSeekAuthCandidate, DeepSeekAuthConfig, DeepSeekAuthConnection, DeepSeekAuthDestination,
    DeepSeekAuthEntry, DeepSeekAuthErrorCode, DeepSeekAuthKind, DeepSeekAuthRequest,
    DeepSeekAuthorization, OFFICIAL_BASE_URL, StoredGrant, grant_key,
};
use dsh_credentials::CredentialRef;
use support::{INFERENCE_ORIGIN, MockTransport, ORIGIN, TestKeys, TestStore, config, mount};

const SEARCH: &str = "/v1/tools/search";
const ROUTE: &str = "https://route.deepseek.test/anthropic";
const ACCOUNT_DEPLOYMENT: &str = "https://account.deepseek.test/anthropic";

fn request(billing: Option<DeepSeekAuthBilling>) -> DeepSeekAuthRequest {
    let mut request = DeepSeekAuthRequest::new(
        "web-test",
        vec![DeepSeekAuthKind::ApiKey, DeepSeekAuthKind::Account],
        SEARCH,
    );
    if let Some(billing) = billing {
        request = request.with_billing(billing);
    }
    request
}

fn summary(entries: &[DeepSeekAuthEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            DeepSeekAuthEntry::Candidate(candidate) => {
                format!("{} {}", candidate.kind, candidate.endpoint)
            }
            DeepSeekAuthEntry::Unresolved(unresolved) => {
                format!("{} unresolved", unresolved.kind)
            }
        })
        .collect()
}

fn only_candidate(entries: &[DeepSeekAuthEntry]) -> &DeepSeekAuthCandidate {
    match &entries[0] {
        DeepSeekAuthEntry::Candidate(candidate) => candidate,
        DeepSeekAuthEntry::Unresolved(unresolved) => panic!("unresolved: {unresolved:?}"),
    }
}

fn connect_api_key(auth: &DeepSeekAuth, base_url: &'static str) -> dsh_account::AuthConnection {
    auth.connect(
        DeepSeekAuthKind::ApiKey,
        API_KEY_ROUTE,
        Arc::new(move || Ok(DeepSeekAuthConnection::new(base_url))),
    )
    .expect("the API-key route connects")
}

fn connect_account(auth: &DeepSeekAuth, base_url: &'static str) -> dsh_account::AuthConnection {
    auth.connect(
        DeepSeekAuthKind::Account,
        ACCOUNT_ROUTE,
        Arc::new(move || Ok(DeepSeekAuthConnection::new(base_url))),
    )
    .expect("the account route connects")
}

#[tokio::test]
async fn orders_the_kinds_by_billing_and_the_conversation_route() {
    let auth = DeepSeekAuth::new(None, None);
    let _api_key = connect_api_key(&auth, ROUTE);
    let _account = connect_account(&auth, ACCOUNT_DEPLOYMENT);

    let cases = [
        (
            Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::ApiKey)),
            None,
            vec!["api-key"],
        ),
        (
            Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::Account)),
            Some(API_KEY_ROUTE),
            vec!["account"],
        ),
        (
            Some(DeepSeekAuthBilling::Auto),
            Some(API_KEY_ROUTE),
            vec!["api-key"],
        ),
        (
            Some(DeepSeekAuthBilling::Auto),
            Some(ACCOUNT_ROUTE),
            vec!["account", "api-key"],
        ),
        (
            Some(DeepSeekAuthBilling::Auto),
            Some("moonshotai"),
            vec!["api-key", "account"],
        ),
        (None, None, vec!["api-key", "account"]),
    ];
    for (billing, route, expected) in cases {
        let mut request = request(billing);
        request.route = route.map(str::to_owned);
        let kinds: Vec<&str> = auth
            .candidates(&request)
            .iter()
            .map(|entry| entry.kind().as_str())
            .collect();
        assert_eq!(kinds, expected, "{billing:?} on {route:?}");
    }
    assert_eq!(
        auth.route_kind(Some(API_KEY_ROUTE)),
        Some(DeepSeekAuthKind::ApiKey)
    );
    assert_eq!(
        auth.route_kind(Some(ACCOUNT_ROUTE)),
        Some(DeepSeekAuthKind::Account)
    );
    assert_eq!(auth.route_kind(Some("gateway")), None);
    assert_eq!(auth.route_kind(None), None);
    assert_eq!(
        summary(&auth.candidates(&request(Some(DeepSeekAuthBilling::Auto)))),
        vec![
            format!("api-key https://route.deepseek.test{SEARCH}"),
            format!("account https://account.deepseek.test{SEARCH}"),
        ]
    );
}

#[tokio::test]
async fn never_offers_a_kind_the_destination_does_not_accept() {
    let auth = DeepSeekAuth::new(None, None);
    let mut only_key = request(Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::Account)));
    only_key.accepts = vec![DeepSeekAuthKind::ApiKey];
    assert!(auth.candidates(&only_key).is_empty());
}

#[tokio::test]
async fn binds_each_kind_to_the_origin_of_its_deployment() {
    let auth = DeepSeekAuth::new(None, None);
    assert_eq!(
        summary(&auth.candidates(&request(None))),
        vec![
            format!("api-key {OFFICIAL_BASE_URL}{SEARCH}"),
            format!("account {OFFICIAL_BASE_URL}{SEARCH}"),
        ]
    );

    let _connection = connect_api_key(&auth, ROUTE);
    assert_eq!(
        summary(&auth.candidates(&request(Some(DeepSeekAuthBilling::Kind(
            DeepSeekAuthKind::ApiKey
        ))))),
        vec![format!("api-key https://route.deepseek.test{SEARCH}")]
    );

    // An absolute destination is served only under that kind's deployment.
    let mut inside = request(Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::ApiKey)));
    inside.destination =
        DeepSeekAuthDestination::Url("https://route.deepseek.test/anthropic/v1/models".to_owned());
    assert_eq!(
        summary(&auth.candidates(&inside)),
        vec!["api-key https://route.deepseek.test/anthropic/v1/models"]
    );
    for url in [
        "https://other.deepseek.test/anthropic/v1/models",
        "http://route.deepseek.test/anthropic/v1/models",
        "https://user:secret@route.deepseek.test/anthropic/v1/models",
    ] {
        let mut outside = request(Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::ApiKey)));
        outside.destination = DeepSeekAuthDestination::Url(url.to_owned());
        assert!(auth.candidates(&outside).is_empty(), "{url}");
    }
    let mut malformed = request(Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::ApiKey)));
    malformed.destination = DeepSeekAuthDestination::Url("not a url".to_owned());
    assert_eq!(
        summary(&auth.candidates(&malformed)),
        vec!["api-key unresolved"]
    );
}

#[tokio::test]
async fn reads_the_api_key_under_its_reference_and_sends_it_where_asked() {
    let keys = TestKeys::new(&[("DEEPSEEK_API_KEY", " sk-stored ")]);
    let auth = DeepSeekAuth::new(Some(keys), None);
    let billing = Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::ApiKey));
    let entries = auth.candidates(&request(billing));
    assert!(
        auth.configured(only_candidate(&entries))
            .await
            .expect("configured")
    );
    let authorization = auth
        .authorize(&request(billing))
        .await
        .expect("authorized")
        .expect("a key");
    assert_eq!(authorization.kind, DeepSeekAuthKind::ApiKey);
    assert_eq!(
        authorization.endpoint,
        format!("{OFFICIAL_BASE_URL}{SEARCH}")
    );
    assert_eq!(
        authorization.reference.as_ref().map(CredentialRef::as_str),
        Some("DEEPSEEK_API_KEY")
    );
    assert_eq!(authorization.headers["authorization"], "Bearer sk-stored");
    assert!(authorization.revoked.is_none());

    let mut both = request(billing);
    both.api_key_headers = vec![
        DeepSeekApiKeyHeader::XApiKey,
        DeepSeekApiKeyHeader::Authorization,
    ];
    let authorization = auth
        .authorize(&both)
        .await
        .expect("authorized")
        .expect("a key");
    assert_eq!(authorization.headers["x-api-key"], "sk-stored");
    assert_eq!(authorization.headers["authorization"], "Bearer sk-stored");
}

#[tokio::test]
async fn refuses_an_unusable_key_naming_its_owner_and_reference_but_never_the_key() {
    let blank = "web-test: the API key resolved from DEEPSEEK_API_KEY is blank; set \
                 DEEPSEEK_API_KEY to the raw key (the web Models page writes it) or export it in \
                 the launching environment";
    let illegal = "llm-deepseek: the API key resolved from DEEPSEEK_API_KEY contains characters \
                   no HTTP header can carry; set DEEPSEEK_API_KEY to the raw key alone (the web \
                   Models page writes it)";
    for (value, owner, expected) in [
        ("   ", None, blank),
        ("sk-你好", Some("llm-deepseek"), illegal),
    ] {
        let auth = DeepSeekAuth::new(Some(TestKeys::new(&[("DEEPSEEK_API_KEY", value)])), None);
        let mut request = request(Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::ApiKey)));
        let mut connection = DeepSeekAuthConnection::new(OFFICIAL_BASE_URL);
        if let Some(owner) = owner {
            connection = connection.with_owner(owner);
        }
        request
            .connections
            .insert(DeepSeekAuthKind::ApiKey, connection);
        let error = auth
            .authorize(&request)
            .await
            .expect_err("the key is refused");
        assert_eq!(error.code, DeepSeekAuthErrorCode::InvalidCredential);
        assert_eq!(error.to_string(), expected);
        assert!(!error.to_string().contains("sk-"));
    }
}

#[tokio::test]
async fn refuses_a_second_connection_of_one_kind() {
    let auth = DeepSeekAuth::new(None, None);
    let _connection = connect_account(&auth, ACCOUNT_DEPLOYMENT);
    let error = auth
        .connect(
            DeepSeekAuthKind::Account,
            "another-account-route",
            Arc::new(|| Ok(DeepSeekAuthConnection::new(ROUTE))),
        )
        .expect_err("refused");
    assert_eq!(error.code, DeepSeekAuthErrorCode::DuplicateConnection);
    assert_eq!(
        error.to_string(),
        "deepseek-auth: the account deployment is already connected"
    );
}

#[tokio::test]
async fn stops_at_an_unresolved_kind_without_reading_a_later_one() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &grant_key(),
        StoredGrant::new("account-token", ORIGIN).record(),
    );
    let account = mount(config(), MockTransport::new(vec![]), store);
    let auth = DeepSeekAuth::new(None, Some(account));
    let _broken = auth
        .connect(
            DeepSeekAuthKind::ApiKey,
            API_KEY_ROUTE,
            Arc::new(|| Err("settings do not resolve".to_owned())),
        )
        .expect("connected");

    let entries = auth.candidates(&request(None));
    assert_eq!(
        summary(&entries),
        vec![
            "api-key unresolved".to_owned(),
            format!("account {OFFICIAL_BASE_URL}{SEARCH}"),
        ]
    );
    let error = auth
        .authorize(&request(None))
        .await
        .expect_err("stopped at the broken deployment");
    assert_eq!(error.code, DeepSeekAuthErrorCode::UnresolvedConnection);
    assert_eq!(
        error.to_string(),
        "deepseek-auth: the api-key connection does not resolve: settings do not resolve"
    );
}

#[tokio::test]
async fn the_account_sign_in_is_what_the_account_service_releases() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = TestStore::open(dir.path());
    store.seed(
        &grant_key(),
        StoredGrant::new("account-token", ORIGIN).record(),
    );
    let account = mount(config(), MockTransport::new(vec![]), store.clone());
    let auth = DeepSeekAuth::new(None, Some(account));
    let mut request = request(Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::Account)));
    request.connections.insert(
        DeepSeekAuthKind::Account,
        DeepSeekAuthConnection::new(INFERENCE_ORIGIN),
    );
    let entries = auth.candidates(&request);
    assert!(
        auth.configured(only_candidate(&entries))
            .await
            .expect("configured")
    );
    let authorization: DeepSeekAuthorization = auth
        .authorize(&request)
        .await
        .expect("authorized")
        .expect("a credential");
    assert_eq!(authorization.kind, DeepSeekAuthKind::Account);
    assert_eq!(
        authorization.endpoint,
        format!("{INFERENCE_ORIGIN}{SEARCH}")
    );
    assert_eq!(authorization.headers["x-dsh-auth-token"], "account-token");
    let revoked = authorization.revoked.clone().expect("a withdrawal signal");
    assert!(!revoked.is_revoked());
    authorization.reject().await;
    assert!(revoked.is_revoked());
    assert_eq!(store.read(&grant_key()), None);
}

#[tokio::test]
async fn is_absent_without_the_service_it_needs() {
    let auth = DeepSeekAuth::new(None, None);
    let request = request(None);
    for entry in auth.candidates(&request) {
        let DeepSeekAuthEntry::Candidate(candidate) = entry else {
            panic!("both defaults resolve");
        };
        assert!(!auth.configured(&candidate).await.expect("configured"));
    }
    assert!(
        auth.authorize(&request)
            .await
            .expect("nothing raises")
            .is_none()
    );
}

#[tokio::test]
async fn propagates_a_credential_store_failure() {
    let keys = TestKeys::new(&[("DEEPSEEK_API_KEY", "sk-stored")]);
    keys.fail_reads(true);
    let auth = DeepSeekAuth::new(Some(keys), None);
    let error = auth
        .authorize(&request(Some(DeepSeekAuthBilling::Kind(
            DeepSeekAuthKind::ApiKey,
        ))))
        .await
        .expect_err("the store failure propagates");
    assert_eq!(error.code, DeepSeekAuthErrorCode::CredentialStore);
}

#[tokio::test]
async fn takes_the_account_deployment_from_the_launch_environment() {
    let billing = Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::Account));
    let configured = DeepSeekAuth::with_config(DeepSeekAuthConfig {
        base_url: Some("https://gateway.deepseek.test/anthropic".to_owned()),
        ..DeepSeekAuthConfig::default()
    });
    assert_eq!(
        summary(&configured.candidates(&request(billing))),
        vec![format!("account https://gateway.deepseek.test{SEARCH}")]
    );
    for value in [
        "not a url",
        "ftp://gateway.deepseek.test",
        "https://user:secret@gateway.deepseek.test",
    ] {
        let broken = DeepSeekAuth::with_config(DeepSeekAuthConfig {
            base_url: Some(value.to_owned()),
            ..DeepSeekAuthConfig::default()
        });
        assert_eq!(
            summary(&broken.candidates(&request(billing))),
            vec!["account unresolved"],
            "{value}"
        );
    }
    // The API key never moves away from the official API.
    assert_eq!(
        summary(
            &configured.candidates(&request(Some(DeepSeekAuthBilling::Kind(
                DeepSeekAuthKind::ApiKey
            ))))
        ),
        vec![format!("api-key {OFFICIAL_BASE_URL}{SEARCH}")]
    );
}

#[tokio::test]
async fn prefers_the_connection_a_request_carries_and_reads_settings_per_request() {
    let auth = DeepSeekAuth::new(None, None);
    let billing = Some(DeepSeekAuthBilling::Kind(DeepSeekAuthKind::ApiKey));
    let mut own = BTreeMap::new();
    own.insert(
        DeepSeekAuthKind::ApiKey,
        DeepSeekAuthConnection::new("https://own.deepseek.test/api/v1/tools"),
    );
    let mut owned = request(billing);
    owned.connections = own;
    assert_eq!(
        summary(&auth.candidates(&owned)),
        vec![format!("api-key https://own.deepseek.test{SEARCH}")]
    );

    // The connected settings are read for every request.
    let base = Arc::new(Mutex::new(ROUTE.to_owned()));
    let reader = Arc::clone(&base);
    let connection = auth
        .connect(
            DeepSeekAuthKind::ApiKey,
            API_KEY_ROUTE,
            Arc::new(move || {
                let base_url = reader.lock().expect("a base URL").clone();
                Ok(DeepSeekAuthConnection::new(&base_url))
            }),
        )
        .expect("connected");
    assert_eq!(
        summary(&auth.candidates(&request(billing))),
        vec![format!("api-key https://route.deepseek.test{SEARCH}")]
    );
    *base.lock().expect("a base URL") = "https://next.deepseek.test/anthropic".to_owned();
    assert_eq!(
        summary(&auth.candidates(&request(billing))),
        vec![format!("api-key https://next.deepseek.test{SEARCH}")]
    );

    // A connection leaves with its plugin.
    drop(connection);
    assert_eq!(
        summary(&auth.candidates(&request(billing))),
        vec![format!("api-key {OFFICIAL_BASE_URL}{SEARCH}")]
    );
}
