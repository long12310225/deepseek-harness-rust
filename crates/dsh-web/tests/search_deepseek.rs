//! Behavioral tests for the DeepSeek Messages search provider.
//!
//! A local Anthropic-compatible endpoint records the exact wire request and
//! returns scripted Messages responses.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::routing::post;
use dsh_web::{
    DeepSeekSearchConfig, DeepSeekSearchProvider, WebError, WebSearchProvider, WebSearchRequest,
    WebSearchSource,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

use common::{RequestLog, TestServer, record, response};

#[derive(Clone)]
struct SearchState {
    records: RequestLog,
    status: u16,
    response: Value,
    raw_body: Option<String>,
}

async fn start_search_server(state: SearchState) -> TestServer {
    let records = Arc::clone(&state.records);
    TestServer::start(Router::new().fallback(move |request: Request<Body>| {
        let records = Arc::clone(&records);
        let state = state.clone();
        async move {
            let recorded = record(request).await;
            records.lock().expect("records").push(recorded);
            match &state.raw_body {
                Some(body) => response(state.status, Some("application/json"), body.clone()),
                None => response(
                    state.status,
                    Some("application/json"),
                    serde_json::to_vec(&state.response).expect("response JSON"),
                ),
            }
        }
    }))
    .await
}

fn config(base_url: String) -> DeepSeekSearchConfig {
    DeepSeekSearchConfig {
        api_key: Some("ds-key".to_owned()),
        base_url: Some(base_url),
        model: "deepseek-chat".to_owned(),
        api_version: "2023-06-01".to_owned(),
        max_tokens: 4096,
        max_uses: 5,
        ..DeepSeekSearchConfig::default()
    }
}

fn search_response() -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": "Here is what I found.",
                "citations": [
                    {"type": "web_search_result_location", "url": "https://a.test", "cited_text": "excerpt for A"}
                ]
            },
            {
                "type": "web_search_tool_result",
                "content": [
                    {"type": "web_search_result", "url": "https://a.test", "title": "A", "page_age": "2026-02-02"},
                    {"type": "web_search_result", "url": "https://b.test", "title": "B"}
                ]
            }
        ]
    })
}

async fn search(
    provider: &DeepSeekSearchProvider,
    query: &str,
) -> Result<dsh_web::WebSearchResult, WebError> {
    provider
        .search(
            &WebSearchRequest {
                query: query.to_owned(),
                max_results: Some(10),
                llm_provider: None,
            },
            &CancellationToken::new(),
        )
        .await
}

#[tokio::test]
async fn posts_the_exact_anthropic_messages_request() {
    let records = Arc::new(Mutex::new(Vec::new()));
    let server = start_search_server(SearchState {
        records: Arc::clone(&records),
        status: 200,
        response: search_response(),
        raw_body: None,
    })
    .await;
    let provider = DeepSeekSearchProvider::new(config(format!("{}/anthropic/v1", server.url())));
    assert!(provider.available());
    let result = search(&provider, "hello").await.expect("search");

    let recorded = records.lock().expect("records");
    assert_eq!(recorded.len(), 1);
    let request = &recorded[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/anthropic/v1/messages");
    assert_eq!(request.header("x-api-key"), Some("ds-key"));
    assert_eq!(request.header("authorization"), Some("Bearer ds-key"));
    assert_eq!(request.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(request.header("accept"), Some("application/json"));
    assert_eq!(request.header("user-agent"), Some("deepseek-harness/0.0.1"));
    assert_eq!(
        String::from_utf8(request.body.clone()).expect("utf8 body"),
        r#"{"model":"deepseek-chat","max_tokens":4096,"messages":[{"role":"user","content":[{"type":"text","text":"Perform a web search for the query: hello"}]}],"tools":[{"type":"web_search_20250305","name":"web_search","max_uses":5}],"thinking":{"type":"disabled"}}"#
    );

    assert_eq!(
        result.sources,
        vec![
            WebSearchSource {
                url: "https://a.test".to_owned(),
                title: Some("A".to_owned()),
                snippet: Some("excerpt for A".to_owned()),
                summary: None,
                published_at: Some("2026-02-02".to_owned()),
            },
            WebSearchSource {
                url: "https://b.test".to_owned(),
                title: Some("B".to_owned()),
                snippet: None,
                summary: None,
                published_at: None,
            },
        ]
    );
    assert!(!result.truncated);
}

#[tokio::test]
async fn maps_http_errors_with_provider_detail_and_endpoint_guidance() {
    let records = Arc::new(Mutex::new(Vec::new()));
    let server = start_search_server(SearchState {
        records: Arc::clone(&records),
        status: 429,
        response: json!({"error": {"message": "rate limited"}}),
        raw_body: None,
    })
    .await;
    let endpoint = format!("{}/anthropic/v1/messages", server.url());
    let error = search(
        &DeepSeekSearchProvider::new(config(format!("{}/anthropic/v1", server.url()))),
        "q",
    )
    .await
    .expect_err("http error");
    assert_eq!(error.code, "WEB_PROVIDER_ERROR");
    let expected = format!(
        "DeepSeek API error (HTTP 429): rate limited\n\nThe web request used endpoint {endpoint:?}. \
         Search endpoint configuration is separate from chat. If that endpoint is not intended, \
         guide the user to Plugins > Built-in plugin settings > Web search and fetch, select \
         DeepSeek server-side search under Search, and change and save its Base URL. If that \
         settings page is unavailable, the user can set web-search-deepseek.baseURL to a trusted \
         DeepSeek endpoint. Only the user should choose or change the endpoint."
    );
    assert_eq!(error.message, expected);
}

#[tokio::test]
async fn handles_string_and_non_json_error_bodies() {
    let records = Arc::new(Mutex::new(Vec::new()));
    let server = start_search_server(SearchState {
        records: Arc::clone(&records),
        status: 400,
        response: json!({"error": "bad request"}),
        raw_body: None,
    })
    .await;
    let error = search(
        &DeepSeekSearchProvider::new(config(format!("{}/v1", server.url()))),
        "q",
    )
    .await
    .expect_err("string error");
    assert!(
        error
            .message
            .contains("DeepSeek API error (HTTP 400): bad request")
    );

    let records = Arc::new(Mutex::new(Vec::new()));
    let server = start_search_server(SearchState {
        records: Arc::clone(&records),
        status: 503,
        response: Value::Null,
        raw_body: Some("upstream error".to_owned()),
    })
    .await;
    let error = search(
        &DeepSeekSearchProvider::new(config(format!("{}/v1", server.url()))),
        "q",
    )
    .await
    .expect_err("non-json error");
    assert!(error.message.contains("DeepSeek API error (HTTP 503)"));
}

#[tokio::test]
async fn rejects_unparseable_or_prose_only_success_bodies() {
    let records = Arc::new(Mutex::new(Vec::new()));
    let server = start_search_server(SearchState {
        records: Arc::clone(&records),
        status: 200,
        response: Value::Null,
        raw_body: Some("not json".to_owned()),
    })
    .await;
    let error = search(
        &DeepSeekSearchProvider::new(config(format!("{}/v1", server.url()))),
        "q",
    )
    .await
    .expect_err("unparseable");
    assert_eq!(error.code, "WEB_PROVIDER_ERROR");
    assert!(
        error
            .message
            .contains("DeepSeek returned an unprocessable response body")
    );

    let records = Arc::new(Mutex::new(Vec::new()));
    let server = start_search_server(SearchState {
        records: Arc::clone(&records),
        status: 200,
        response: json!({"content": [{"type": "text", "text": "no search happened"}]}),
        raw_body: None,
    })
    .await;
    let error = search(
        &DeepSeekSearchProvider::new(config(format!("{}/v1", server.url()))),
        "q",
    )
    .await
    .expect_err("prose only");
    assert_eq!(error.code, "WEB_PROVIDER_ERROR");
    assert!(
        error
            .message
            .contains("Search endpoint configuration is separate from chat.")
    );
}

#[tokio::test]
async fn does_not_follow_redirects() {
    let target_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&target_hits);
    let target = TestServer::start(Router::new().fallback(move |_req: Request<Body>| {
        let hits = Arc::clone(&hits);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            response(200, Some("application/json"), "{}")
        }
    }))
    .await;
    let location = format!("{}/steal", target.url());
    let source = TestServer::start(Router::new().fallback(move |_req: Request<Body>| {
        let location = location.clone();
        async move {
            axum::response::Response::builder()
                .status(axum::http::StatusCode::TEMPORARY_REDIRECT)
                .header("location", location)
                .body(Body::empty())
                .expect("redirect")
        }
    }))
    .await;
    let error = search(
        &DeepSeekSearchProvider::new(config(format!("{}/v1", source.url()))),
        "q",
    )
    .await
    .expect_err("redirect");
    assert_eq!(error.code, "WEB_PROVIDER_ERROR");
    assert!(
        error
            .message
            .contains("DeepSeek search request failed: redirect responses are not followed"),
        "{}",
        error.message
    );
    assert_eq!(target_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn missing_credential_names_the_reference() {
    let mut config = DeepSeekSearchConfig {
        api_key: None,
        api_key_env: "DSH_WEB_TEST_MISSING_KEY_5E9F".to_owned(),
        ..DeepSeekSearchConfig::default()
    };
    config.base_url = Some("https://api.deepseek.test/anthropic/v1".to_owned());
    let provider = DeepSeekSearchProvider::new(config);
    assert!(!provider.available());
    let error = search(&provider, "q").await.expect_err("missing key");
    assert_eq!(error.code, "WEB_PROVIDER_CREDENTIAL_MISSING");
    assert_eq!(
        error.message,
        "DeepSeek search has no API key for \"DSH_WEB_TEST_MISSING_KEY_5E9F\"; store it through \
         the credentials service (the web Models page writes it), export it in the launching \
         environment, or set a literal \"apiKey\" in the web-search-deepseek config; a \
         conversation using a DeepSeek Account model searches with the account sign-in instead"
    );
}

#[tokio::test]
async fn a_pre_aborted_search_never_dispatches() {
    let records = Arc::new(Mutex::new(Vec::new()));
    let server = start_search_server(SearchState {
        records: Arc::clone(&records),
        status: 200,
        response: search_response(),
        raw_body: None,
    })
    .await;
    let signal = CancellationToken::new();
    signal.cancel();
    let provider = DeepSeekSearchProvider::new(config(format!("{}/v1", server.url())));
    let error = provider
        .search(
            &WebSearchRequest {
                query: "q".to_owned(),
                max_results: None,
                llm_provider: None,
            },
            &signal,
        )
        .await
        .expect_err("aborted");
    assert_eq!(error.code, "WEB_ABORTED");
    assert_eq!(error.message, "DeepSeek search aborted");
    assert!(records.lock().expect("records").is_empty());
}

#[tokio::test]
async fn cancels_an_in_flight_search() {
    let records = Arc::new(Mutex::new(Vec::new()));
    let pending_records = Arc::clone(&records);
    let server = TestServer::start(Router::new().route(
        "/v1/messages",
        post(move |request: Request<Body>| {
            let records = Arc::clone(&pending_records);
            async move {
                let recorded = record(request).await;
                records.lock().expect("records").push(recorded);
                std::future::pending::<axum::response::Response>().await
            }
        }),
    ))
    .await;
    let signal = CancellationToken::new();
    let provider = DeepSeekSearchProvider::new(config(format!("{}/v1", server.url())));
    let request = WebSearchRequest {
        query: "q".to_owned(),
        max_results: None,
        llm_provider: None,
    };
    let pending = provider.search(&request, &signal);
    let canceller = signal.clone();
    let cancel = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        canceller.cancel();
    });
    let error = pending.await.expect_err("cancelled");
    cancel.await.expect("cancel task");
    assert_eq!(error.code, "WEB_ABORTED");
}
