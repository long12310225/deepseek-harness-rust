//! Behavioral tests for the anonymous HTTP fetch provider, driven through a
//! real loopback server.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use dsh_web::{
    HttpFetchLimits, HttpFetchProvider, WebError, WebFetchBody, WebFetchProvider, WebFetchRequest,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

use common::{TestServer, redirect, response, streamed};

fn provider(overrides: impl FnOnce(&mut HttpFetchLimits)) -> HttpFetchProvider {
    let mut limits = HttpFetchLimits {
        timeout_ms: 5_000,
        ..HttpFetchLimits::default()
    };
    overrides(&mut limits);
    HttpFetchProvider::new(limits)
}

fn request(url: String) -> WebFetchRequest {
    WebFetchRequest { url }
}

async fn fetch(
    provider: &HttpFetchProvider,
    url: String,
) -> Result<dsh_web::WebFetchResult, WebError> {
    provider
        .fetch(&request(url), &CancellationToken::new())
        .await
}

#[tokio::test]
async fn fetches_text_and_html_bodies() {
    let server = TestServer::start(Router::new().fallback(|req: Request<Body>| async move {
        if req.uri().path() == "/html" {
            response(200, Some("text/html"), "<h1>hi</h1>")
        } else {
            response(200, Some("text/plain"), "hello world")
        }
    }))
    .await;
    let provider = provider(|_limits| {});
    let result = fetch(&provider, server.url()).await.expect("text");
    assert_eq!(result.status_code, 200);
    assert_eq!(result.body, WebFetchBody::Text("hello world".to_owned()));
    assert!(!result.truncated);
    assert!(provider.available());

    let result = fetch(&provider, format!("{}/html", server.url()))
        .await
        .expect("html");
    assert_eq!(result.body, WebFetchBody::Html("<h1>hi</h1>".to_owned()));
}

#[tokio::test]
async fn sends_the_configured_user_agent() {
    let seen: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observer = Arc::clone(&seen);
    let server = TestServer::start(Router::new().fallback(move |req: Request<Body>| {
        let observer = Arc::clone(&observer);
        async move {
            *observer.lock().expect("user agent") = req
                .headers()
                .get("user-agent")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            response(200, Some("text/plain"), "ok")
        }
    }))
    .await;
    let provider = provider(|limits| limits.user_agent = "test-agent/1.0".to_owned());
    fetch(&provider, server.url()).await.expect("fetch");
    assert_eq!(
        seen.lock().expect("user agent").as_deref(),
        Some("test-agent/1.0")
    );
}

#[tokio::test]
async fn non_2xx_is_a_result_not_an_error() {
    let server = TestServer::start(
        Router::new()
            .fallback(|_req: Request<Body>| async { response(404, Some("text/plain"), "nope") }),
    )
    .await;
    let result = fetch(&provider(|_limits| {}), server.url())
        .await
        .expect("non-2xx result");
    assert_eq!(result.status_code, 404);
    assert_eq!(result.body, WebFetchBody::Text("nope".to_owned()));
}

#[tokio::test]
async fn rejects_an_over_cap_content_length() {
    let server = TestServer::start(Router::new().fallback(|_req: Request<Body>| async {
        response(200, Some("text/plain"), "x".repeat(999_999))
    }))
    .await;
    let error = fetch(
        &provider(|limits| limits.max_response_bytes = 10),
        server.url(),
    )
    .await
    .expect_err("too large");
    assert_eq!(error.code, "WEB_FETCH_TOO_LARGE");
    assert_eq!(error.message, "response exceeds the maximum of 10 bytes");
}

#[tokio::test]
async fn truncates_a_stream_past_the_byte_cap() {
    let server = TestServer::start(Router::new().fallback(|_req: Request<Body>| async {
        streamed(200, Some("text/plain"), b"abcdefghij")
    }))
    .await;
    let result = fetch(
        &provider(|limits| limits.max_response_bytes = 4),
        server.url(),
    )
    .await
    .expect("truncated");
    assert_eq!(result.body.content(), "abcd");
    assert!(result.truncated);
}

#[tokio::test]
async fn an_exact_byte_cap_is_not_truncated() {
    let server = TestServer::start(
        Router::new()
            .fallback(|_req: Request<Body>| async { response(200, Some("text/plain"), "abcd") }),
    )
    .await;
    let result = fetch(
        &provider(|limits| limits.max_response_bytes = 4),
        server.url(),
    )
    .await
    .expect("exact cap");
    assert_eq!(result.body.content(), "abcd");
    assert!(!result.truncated);
}

#[tokio::test]
async fn truncates_a_decoded_body_past_the_character_cap() {
    let server =
        TestServer::start(Router::new().fallback(|_req: Request<Body>| async {
            response(200, Some("text/plain"), "abcdefghij")
        }))
        .await;
    let result = fetch(&provider(|limits| limits.max_body_chars = 3), server.url())
        .await
        .expect("char cap");
    assert_eq!(result.body.content(), "abc");
    assert!(result.truncated);
}

#[tokio::test]
async fn rejects_unsupported_or_absent_content_types() {
    let server = TestServer::start(Router::new().fallback(|req: Request<Body>| async move {
        if req.uri().path() == "/binary" {
            response(200, Some("image/png"), "binary")
        } else {
            response(200, None, "no type")
        }
    }))
    .await;
    let provider = provider(|_limits| {});
    let error = fetch(&provider, format!("{}/binary", server.url()))
        .await
        .expect_err("binary");
    assert_eq!(error.code, "WEB_UNSUPPORTED_CONTENT_TYPE");
    assert_eq!(error.message, "unsupported content type \"image/png\"");
    let error = fetch(&provider, server.url()).await.expect_err("no type");
    assert_eq!(error.code, "WEB_UNSUPPORTED_CONTENT_TYPE");
    assert_eq!(error.message, "unsupported content type \"unknown\"");
}

#[tokio::test]
async fn decodes_declared_charsets() {
    let server = TestServer::start(Router::new().fallback(|req: Request<Body>| async move {
        match req.uri().path() {
            "/latin" => response(
                200,
                Some("text/plain; charset=iso-8859-1"),
                vec![0x63, 0x61, 0x66, 0xE9],
            ),
            "/gbk" => response(
                200,
                Some("text/plain; charset=gbk"),
                vec![0xD6, 0xD0, 0xCE, 0xC4],
            ),
            _ => response(200, Some("text/plain; charset=not-a-charset"), "x"),
        }
    }))
    .await;
    let provider = provider(|_limits| {});
    let result = fetch(&provider, format!("{}/latin", server.url()))
        .await
        .expect("latin");
    assert_eq!(result.body.content(), "café");
    let result = fetch(&provider, format!("{}/gbk", server.url()))
        .await
        .expect("gbk");
    assert_eq!(result.body.content(), "中文");
    let error = fetch(&provider, format!("{}/bad", server.url()))
        .await
        .expect_err("charset");
    assert_eq!(error.code, "WEB_UNSUPPORTED_CONTENT_TYPE");
    assert_eq!(error.message, "unsupported charset \"not-a-charset\"");
}

#[tokio::test]
async fn recovers_utf8_from_a_malformed_compound_declaration() {
    let server = TestServer::start(Router::new().fallback(|_req: Request<Body>| async {
        response(200, Some("text/html; charset=utf-8,gbk"), "<p>你好</p>")
    }))
    .await;
    let result = fetch(&provider(|_limits| {}), server.url())
        .await
        .expect("utf8 recovery");
    assert_eq!(result.body.content(), "<p>你好</p>");
    assert!(!result.truncated);

    let server = TestServer::start(Router::new().fallback(|_req: Request<Body>| async {
        response(
            200,
            Some("text/plain; charset=gbk,utf-8"),
            vec![0xD6, 0xD0, 0xCE, 0xC4],
        )
    }))
    .await;
    let error = fetch(&provider(|_limits| {}), server.url())
        .await
        .expect_err("not utf8");
    assert_eq!(error.code, "WEB_UNSUPPORTED_CONTENT_TYPE");
    assert_eq!(
        error.message,
        "response body is not valid UTF-8 for the malformed charset declaration"
    );
}

#[tokio::test]
async fn follows_same_origin_redirects_and_reports_the_final_url() {
    let server = TestServer::start(Router::new().fallback(|req: Request<Body>| async move {
        match req.uri().path() {
            "/start" => redirect("/end"),
            "/relative/start" => redirect("end"),
            _ => response(200, Some("text/plain"), "arrived"),
        }
    }))
    .await;
    let provider = provider(|_limits| {});
    let base = server.url();
    let result = fetch(&provider, format!("{base}/start"))
        .await
        .expect("redirect");
    assert_eq!(result.body.content(), "arrived");
    assert_eq!(result.url, format!("{base}/end"));

    let result = fetch(&provider, format!("{base}/relative/start"))
        .await
        .expect("relative redirect");
    assert_eq!(result.body.content(), "arrived");
}

#[tokio::test]
async fn blocks_cross_origin_and_credentialed_redirects() {
    let server = TestServer::start(Router::new().fallback(|req: Request<Body>| async move {
        if req.uri().path() == "/cross" {
            return redirect("https://example.com/");
        }
        let host = req
            .headers()
            .get("host")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("127.0.0.1")
            .to_owned();
        redirect(&format!("http://user:pass@{host}/"))
    }))
    .await;
    let provider = provider(|_limits| {});
    let error = fetch(&provider, format!("{}/cross", server.url()))
        .await
        .expect_err("cross origin");
    assert_eq!(error.code, "WEB_REDIRECT_BLOCKED");
    assert!(
        error
            .message
            .contains("cross-origin redirect to https://example.com is not followed automatically"),
        "{}",
        error.message
    );

    // A same-origin Location that embeds credentials is re-validated.
    let location = format!("http://user:pass@127.0.0.1:{}/", server.port());
    let server2 = TestServer::start(Router::new().fallback(move |_req: Request<Body>| {
        let location = location.clone();
        async move { redirect(&location) }
    }))
    .await;
    let error = fetch(&provider, server2.url())
        .await
        .expect_err("credentials");
    assert_eq!(error.code, "WEB_BLOCKED_URL");
}

#[tokio::test]
async fn enforces_the_redirect_hop_cap() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let server = TestServer::start(Router::new().fallback(move |req: Request<Body>| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            let query = req.uri().query().unwrap_or("n=0");
            let n: u32 = query
                .split('&')
                .find_map(|pair| pair.strip_prefix("n="))
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            redirect(&format!("/?n={}", n + 1))
        }
    }))
    .await;
    let error = fetch(
        &provider(|limits| limits.max_redirects = 2),
        format!("{}/?n=0", server.url()),
    )
    .await
    .expect_err("hop cap");
    assert_eq!(error.code, "WEB_REDIRECT_BLOCKED");
    assert_eq!(error.message, "exceeded the maximum of 2 redirects");
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn follows_exactly_the_hop_cap() {
    let server = TestServer::start(Router::new().fallback(|req: Request<Body>| async move {
        let query = req.uri().query().unwrap_or("n=0");
        let n: u32 = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("n="))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        if n >= 2 {
            response(200, Some("text/plain"), "landed")
        } else {
            redirect(&format!("/?n={}", n + 1))
        }
    }))
    .await;
    let result = fetch(
        &provider(|limits| limits.max_redirects = 2),
        format!("{}/?n=0", server.url()),
    )
    .await
    .expect("landed");
    assert_eq!(result.body.content(), "landed");
}

#[tokio::test]
async fn zero_redirect_budget_still_fetches_a_direct_response() {
    let server = TestServer::start(Router::new().fallback(|req: Request<Body>| async move {
        if req.uri().path() == "/r" {
            redirect("/done")
        } else {
            response(200, Some("text/plain"), "direct")
        }
    }))
    .await;
    let provider = provider(|limits| limits.max_redirects = 0);
    let error = fetch(&provider, format!("{}/r", server.url()))
        .await
        .expect_err("no redirects");
    assert_eq!(error.code, "WEB_REDIRECT_BLOCKED");
    let result = fetch(&provider, format!("{}/done", server.url()))
        .await
        .expect("direct");
    assert_eq!(result.body.content(), "direct");
}

#[tokio::test]
async fn a_redirect_without_location_is_a_provider_error() {
    let server = TestServer::start(
        Router::new().fallback(|_req: Request<Body>| async { response(302, None, "") }),
    )
    .await;
    let error = fetch(&provider(|_limits| {}), server.url())
        .await
        .expect_err("no location");
    assert_eq!(error.code, "WEB_PROVIDER_ERROR");
    assert_eq!(
        error.message,
        "redirect response (HTTP 302) without a Location header"
    );
}

#[tokio::test]
async fn rejects_invalid_urls_before_network_access() {
    let provider = provider(|_limits| {});
    let error = fetch(&provider, "ftp://example.com".to_owned())
        .await
        .expect_err("scheme");
    assert_eq!(error.code, "WEB_INVALID_URL");
    let error = fetch(&provider, "http://user:pass@127.0.0.1/".to_owned())
        .await
        .expect_err("credentials");
    assert_eq!(error.code, "WEB_BLOCKED_URL");
}

#[tokio::test]
async fn honors_a_pre_aborted_signal() {
    let signal = CancellationToken::new();
    signal.cancel();
    let error = provider(|_limits| {})
        .fetch(&request("http://127.0.0.1:1/".to_owned()), &signal)
        .await
        .expect_err("aborted");
    assert_eq!(error.code, "WEB_ABORTED");
}

#[tokio::test]
async fn times_out_a_slow_response() {
    let server = TestServer::start(Router::new().fallback(|_req: Request<Body>| async {
        std::future::pending::<axum::response::Response>().await
    }))
    .await;
    let error = fetch(&provider(|limits| limits.timeout_ms = 50), server.url())
        .await
        .expect_err("timeout");
    assert_eq!(error.code, "WEB_FETCH_TIMEOUT");
    assert_eq!(error.message, "web fetch timed out");
}

#[tokio::test]
async fn classifies_a_refused_connection() {
    // Bind then drop the listener so the port is closed but was just owned.
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let error = fetch(&provider(|_limits| {}), format!("http://127.0.0.1:{port}/"))
        .await
        .expect_err("refused");
    assert_eq!(
        error.code, "WEB_FETCH_CONNECTION_REFUSED",
        "{}",
        error.message
    );
}
