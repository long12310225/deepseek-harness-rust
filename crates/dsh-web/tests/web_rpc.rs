//! Oracle-pinned contract tests for the Web RPC/WebSocket protocol.
//!
//! Each test starts the real axum server on an ephemeral loopback port and
//! speaks to it exactly as the vendored client does: the `client-request` /
//! `server-response` envelopes over `POST /api/<namespace>/<method>`, the
//! `/api/remote.mux` frame protocol over a WebSocket, the launch-token/cookie
//! exchange, and the injected index document.

use dsh_session::{SessionArtifact, SessionHeader, SessionStore, SurfaceOp};
use dsh_types::{SessionId, SessionSeq};
use dsh_web::{
    MemorySessions, SessionEventNotice, SessionSource, WebAuth, WebServerConfig, WebServerHandle,
    start_server,
};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_tungstenite::tungstenite::Message as WsMessage;

fn artifact(id: &str, cwd: &str, prompt: Option<&str>) -> SessionArtifact {
    let mut header = SessionHeader::new(SessionId::new(id), 1_700_000_000_000);
    header.cwd = Some(cwd.to_owned());
    let mut store = SessionStore::new(header);
    if let Some(text) = prompt {
        store
            .append_at(
                "user/message",
                1_700_000_000_100,
                json!({ "id": format!("m-{id}"), "content": [{ "type": "text", "text": text }] }),
                Some(SurfaceOp::Append),
                Vec::new(),
            )
            .expect("append");
    }
    store.into_artifact()
}

struct Fixture {
    _dir: tempfile::TempDir,
    server: WebServerHandle,
    sessions: Arc<MemorySessions>,
}

async fn anonymous_fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("index.html"),
        "<html><head><title>t</title></head><body><div id=\"root\"></div></body></html>",
    )
    .expect("index");
    std::fs::write(dir.path().join("asset.txt"), "asset").expect("asset");
    let sessions = Arc::new(MemorySessions::new());
    sessions.insert(artifact("s-old", "/work/old", Some("hello")));
    sessions.insert(artifact("s-new", "/work/new", None));
    let source: Arc<dyn SessionSource> = sessions.clone();
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_sessions(source)
            .with_release("9.9.9"),
    )
    .await
    .expect("server");
    Fixture {
        _dir: dir,
        server,
        sessions,
    }
}

async fn launch_fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("index.html"),
        "<html><head></head><body>app</body></html>",
    )
    .expect("index");
    std::fs::write(dir.path().join("asset.txt"), "asset").expect("asset");
    let sessions = Arc::new(MemorySessions::new());
    sessions.insert(artifact("s-1", "/work", Some("hello")));
    let source: Arc<dyn SessionSource> = sessions.clone();
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::LaunchToken("launch".to_owned()))
            .with_sessions(source),
    )
    .await
    .expect("server");
    Fixture {
        _dir: dir,
        server,
        sessions,
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

async fn call(
    server: &WebServerHandle,
    endpoint: &str,
    args: Value,
) -> (reqwest::StatusCode, Value) {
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
    let status = response.status();
    let text = response.text().await.expect("body");
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test]
async fn session_list_reports_every_indexed_session() {
    let fixture = anonymous_fixture().await;
    let (status, body) = call(&fixture.server, "session/list", json!({})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(body["type"], "server-response");
    assert_eq!(body["rpcId"], "rpc-1");
    assert_eq!(body["result"]["ok"], true);
    let items = body["result"]["value"]["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["agentAvailable"], true);
    assert_eq!(items[0]["formatStatus"], "current");
    assert_eq!(items[0]["sessionId"], "s-old");
    assert_eq!(items[0]["updatedAt"], 1_700_000_000_100_u64);
    assert_eq!(items[0]["running"], false);
    assert_eq!(items[0]["blank"], false);
    assert_eq!(items[0]["cwd"], "/work/old");
    assert_eq!(items[0]["projections"]["kind"], "sequenced");
    assert_eq!(items[0]["projections"]["asOfSeq"], 0);
    assert_eq!(
        items[0]["projections"]["values"]["sessionListMetadata"]["blank"],
        false
    );
    assert!(
        items[0]["projections"]["values"]["sessionListMetadata"]
            .get("lastPromptAt")
            .is_some(),
        "the client list-row codec requires lastPromptAt"
    );
    assert!(
        items[0]["projections"]["values"]["sessionListMetadata"]
            .get("updatedAt")
            .is_none(),
        "updatedAt is not part of the list-row codec"
    );
    assert_eq!(items[1]["sessionId"], "s-new");
    assert_eq!(items[1]["blank"], true);
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn session_list_accepts_the_reserved_client_request() {
    let fixture = anonymous_fixture().await;
    let (status, body) = call(&fixture.server, "session/list", json!({ "_request": {} })).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(body["result"]["ok"], true);
    assert_eq!(
        body["result"]["value"]["items"]
            .as_array()
            .expect("items")
            .len(),
        2
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn session_page_returns_the_history_window_and_page_shape() {
    let fixture = anonymous_fixture().await;
    let (_, body) = call(
        &fixture.server,
        "session/page",
        json!({
            "request": {
                "address": { "kind": "session", "sessionId": "s-old" },
                "maxMessages": 10,
            }
        }),
    )
    .await;
    assert_eq!(body["result"]["ok"], true);
    let value = &body["result"]["value"];
    assert_eq!(value["cursor"], 0);
    assert_eq!(value["hasMore"], false);
    assert_eq!(value["records"][0]["type"], "event");
    assert_eq!(value["records"][0]["event"]["type"], "user/message");
    assert_eq!(value["records"][0]["event"]["seq"], 0);
    assert_eq!(value["records"][0]["event"]["surfaceOp"], "append");
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn session_state_reports_the_cursor_and_the_queue_shape() {
    let fixture = anonymous_fixture().await;
    let (_, body) = call(
        &fixture.server,
        "session/state",
        json!({ "request": { "sessionId": "s-old" } }),
    )
    .await;
    assert_eq!(
        body["result"]["value"],
        json!({
            "cursor": 0,
            "active": true,
            "running": false,
            "queue": null,
            "pendingInput": [],
        })
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn session_prompt_appends_and_reports_accepted() {
    let fixture = anonymous_fixture().await;
    let (_, body) = call(
        &fixture.server,
        "session/prompt",
        json!({
            "request": {
                "requestId": "req-7",
                "sessionId": "s-new",
                "mode": "queue",
                "content": [{ "type": "text", "text": "second" }],
            }
        }),
    )
    .await;
    assert_eq!(
        body["result"],
        json!({ "ok": true, "value": { "accepted": true } })
    );
    let (_, listed) = call(&fixture.server, "session/list", json!({})).await;
    let rows = listed["result"]["value"]["items"].as_array().expect("rows");
    let row = rows
        .iter()
        .find(|row| row["sessionId"] == "s-new")
        .expect("s-new");
    assert_eq!(row["blank"], false);
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn settings_describe_reports_the_empty_composed_view() {
    let fixture = anonymous_fixture().await;
    let (_, body) = call(&fixture.server, "settings/describe", json!({})).await;
    assert_eq!(
        body["result"]["value"],
        json!({ "writable": false, "hasDocument": true, "namespaces": [] })
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn unknown_namespace_and_method_report_the_gateway_failure() {
    let fixture = anonymous_fixture().await;
    let (status, body) = call(&fixture.server, "nope/nothing", json!({})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(body["result"]["ok"], false);
    assert_eq!(
        body["result"]["error"]["code"],
        "gateway/invocation-unavailable"
    );
    assert_eq!(
        body["result"]["error"]["message"],
        "typert gateway: nope/nothing: no active Remote method exports this endpoint"
    );
    assert_eq!(
        body["result"]["error"]["details"],
        json!({ "endpoint": "nope/nothing" })
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn an_argument_mismatch_reports_the_descriptor_diagnostic() {
    let fixture = anonymous_fixture().await;
    let (_, body) = call(
        &fixture.server,
        "session/state",
        json!({ "request": { "sessionId": "s-old" }, "extra": true }),
    )
    .await;
    assert_eq!(body["result"]["error"]["code"], "gateway/arguments-invalid");
    assert_eq!(
        body["result"]["error"]["message"],
        "typert gateway: session/state: args fields do not match the descriptor: unexpected \"extra\""
    );
    let (_, body) = call(&fixture.server, "session/state", json!({})).await;
    assert_eq!(
        body["result"]["error"]["message"],
        "typert gateway: session/state: args fields do not match the descriptor: missing \"request\""
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_stream_method_on_the_unary_carrier_is_refused() {
    let fixture = anonymous_fixture().await;
    let (_, body) = call(&fixture.server, "session/follow", json!({})).await;
    assert_eq!(body["result"]["error"]["code"], "gateway/signature-invalid");
    assert_eq!(
        body["result"]["error"]["message"],
        "typert gateway: session/follow: stream Remote methods must be opened through the stream carrier"
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_missing_args_field_reports_the_payload_failure() {
    let fixture = anonymous_fixture().await;
    let body = json!({
        "type": "client-request",
        "rpcId": "rpc-2",
        "method": "session/list",
        "payload": {},
    });
    let response = client()
        .post(format!("{}/api/session/list", fixture.server.url()))
        .body(body.to_string())
        .send()
        .await
        .expect("send");
    let value: Value = response.json().await.expect("json");
    assert_eq!(value["result"]["ok"], false);
    assert_eq!(value["result"]["error"]["code"], "gateway/internal");
    assert_eq!(
        value["result"]["error"]["message"],
        "Remote payload must contain exactly one plain-object args field"
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_non_envelope_body_is_a_transport_failure() {
    let fixture = anonymous_fixture().await;
    let response = client()
        .post(format!("{}/api/session/list", fixture.server.url()))
        .body("{not json")
        .send()
        .await
        .expect("send");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        response.text().await.expect("body"),
        "connection: invalid server-response envelope"
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn health_is_public_and_shaped_like_the_liveness_probe() {
    let fixture = launch_fixture().await;
    let body: Value = client()
        .get(format!("{}/api/health", fixture.server.url()))
        .send()
        .await
        .expect("health")
        .json()
        .await
        .expect("json");
    assert_eq!(body, json!({ "ok": true }));
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn the_index_document_requires_the_launch_cookie_and_carries_the_boot_rows() {
    let fixture = launch_fixture().await;
    let base = fixture.server.url();
    let response = client()
        .get(format!("{base}/"))
        .send()
        .await
        .expect("index");
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        response.text().await.expect("body"),
        "dsh web authentication required; reopen the URL printed by dsh web.\n"
    );

    let minted = client()
        .get(format!("{base}/?token=launch"))
        .send()
        .await
        .expect("mint");
    assert_eq!(minted.status(), reqwest::StatusCode::SEE_OTHER);
    assert_eq!(
        minted
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok()),
        Some("./")
    );
    assert_eq!(
        minted
            .headers()
            .get("referrer-policy")
            .and_then(|value| value.to_str().ok()),
        Some("no-referrer")
    );
    let set_cookie = minted
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("set-cookie");
    assert!(set_cookie.starts_with("dsh-auth-"));
    assert!(set_cookie.contains("; Max-Age=2592000; Path=/; Expires="));
    assert!(set_cookie.ends_with("; HttpOnly; SameSite=Strict"));
    let pair = set_cookie.split(';').next().expect("pair").to_owned();

    let served = client()
        .get(format!("{base}/"))
        .header("cookie", &pair)
        .send()
        .await
        .expect("served");
    assert_eq!(served.status(), reqwest::StatusCode::OK);
    let html = served.text().await.expect("html");
    assert!(html.contains("<base href=\"./\">"));
    assert!(html.contains("globalThis[\"__DSH_BOOT__\"] = "));
    assert!(html.contains("\"release\":{\"version\":\""));
    assert!(html.contains("globalThis[\"__DSH_REMOTE_ACCESS__\"] = "));
    assert!(html.contains(
        "<script>(globalThis.__DSH_BOOT_READY__ ??= Promise.withResolvers()).resolve()</script>"
    ));

    let asset = client()
        .get(format!("{base}/asset.txt"))
        .send()
        .await
        .expect("asset");
    assert_eq!(asset.status(), reqwest::StatusCode::OK);
    assert_eq!(asset.text().await.expect("asset body"), "asset");

    let api = client()
        .post(format!("{base}/api/session/list"))
        .body(
            json!({
                "type": "client-request",
                "rpcId": "rpc-9",
                "method": "session/list",
                "payload": { "args": {} },
            })
            .to_string(),
        )
        .send()
        .await
        .expect("api");
    assert_eq!(api.status(), reqwest::StatusCode::UNAUTHORIZED);

    let api = client()
        .post(format!("{base}/api/session/list"))
        .header("cookie", &pair)
        .body(
            json!({
                "type": "client-request",
                "rpcId": "rpc-9",
                "method": "session/list",
                "payload": { "args": {} },
            })
            .to_string(),
        )
        .send()
        .await
        .expect("api");
    assert_eq!(api.status(), reqwest::StatusCode::OK);
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn connect_exchanges_the_launch_token_for_an_api_cookie() {
    let fixture = launch_fixture().await;
    let base = fixture.server.url();
    let bad = client()
        .get(format!("{base}/connect?token=launch&interactions=maybe"))
        .send()
        .await
        .expect("bad");
    assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        bad.text().await.expect("body"),
        "interactions must be declared once as answer or none\n"
    );
    let ok = client()
        .get(format!("{base}/connect?token=launch&interactions=answer"))
        .send()
        .await
        .expect("ok");
    assert_eq!(ok.status(), reqwest::StatusCode::FOUND);
    assert_eq!(
        ok.headers()
            .get("location")
            .and_then(|value| value.to_str().ok()),
        Some("./api/remote.mux")
    );
    let cookie = ok
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("cookie");
    assert!(cookie.contains("=v2."));
    fixture.server.shutdown().await;
}

async fn socket(
    server: &WebServerHandle,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{}/api/remote.mux", server.addr());
    tokio_tungstenite::connect_async(url)
        .await
        .expect("ws connect")
        .0
}

async fn next_json(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .expect("frame timeout")
            .expect("frame")
            .expect("ok frame");
        match message {
            // The mux sends Ping control frames; a client answering them never
            // turns one into a contract frame.
            WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            WsMessage::Text(text) => return serde_json::from_str(&text).expect("json frame"),
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

#[tokio::test]
async fn the_stream_mux_requires_a_credential() {
    let fixture = launch_fixture().await;
    let url = format!("ws://{}/api/remote.mux", fixture.server.addr());
    let refused = tokio_tungstenite::connect_async(url).await;
    assert!(
        refused.is_err(),
        "an unauthenticated upgrade must not open a stream mux"
    );
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn an_unmatched_api_path_is_not_the_document() {
    let fixture = anonymous_fixture().await;
    let response = client()
        .get(format!("{}/api/nope", fixture.server.url()))
        .send()
        .await
        .expect("send");
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_follow_open_receives_the_opening_snapshot() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    socket
        .send(WsMessage::Text(
            json!({
                "type": "open",
                "streamId": "st-1",
                "endpoint": "session/follow",
                "payload": {
                    "args": {
                        "request": {
                            "address": { "kind": "session", "sessionId": "s-old" },
                            "activate": true,
                            "assistantStream": true,
                        }
                    }
                },
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send");
    let frame = next_json(&mut socket).await;
    assert_eq!(frame["type"], "item");
    assert_eq!(frame["streamId"], "st-1");
    let value = &frame["value"];
    assert_eq!(value["type"], "snapshot");
    assert_eq!(value["cursor"], 0);
    assert_eq!(value["hasMore"], false);
    assert_eq!(value["header"]["id"], "s-old");
    assert_eq!(value["header"]["cwd"], "/work/old");
    assert_eq!(value["header"]["isSeeded"], false);
    assert_eq!(
        value["projections"],
        json!({
            "asOfSeq": 0,
            "values": {
                "workingDirectory": "/work/old",
                "agentPreset": null,
                "agentPresetSelectable": true,
                "modelSelection": { "lastUsed": null, "next": null },
                "permissions": { "currentValue": "workspace-write" },
                "userQuestions": { "active": [], "settled": [] },
            },
        })
    );
    assert_eq!(value["assistantStream"], json!({ "revision": 0 }));
    assert_eq!(value["records"][0]["event"]["type"], "user/message");
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_live_follow_delivers_events_published_after_the_open() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    socket
        .send(WsMessage::Text(
            json!({
                "type": "open",
                "streamId": "st-1",
                "endpoint": "session/follow",
                "payload": {
                    "args": {
                        "request": {
                            "address": { "kind": "session", "sessionId": "s-old" },
                            "activate": true,
                        }
                    }
                },
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send");
    let snapshot = next_json(&mut socket).await;
    assert_eq!(snapshot["value"]["type"], "snapshot");

    fixture
        .sessions
        .prompt(&dsh_web::PromptRequest {
            request_id: "req-live".to_owned(),
            session_id: "s-old".to_owned(),
            mode: "queue".to_owned(),
            content: vec![json!({ "type": "text", "text": "live" })],
            client_time_zone: None,
        })
        .expect("prompt");
    let (_, body) = call(
        &fixture.server,
        "session/page",
        json!({ "request": { "address": { "kind": "session", "sessionId": "s-old" } } }),
    )
    .await;
    let records = body["result"]["value"]["records"]
        .as_array()
        .expect("records");
    let event = records
        .last()
        .expect("last")
        .get("event")
        .cloned()
        .expect("event");
    let seq = event["seq"].as_u64().expect("seq");
    fixture.server.events().publish(SessionEventNotice {
        session_id: "s-old".to_owned(),
        event: dsh_session::SessionEvent {
            seq: SessionSeq::new(seq),
            time: 1_700_000_000_200,
            event_type: "user/message".to_owned(),
            data: event["data"].clone(),
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: Some(SurfaceOp::Append),
        },
    });
    let frame = next_json(&mut socket).await;
    assert_eq!(frame["type"], "item");
    assert_eq!(frame["streamId"], "st-1");
    assert_eq!(frame["value"]["type"], "event");
    assert_eq!(frame["value"]["event"]["seq"], seq);
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn an_event_observation_starts_with_ready_then_delivers_entries() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    socket
        .send(WsMessage::Text(
            json!({
                "type": "open",
                "streamId": "st-observe",
                "endpoint": "session/observeEvent",
                "payload": {
                    "args": {
                        "request": { "address": { "kind": "session", "sessionId": "s-old" } }
                    }
                },
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send");
    let ready = next_json(&mut socket).await;
    assert_eq!(ready["type"], "item");
    assert_eq!(ready["streamId"], "st-observe");
    assert_eq!(ready["value"], json!({ "type": "ready" }));
    fixture.server.events().publish(SessionEventNotice {
        session_id: "s-old".to_owned(),
        event: dsh_session::SessionEvent {
            seq: SessionSeq::new(1),
            time: 1_700_000_000_300,
            event_type: "assistant/message".to_owned(),
            data: json!({ "id": "m-2" }),
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: Some(SurfaceOp::Append),
        },
    });
    let entry = next_json(&mut socket).await;
    assert_eq!(entry["type"], "item");
    assert_eq!(entry["value"]["type"], "event");
    assert_eq!(entry["value"]["event"]["type"], "assistant/message");
    assert_eq!(entry["value"]["event"]["seq"], 1);
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn an_unopened_endpoint_fails_the_stream_without_an_end_frame() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    socket
        .send(WsMessage::Text(
            json!({
                "type": "open",
                "streamId": "st-1",
                "endpoint": "nope/nothing",
                "payload": { "args": {} },
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send");
    let error = next_json(&mut socket).await;
    assert_eq!(error["type"], "error");
    assert_eq!(error["streamId"], "st-1");
    assert_eq!(error["error"]["code"], "gateway/invocation-unavailable");
    // The oracle's mux writes the failure frame only; a following `end` would
    // be a second terminal frame. Opening another stream proves none was sent.
    socket
        .send(WsMessage::Text(
            json!({
                "type": "open",
                "streamId": "st-2",
                "endpoint": "session/observeEvent",
                "payload": {
                    "args": {
                        "request": { "address": { "kind": "session", "sessionId": "s-old" } }
                    }
                },
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send");
    let ready = next_json(&mut socket).await;
    assert_eq!(ready["streamId"], "st-2");
    assert_eq!(ready["value"], json!({ "type": "ready" }));
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_binary_frame_closes_with_the_oracle_reason() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    socket
        .send(WsMessage::Binary(vec![1, 2, 3].into()))
        .await
        .expect("send");
    let message = socket.next().await.expect("close").expect("frame");
    match message {
        WsMessage::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), 1003);
            assert_eq!(frame.reason.to_string(), "text messages required");
        }
        other => panic!("unexpected frame {other:?}"),
    }
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn a_malformed_frame_closes_with_the_oracle_reason() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    socket
        .send(WsMessage::Text("{not json".to_owned().into()))
        .await
        .expect("send");
    let message = socket.next().await.expect("close").expect("frame");
    match message {
        WsMessage::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), 1008);
            assert_eq!(frame.reason.to_string(), "invalid Remote stream request");
        }
        other => panic!("unexpected frame {other:?}"),
    }
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn the_event_stream_opens_with_ready_and_answers_an_approval() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    socket
        .send(WsMessage::Text(
            json!({
                "type": "open",
                "streamId": "events",
                "endpoint": "$events",
                "payload": { "args": {} },
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send");
    let ready = next_json(&mut socket).await;
    assert_eq!(ready["type"], "item");
    assert_eq!(ready["value"]["type"], "ready");
    let client_id = ready["value"]["clientId"]
        .as_str()
        .expect("clientId")
        .to_owned();
    assert!(ready["value"]["host"]["home"].is_string());

    let (event_id, receiver) = fixture.server.remote_events().request(
        "approval/request",
        "agent-1",
        json!({
            "toolName": "bash",
            "callId": "call-1",
            "reason": "writes outside the workspace",
        }),
    );
    let waterfall = next_json(&mut socket).await;
    assert_eq!(waterfall["type"], "item");
    let value = &waterfall["value"];
    assert_eq!(value["type"], "waterfall");
    assert_eq!(value["event"], "approval/request");
    assert_eq!(value["eventId"], event_id);
    assert_eq!(value["agentId"], "agent-1");
    assert_eq!(value["request"]["toolName"], "bash");

    let body = json!({
        "type": "client-request",
        "rpcId": "rpc-events",
        "method": "$events/result",
        "payload": {
            "args": {
                "clientId": client_id,
                "eventId": event_id,
                "outcome": { "kind": "result", "value": "allowed-once" },
            }
        },
    });
    let response = client()
        .post(format!("{}/api/$events/result", fixture.server.url()))
        .body(body.to_string())
        .send()
        .await
        .expect("result");
    let value: Value = response.json().await.expect("json");
    assert_eq!(value["result"]["ok"], true);
    assert_eq!(
        receiver.await.expect("settled"),
        dsh_web::OutcomeKind::Result(Some(json!("allowed-once")))
    );
    assert_eq!(fixture.server.remote_events().pending_count(), 0);
    fixture.server.shutdown().await;
}

#[tokio::test]
async fn shutdown_closes_an_open_stream_mux_within_the_deadline() {
    let fixture = anonymous_fixture().await;
    let mut socket = socket(&fixture.server).await;
    let started = std::time::Instant::now();
    tokio::time::timeout(std::time::Duration::from_secs(5), fixture.server.shutdown())
        .await
        .expect("shutdown completes");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    // The server closes the socket rather than leaving the client waiting.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), socket.next()).await;
}

async fn anonymous_fixture_with_plugin(port: u16) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("index.html"),
        "<html><head><title>t</title></head><body><div id=\"root\"></div></body></html>",
    )
    .expect("index");
    std::fs::write(dir.path().join("asset.txt"), "asset").expect("asset");
    let sessions = Arc::new(MemorySessions::new());
    let source: Arc<dyn SessionSource> = sessions.clone();
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_sessions(source)
            .with_plugin_http_port(port),
    )
    .await
    .expect("server");
    Fixture {
        _dir: dir,
        server,
        sessions,
    }
}

/// A sidecar route table with one custom Fetch route; every other path answers
/// the sidecar's exact no-route 404.
async fn fake_plugin_server() -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("plugin listener");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = Vec::new();
            let mut chunk = [0_u8; 2048];
            let header_end = loop {
                let Ok(read) = stream.read(&mut chunk).await else {
                    break 0;
                };
                if read == 0 {
                    break 0;
                }
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break position + 4;
                }
            };
            let head = String::from_utf8_lossy(&buffer[..header_end.min(buffer.len())]);
            let line = head.lines().next().unwrap_or_default();
            let custom = line.starts_with("POST /api/dsh-im/weixin ");
            let body = if custom {
                r#"{"type":"server-response","rpcId":"rpc-1","result":{"ok":true,"value":{"custom":true}}}"#
            } else {
                r#"{"error":"no plugin route owns this path"}"#
            };
            let status = if custom { "200 OK" } else { "404 Not Found" };
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    port
}

#[tokio::test]
async fn custom_plugin_fetch_routes_precede_the_rpc_payload_envelope() {
    let port = fake_plugin_server().await;
    let fixture = anonymous_fixture_with_plugin(port).await;
    let body = json!({
        "type": "client-request",
        "rpcId": "rpc-1",
        "method": "dsh-im/weixin",
        "payload": { "method": "connection.status", "payload": {} },
    });
    let response = client()
        .post(format!("{}/api/dsh-im/weixin", fixture.server.url()))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .expect("send");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let value = response.json::<Value>().await.expect("json");
    assert_eq!(value["result"]["value"]["custom"], json!(true));

    let (status, fallback) = call(&fixture.server, "forgePanel/revisit", json!({})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(fallback["type"], json!("server-response"));
    fixture.server.shutdown().await;
}
