use super::*;
use serde_json::json;

fn frame(body: &str) -> Vec<u8> {
    let mut framed = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    framed.extend_from_slice(body.as_bytes());
    framed
}

#[test]
fn encode_message_prefixes_the_utf8_byte_length() {
    let message = json!({"jsonrpc": "2.0", "method": "x", "params": {"s": "é"}});
    let framed = encode_message(&message);
    let text = String::from_utf8(framed).expect("utf8");
    let body = r#"{"jsonrpc":"2.0","method":"x","params":{"s":"é"}}"#;
    assert_eq!(
        text,
        format!("Content-Length: {}\r\n\r\n{body}", body.len())
    );
}

#[test]
fn decodes_one_message() {
    let mut decoder = MessageDecoder::new(1_000);
    assert_eq!(
        decoder
            .push(&frame(r#"{"id":1,"result":42}"#))
            .expect("decode"),
        vec![json!({"id": 1, "result": 42})]
    );
}

#[test]
fn decodes_multiple_messages_in_one_chunk() {
    let mut decoder = MessageDecoder::new(1_000);
    let mut chunk = frame(r#"{"a":1}"#);
    chunk.extend(frame(r#"{"b":2}"#));
    assert_eq!(
        decoder.push(&chunk).expect("decode"),
        vec![json!({"a": 1}), json!({"b": 2})]
    );
}

#[test]
fn reassembles_a_message_split_across_chunks() {
    let mut decoder = MessageDecoder::new(1_000);
    let full = frame(r#"{"hello":"world"}"#);
    assert!(decoder.push(&full[..10]).expect("partial").is_empty());
    assert_eq!(
        decoder.push(&full[10..]).expect("rest"),
        vec![json!({"hello": "world"})]
    );
}

#[test]
fn handles_a_header_split_from_its_body() {
    let mut decoder = MessageDecoder::new(1_000);
    let body = r#"{"x":1}"#;
    let header = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    assert!(decoder.push(&header).expect("header").is_empty());
    assert_eq!(
        decoder.push(body.as_bytes()).expect("body"),
        vec![json!({"x": 1})]
    );
}

#[test]
fn reads_a_case_insensitive_header_and_ignores_other_headers() {
    let mut decoder = MessageDecoder::new(1_000);
    let body = r#"{"ok":true}"#;
    let chunk = format!(
        "content-length: {}\r\nContent-Type: x\r\n\r\n{body}",
        body.len()
    );
    assert_eq!(
        decoder.push(chunk.as_bytes()).expect("decode"),
        vec![json!({"ok": true})]
    );
}

#[test]
fn rejects_a_body_over_the_size_limit() {
    let mut decoder = MessageDecoder::new(4);
    let error = decoder.push(&frame(r#"{"big":true}"#)).expect_err("big");
    assert_eq!(error.code, "LSP_MESSAGE_TOO_LARGE");
    assert!(error.message.contains("exceeds the 4-byte limit"));
}

#[test]
fn rejects_a_missing_content_length_header() {
    let mut decoder = MessageDecoder::new(1_000);
    let error = decoder.push(b"X: 1\r\n\r\n{}").expect_err("missing");
    assert_eq!(error.code, "LSP_PROTOCOL_ERROR");
    assert!(error.message.contains("missing Content-Length"));
}

#[test]
fn rejects_a_non_numeric_content_length() {
    let mut decoder = MessageDecoder::new(1_000);
    let error = decoder
        .push(b"Content-Length: abc\r\n\r\n{}")
        .expect_err("invalid");
    assert_eq!(error.code, "LSP_PROTOCOL_ERROR");
    assert!(error.message.contains("invalid Content-Length"));
}

#[test]
fn rejects_a_header_block_that_never_terminates() {
    let mut decoder = MessageDecoder::new(1_000);
    let huge = vec![b'A'; MAX_HEADER_BYTES + 1];
    let error = decoder.push(&huge).expect_err("unterminated");
    assert_eq!(error.code, "LSP_PROTOCOL_ERROR");
    assert!(error.message.contains("without a terminator"));
}

#[test]
fn rejects_an_oversized_header_block_that_includes_its_terminator() {
    let mut decoder = MessageDecoder::new(1_000);
    let huge = format!(
        "Content-Length: 2\r\nX-Fill: {}\r\n\r\n{{}}",
        "a".repeat(70_000)
    );
    let error = decoder.push(huge.as_bytes()).expect_err("header");
    assert_eq!(error.code, "LSP_PROTOCOL_ERROR");
    assert!(error.message.contains("header exceeded"));
}

#[test]
fn rejects_a_non_json_body() {
    let mut decoder = MessageDecoder::new(1_000);
    let error = decoder.push(&frame("not json")).expect_err("json");
    assert_eq!(error.code, "LSP_PROTOCOL_ERROR");
    assert!(error.message.contains("not valid JSON"));
}

use crate::connection::LspConnection;
use crate::connection::{ConnectionConfig, DefaultServerRequests};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

struct Server {
    reader: DuplexStream,
    writer: DuplexStream,
    decoder: MessageDecoder,
    pending: VecDeque<serde_json::Value>,
}

impl Server {
    async fn next(&mut self) -> serde_json::Value {
        if let Some(message) = self.pending.pop_front() {
            return message;
        }
        loop {
            let mut chunk = [0u8; 8192];
            let count = self.reader.read(&mut chunk).await.expect("server read");
            assert!(count > 0, "client closed unexpectedly");
            let messages = self.decoder.push(&chunk[..count]).expect("client frame");
            self.pending.extend(messages);
            if let Some(message) = self.pending.pop_front() {
                return message;
            }
        }
    }

    async fn send(&mut self, message: serde_json::Value) {
        let bytes = encode_message(&message);
        self.writer.write_all(&bytes).await.expect("server write");
        self.writer.flush().await.expect("server flush");
    }

    async fn send_raw(&mut self, bytes: &[u8]) {
        self.writer
            .write_all(bytes)
            .await
            .expect("server raw write");
        self.writer.flush().await.expect("server raw flush");
    }
}

fn pair_with(handler: Arc<dyn ServerRequestHandler>) -> (Arc<LspConnection>, Server) {
    let (client_out, server_read) = duplex(8192);
    let (server_write, client_in) = duplex(8192);
    let connection = Arc::new(LspConnection::with_handler(
        client_in,
        client_out,
        ConnectionConfig {
            max_message_bytes: 1_024,
        },
        handler,
    ));
    (
        connection,
        Server {
            reader: server_read,
            writer: server_write,
            decoder: MessageDecoder::new(1_024),
            pending: VecDeque::new(),
        },
    )
}

fn pair() -> (Arc<LspConnection>, Server) {
    pair_with(Arc::new(DefaultServerRequests::default()))
}

#[tokio::test]
async fn request_correlates_a_result_and_allocates_ids() {
    let (connection, mut server) = pair();
    let request = {
        let connection = Arc::clone(&connection);
        tokio::spawn(async move { connection.request("initialize", json!({"x": 1})).await })
    };
    let frame = server.next().await;
    assert_eq!(frame["id"], json!(1));
    assert_eq!(frame["method"], json!("initialize"));
    assert_eq!(frame["params"], json!({"x": 1}));
    assert_eq!(connection.peek_next_id(), 2);
    server
        .send(json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}}))
        .await;
    assert_eq!(
        request.await.expect("join").expect("result"),
        json!({"ok": true})
    );
}

#[tokio::test]
async fn request_rejects_a_json_rpc_error_response() {
    let (connection, mut server) = pair();
    let request = {
        let connection = Arc::clone(&connection);
        tokio::spawn(async move { connection.request("textDocument/hover", json!({})).await })
    };
    let _ = server.next().await;
    server
        .send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "error": {"code": -32602, "message": "bad params"},
        }))
        .await;
    let error = request.await.expect("join").expect_err("error");
    assert_eq!(error.code, "LSP_SERVER_ERROR");
    assert!(error.message.contains("-32602"));
    assert!(error.message.contains("bad params"));
}

#[tokio::test]
async fn notify_and_cancel_write_frames_without_ids() {
    let (connection, mut server) = pair();
    connection
        .notify("textDocument/didOpen", json!({"uri": "file:///a"}))
        .await
        .expect("notify");
    let frame = server.next().await;
    assert_eq!(frame["method"], json!("textDocument/didOpen"));
    assert!(frame.get("id").is_none());

    connection.cancel(7).await.expect("cancel");
    let frame = server.next().await;
    assert_eq!(frame["method"], json!("$/cancelRequest"));
    assert_eq!(frame["params"], json!({"id": 7}));
    assert!(frame.get("id").is_none());
}

#[tokio::test]
async fn answers_workspace_configuration_from_static_config() {
    let (_, mut server) = pair_with(Arc::new(DefaultServerRequests {
        configuration: json!({"a": 1}),
    }));
    server
        .send(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "workspace/configuration",
            "params": {"items": [{}, {}]},
        }))
        .await;
    let response = server.next().await;
    assert_eq!(response["id"], json!(7));
    assert_eq!(response["result"], json!([{"a": 1}, {"a": 1}]));
}

#[tokio::test]
async fn refuses_workspace_apply_edit_and_accepts_lifecycle_requests() {
    let (_, mut server) = pair();
    server
        .send(json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "workspace/applyEdit",
            "params": {"edit": {}},
        }))
        .await;
    let response = server.next().await;
    assert_eq!(response["error"]["code"], json!(-32601));
    assert_eq!(
        response["error"]["message"],
        json!("workspace/applyEdit is not permitted by this host")
    );

    server
        .send(json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "client/registerCapability",
            "params": {},
        }))
        .await;
    let response = server.next().await;
    assert_eq!(response["result"], serde_json::Value::Null);
}

#[tokio::test]
async fn a_framing_failure_rejects_pending_requests() {
    let (connection, mut server) = pair();
    let request = {
        let connection = Arc::clone(&connection);
        tokio::spawn(async move { connection.request("initialize", json!({})).await })
    };
    let _ = server.next().await;
    server.send_raw(b"X: 1\r\n\r\n{}").await;
    let error = request.await.expect("join").expect_err("fatal");
    assert_eq!(error.code, "LSP_PROTOCOL_ERROR");
    assert!(connection.failed());
}

#[tokio::test]
async fn eof_closes_the_connection_and_rejects_later_requests() {
    let (connection, server) = pair();
    drop(server);
    connection.closed().await;
    let error = connection
        .request("initialize", json!({}))
        .await
        .expect_err("closed");
    assert_eq!(error.code, "LSP_SERVER_EXITED");
    assert_eq!(error.message, "language server exited");
}

#[tokio::test]
async fn a_write_failure_fails_the_connection() {
    let (connection, server) = pair();
    drop(server);
    let error = connection
        .notify("initialized", json!({}))
        .await
        .expect_err("write");
    assert_eq!(error.code, "LSP_SERVER_EXITED");
    assert!(connection.failed());
}

#[cfg(unix)]
mod process {
    use super::*;
    use crate::process::{LspProcess, LspProcessSpec};
    use std::time::Duration;

    fn spec(script: String) -> LspProcessSpec {
        LspProcessSpec {
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), script],
            kill_grace_ms: 100,
            ..LspProcessSpec::default()
        }
    }

    #[tokio::test]
    async fn spawns_a_server_and_correlates_its_fixed_response() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let script = format!(
            "printf 'Content-Length: {}\\r\\n\\r\\n{}'; sleep 60",
            body.len(),
            body
        );
        let process = LspProcess::spawn(spec(script)).expect("spawn");

        let result = process
            .connection()
            .request("initialize", json!({}))
            .await
            .expect("request");

        assert_eq!(result, json!({"ok": true}));
        process.terminate().await;
    }

    #[tokio::test]
    async fn captures_stderr_and_runs_in_the_configured_directory() {
        let temp = tempfile::tempdir().expect("temp");
        let cwd = std::fs::canonicalize(temp.path()).expect("canonical");
        let mut process_spec = spec("printf 'hello\\n' >&2; pwd >&2; sleep 60".to_owned());
        process_spec.cwd = cwd.clone();
        let process = LspProcess::spawn(process_spec).expect("spawn");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            let tail = process.stderr_tail();
            if tail.contains("hello") && tail.contains(&cwd.to_string_lossy().to_string()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let tail = process.stderr_tail();
        assert!(tail.contains("hello"), "{tail}");
        assert!(tail.contains(&cwd.to_string_lossy().to_string()), "{tail}");
        process.terminate().await;
    }

    #[tokio::test]
    async fn a_missing_executable_is_a_spawn_failure() {
        let error = LspProcess::spawn(LspProcessSpec {
            command: "definitely-not-a-real-lsp-server".to_owned(),
            ..LspProcessSpec::default()
        })
        .expect_err("spawn");
        assert_eq!(error.code, "LSP_SPAWN_FAILED");
        assert!(error.message.contains("language server process failed"));
    }

    #[tokio::test]
    async fn terminate_waits_for_exit_and_closes_the_connection() {
        let process = LspProcess::spawn(spec("sleep 60".to_owned())).expect("spawn");
        process.terminate().await;
        assert!(process.exited());
        process.connection().closed().await;
        let error = process
            .connection()
            .request("initialize", json!({}))
            .await
            .expect_err("closed");
        assert_eq!(error.code, "LSP_SERVER_EXITED");
    }
}

mod translate {
    use super::*;
    use crate::seam::{LspOperation, LspPosition, LspRange};
    use crate::translate::{
        initialize_capabilities, negotiate_position_encoding, normalize_hover, normalize_locations,
        request_method, supports_operation, supports_transient_open,
    };

    fn range() -> LspRange {
        LspRange {
            start: LspPosition {
                line: 1,
                character: 2,
            },
            end: LspPosition {
                line: 1,
                character: 5,
            },
        }
    }

    fn wire_range() -> serde_json::Value {
        json!({"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}})
    }

    #[test]
    fn maps_each_operation_to_its_request() {
        assert_eq!(
            request_method(LspOperation::GoToDefinition),
            "textDocument/definition"
        );
        assert_eq!(
            request_method(LspOperation::FindReferences),
            "textDocument/references"
        );
        assert_eq!(
            request_method(LspOperation::GoToImplementation),
            "textDocument/implementation"
        );
        assert_eq!(request_method(LspOperation::Hover), "textDocument/hover");
    }

    #[test]
    fn reads_the_provider_slot_for_each_operation() {
        let capabilities = json!({
            "definitionProvider": true,
            "referencesProvider": {"workDoneProgress": true},
            "implementationProvider": false,
        });
        assert!(supports_operation(
            &capabilities,
            LspOperation::GoToDefinition
        ));
        assert!(supports_operation(
            &capabilities,
            LspOperation::FindReferences
        ));
        assert!(!supports_operation(
            &capabilities,
            LspOperation::GoToImplementation
        ));
        assert!(!supports_operation(&capabilities, LspOperation::Hover));
    }

    #[test]
    fn transient_open_accepts_legacy_kinds_and_explicit_open_close() {
        for (sync, expected) in [
            (Some(json!(1)), true),
            (Some(json!(2)), true),
            (Some(json!(0)), false),
            (None, false),
            (Some(json!({"openClose": true})), true),
            (Some(json!({"openClose": false, "change": 2})), false),
            (Some(json!({"change": 1})), false),
            (Some(json!({})), false),
        ] {
            assert_eq!(supports_transient_open(sync.as_ref()), expected, "{sync:?}");
        }
    }

    #[test]
    fn negotiates_utf16_and_rejects_other_encodings() {
        assert_eq!(
            negotiate_position_encoding(None).expect("default"),
            "utf-16"
        );
        assert_eq!(
            negotiate_position_encoding(Some("utf-16")).expect("utf-16"),
            "utf-16"
        );
        let error = negotiate_position_encoding(Some("utf-8")).expect_err("utf-8");
        assert_eq!(error.code, "LSP_UNSUPPORTED_ENCODING");
        assert!(
            error
                .message
                .contains("unsupported position encoding \"utf-8\"")
        );
    }

    #[test]
    fn reads_initialize_capabilities() {
        let result = json!({"capabilities": {"hoverProvider": true}});
        let capabilities = initialize_capabilities(&result).expect("capabilities");
        assert_eq!(capabilities["hoverProvider"], json!(true));
        for result in [
            json!(null),
            json!([]),
            json!({}),
            json!({"capabilities": []}),
        ] {
            let error = initialize_capabilities(&result).expect_err("malformed");
            assert_eq!(error.code, "LSP_MALFORMED_RESPONSE");
        }
    }

    #[test]
    fn normalizes_navigation_payloads() {
        assert!(
            normalize_locations(Some(&serde_json::Value::Null))
                .expect("null")
                .is_empty()
        );
        assert_eq!(
            normalize_locations(Some(&json!({"uri": "file:///a", "range": wire_range()})))
                .expect("single"),
            vec![crate::seam::LspLocation {
                uri: "file:///a".to_owned(),
                range: range(),
            }]
        );
        let array = normalize_locations(Some(&json!([
            {"uri": "file:///a", "range": wire_range()},
            {"uri": "file:///b", "range": wire_range()},
        ])))
        .expect("array");
        assert_eq!(
            array
                .iter()
                .map(|location| location.uri.as_str())
                .collect::<Vec<_>>(),
            vec!["file:///a", "file:///b"]
        );
        let link = normalize_locations(Some(&json!([{
            "targetUri": "file:///c",
            "targetSelectionRange": wire_range(),
            "targetRange": wire_range(),
        }])))
        .expect("link");
        assert_eq!(link[0].uri, "file:///c");
        assert_eq!(link[0].range, range());
    }

    #[test]
    fn rejects_malformed_navigation_payloads() {
        let missing = normalize_locations(None).expect_err("missing");
        assert_eq!(missing.code, "LSP_MALFORMED_RESPONSE");
        for payload in [
            json!([42]),
            json!([{"nope": true}]),
            json!([{"uri": "file:///a", "range": "nope"}]),
            json!([{"uri": "file:///a", "range": {"start": null, "end": null}}]),
            json!([{"uri": "file:///a", "range": {"start": {"line": -1, "character": 0}, "end": {"line": 1, "character": 5}}}]),
            json!([{"uri": "file:///a", "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1.5, "character": 5}}}]),
        ] {
            let error = normalize_locations(Some(&payload)).expect_err("malformed");
            assert_eq!(error.code, "LSP_MALFORMED_RESPONSE", "{payload}");
        }
        assert!(
            normalize_locations(Some(&json!([42])))
                .expect_err("non-object")
                .message
                .contains("non-object")
        );
        assert!(
            normalize_locations(Some(&json!([{"nope": true}])))
                .expect_err("neither")
                .message
                .contains("neither a Location nor a LocationLink")
        );
    }

    #[test]
    fn normalizes_hover_encodings() {
        assert!(
            normalize_hover(Some(&serde_json::Value::Null))
                .expect("null")
                .is_none()
        );
        assert_eq!(
            normalize_hover(Some(
                &json!({"contents": {"kind": "markdown", "value": "# H"}, "range": wire_range()})
            ))
            .expect("markup"),
            Some(crate::seam::LspHover {
                contents: "# H".to_owned(),
                range: Some(range()),
            })
        );
        assert_eq!(
            normalize_hover(Some(&json!({"contents": "plain text"}))).expect("string"),
            Some(crate::seam::LspHover {
                contents: "plain text".to_owned(),
                range: None,
            })
        );
        assert_eq!(
            normalize_hover(Some(
                &json!({"contents": {"language": "ts", "value": "const x = 1"}})
            ))
            .expect("marked object")
            .expect("hover")
            .contents,
            "```ts\nconst x = 1\n```"
        );
        assert_eq!(
            normalize_hover(Some(
                &json!({"contents": ["a", {"language": "ts", "value": "b"}]})
            ))
            .expect("marked array")
            .expect("hover")
            .contents,
            "a\n\n```ts\nb\n```"
        );
        assert!(
            normalize_hover(Some(
                &json!({"contents": {"kind": "plaintext", "value": ""}})
            ))
            .expect("empty")
            .is_none()
        );
    }

    #[test]
    fn rejects_malformed_hover_payloads() {
        let missing = normalize_hover(None).expect_err("missing");
        assert_eq!(missing.code, "LSP_MALFORMED_RESPONSE");
        for payload in [
            json!(42),
            json!({"contents": {"kind": "markdown", "value": 42}}),
            json!({"contents": {"weird": true}}),
            json!({"contents": 42}),
            json!({"contents": ["ok", {"language": "ts", "value": 42}]}),
            json!({"contents": [null]}),
            json!({"range": wire_range()}),
            json!({"contents": "x", "range": {"start": {"line": 1}}}),
        ] {
            let error = normalize_hover(Some(&payload)).expect_err("malformed");
            assert_eq!(error.code, "LSP_MALFORMED_RESPONSE", "{payload}");
        }
        assert!(
            normalize_hover(Some(&json!(42)))
                .expect_err("object")
                .message
                .contains("was not an object")
        );
        assert!(
            normalize_hover(Some(&json!({"contents": {"weird": true}})))
                .expect_err("contents")
                .message
                .contains("were not MarkupContent")
        );
        assert!(
            normalize_hover(Some(&json!({"range": wire_range()})))
                .expect_err("missing contents")
                .message
                .contains("no contents")
        );
    }
}

#[cfg(unix)]
mod instance_tests {
    use crate::instance::{HostSource, InstanceSpec, LspInstance};
    use crate::process::LspProcessSpec;
    use crate::seam::{
        LspHover, LspLocation, LspOperation, LspPosition, LspProviderQuery, LspQueryResult,
        LspRange,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    const SCRIPT: &str = r#"
let buf=Buffer.alloc(0);
const caps=JSON.parse(process.env.LSP_CAPS||'{"hoverProvider":true,"definitionProvider":true,"textDocumentSync":{"openClose":true}}');
function send(m){const b=Buffer.from(JSON.stringify(m));process.stdout.write('Content-Length: '+b.length+'\r\n\r\n'+b)}
function handle(m){
 if(m.method==='initialize'){send({jsonrpc:'2.0',id:m.id,result:{capabilities:caps}})}
 else if(m.method==='initialized'||m.method==='textDocument/didOpen'||m.method==='textDocument/didClose'){}
 else if(m.method==='textDocument/hover'){if(process.env.LSP_SILENT!=='1')send({jsonrpc:'2.0',id:m.id,result:{contents:{kind:'markdown',value:'# H'}}})}
 else if(m.method==='textDocument/definition'){send({jsonrpc:'2.0',id:m.id,result:{uri:'file:///target.ts',range:{start:{line:0,character:0},end:{line:0,character:1}}}})}
 else if(m.method==='shutdown'){send({jsonrpc:'2.0',id:m.id,result:null})}
 else if(m.method==='exit'){process.exit(0)}
}
process.stdin.on('data',(chunk)=>{buf=Buffer.concat([buf,chunk]);for(;;){const i=buf.indexOf('\r\n\r\n');if(i<0)return;const m=/Content-Length: (\d+)/i.exec(buf.slice(0,i).toString());if(!m)process.exit(1);const n=+m[1];const start=i+4;if(buf.length<start+n)return;const msg=JSON.parse(buf.slice(start,start+n).toString());buf=buf.slice(start+n);handle(msg)}});
"#;

    fn node_available() -> bool {
        std::process::Command::new("node")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn instance(capabilities: Value, silent: bool) -> LspInstance {
        let mut env = BTreeMap::new();
        env.insert("LSP_CAPS".to_owned(), capabilities.to_string());
        if silent {
            env.insert("LSP_SILENT".to_owned(), "1".to_owned());
        }
        LspInstance::new(InstanceSpec {
            process: LspProcessSpec {
                command: "node".to_owned(),
                args: vec!["-e".to_owned(), SCRIPT.to_owned()],
                env,
                kill_grace_ms: 100,
                ..LspProcessSpec::default()
            },
            workspace_uri: "file:///workspace".to_owned(),
            shutdown_timeout_ms: 500,
            cancel_grace_ms: 100,
            ..InstanceSpec::default()
        })
        .expect("instance")
    }

    fn full_capabilities() -> Value {
        json!({
            "hoverProvider": true,
            "definitionProvider": true,
            "textDocumentSync": {"openClose": true},
        })
    }

    fn request(operation: LspOperation) -> LspProviderQuery {
        LspProviderQuery {
            operation,
            file_path: "/workspace/a.ts".to_owned(),
            position: LspPosition {
                line: 0,
                character: 0,
            },
            workspace_root: "/workspace".to_owned(),
            language_id: "typescript".to_owned(),
        }
    }

    fn source() -> HostSource {
        HostSource {
            file_url: "file:///workspace/a.ts".to_owned(),
            text: "const x = 1\n".to_owned(),
        }
    }

    #[tokio::test]
    async fn hovers_then_disposes() {
        if !node_available() {
            return;
        }
        let instance = instance(full_capabilities(), false);
        let result = instance
            .query(&request(LspOperation::Hover), &source(), None)
            .await
            .expect("hover");
        assert_eq!(
            result,
            LspQueryResult::Hover {
                hover: Some(LspHover {
                    contents: "# H".to_owned(),
                    range: None,
                }),
            }
        );
        instance.dispose().await;
        assert!(instance.dead());
        instance.dispose().await;
    }

    #[tokio::test]
    async fn normalizes_definition_locations() {
        if !node_available() {
            return;
        }
        let instance = instance(full_capabilities(), false);
        let result = instance
            .query(&request(LspOperation::GoToDefinition), &source(), None)
            .await
            .expect("definition");
        assert_eq!(
            result,
            LspQueryResult::Locations {
                locations: vec![LspLocation {
                    uri: "file:///target.ts".to_owned(),
                    range: LspRange {
                        start: LspPosition {
                            line: 0,
                            character: 0,
                        },
                        end: LspPosition {
                            line: 0,
                            character: 1,
                        },
                    },
                }],
                resolved_workspace_uri: "file:///workspace".to_owned(),
            }
        );
        instance.dispose().await;
    }

    #[tokio::test]
    async fn rejects_an_operation_the_server_does_not_advertise() {
        if !node_available() {
            return;
        }
        let instance = instance(
            json!({
                "hoverProvider": true,
                "textDocumentSync": {"openClose": true},
            }),
            false,
        );
        let error = instance
            .query(&request(LspOperation::GoToDefinition), &source(), None)
            .await
            .expect_err("unsupported");
        assert_eq!(error.code, "LSP_UNSUPPORTED_OPERATION");
        assert!(
            error
                .message
                .contains("server does not support goToDefinition")
        );
        instance.dispose().await;
    }

    #[tokio::test]
    async fn cancellation_terminates_a_hover_the_server_never_answers() {
        if !node_available() {
            return;
        }
        let instance = instance(full_capabilities(), true);
        let token = CancellationToken::new();
        let cancel = {
            let token = token.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                token.cancel();
            })
        };
        let error = instance
            .query(&request(LspOperation::Hover), &source(), Some(&token))
            .await
            .expect_err("cancelled");
        assert_eq!(error.code, "CANCELLED");
        cancel.await.expect("cancel task");
        assert!(instance.dead());
    }
}

mod registry_tests {
    use crate::LspError;
    use crate::registry::{LspProvider, LspRegistry, final_extension};
    use crate::seam::{
        LspOperation, LspPosition, LspProviderQuery, LspQueryRequest, LspQueryResult,
    };
    use async_trait::async_trait;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    struct ScriptedProvider {
        id: String,
        extensions: BTreeMap<String, String>,
        result: LspQueryResult,
        seen: Mutex<Vec<LspProviderQuery>>,
        signals: Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl LspProvider for ScriptedProvider {
        fn id(&self) -> &str {
            &self.id
        }

        fn extension_to_language(&self) -> &BTreeMap<String, String> {
            &self.extensions
        }

        async fn query(
            &self,
            request: &LspProviderQuery,
            cancellation: Option<&CancellationToken>,
        ) -> Result<LspQueryResult, LspError> {
            self.seen.lock().expect("seen").push(request.clone());
            self.signals
                .lock()
                .expect("signals")
                .push(cancellation.is_some());
            Ok(self.result.clone())
        }
    }

    fn empty_locations() -> LspQueryResult {
        LspQueryResult::Locations {
            locations: Vec::new(),
            resolved_workspace_uri: "file:///ws".to_owned(),
        }
    }

    fn provider(
        id: &str,
        extensions: &[(&str, &str)],
        result: LspQueryResult,
    ) -> Arc<ScriptedProvider> {
        Arc::new(ScriptedProvider {
            id: id.to_owned(),
            extensions: extensions
                .iter()
                .map(|(extension, language)| ((*extension).to_owned(), (*language).to_owned()))
                .collect(),
            result,
            seen: Mutex::new(Vec::new()),
            signals: Mutex::new(Vec::new()),
        })
    }

    fn request(file_path: &str, operation: LspOperation) -> LspQueryRequest {
        LspQueryRequest {
            operation,
            file_path: file_path.to_owned(),
            position: LspPosition {
                line: 0,
                character: 0,
            },
            workspace_root: "/ws".to_owned(),
        }
    }

    #[test]
    fn final_extension_lowercases_and_keeps_only_the_last_extension() {
        assert_eq!(final_extension("src/Foo.TS"), ".ts");
        assert_eq!(final_extension("a/b/foo.d.ts"), ".ts");
        assert_eq!(final_extension("C:\\proj\\Main.CS"), ".cs");
        assert_eq!(final_extension("Makefile"), "");
        assert_eq!(final_extension(".bashrc"), "");
        assert_eq!(final_extension("dir.d/file"), "");
    }

    #[tokio::test]
    async fn routes_a_query_and_releases_on_dispose() {
        let registry = LspRegistry::new();
        let provider = provider("ts", &[(".ts", "typescript")], empty_locations());
        let registration = registry
            .register_provider(provider.clone())
            .expect("register");
        assert_eq!(registration.id(), "ts");
        assert_eq!(
            registry
                .query(&request("a.ts", LspOperation::GoToDefinition), None)
                .await
                .expect("query"),
            empty_locations()
        );
        {
            let seen = provider.seen.lock().expect("seen");
            assert_eq!(seen[0].language_id, "typescript");
            assert_eq!(seen[0].file_path, "a.ts");
        }
        registration.dispose();
        assert_eq!(registration.id(), "ts");
        let error = registry
            .query(&request("a.ts", LspOperation::GoToDefinition), None)
            .await
            .expect_err("released");
        assert_eq!(error.code, "LSP_UNAVAILABLE");
    }

    #[tokio::test]
    async fn normalizes_extension_keys() {
        let registry = LspRegistry::new();
        let provider = provider("ts", &[("TS", "typescript")], empty_locations());
        let _registration = registry
            .register_provider(provider.clone())
            .expect("register");
        registry
            .query(&request("a.ts", LspOperation::Hover), None)
            .await
            .expect("query");
        assert_eq!(
            provider.seen.lock().expect("seen")[0].language_id,
            "typescript"
        );
    }

    #[tokio::test]
    async fn rejects_malformed_registrations_without_publishing() {
        let registry = LspRegistry::new();
        let cases: Vec<(Arc<ScriptedProvider>, &str)> = vec![
            (
                provider("  ", &[(".ts", "typescript")], empty_locations()),
                "LSP_INVALID_PROVIDER",
            ),
            (
                provider("ts", &[], empty_locations()),
                "LSP_INVALID_PROVIDER",
            ),
            (
                provider("ts", &[(".tar.gz", "archive")], empty_locations()),
                "LSP_INVALID_PROVIDER",
            ),
            (
                provider("ts", &[(".ts", "  ")], empty_locations()),
                "LSP_INVALID_PROVIDER",
            ),
            (
                provider(
                    "ts",
                    &[(".ts", "typescript"), ("TS", "ts2")],
                    empty_locations(),
                ),
                "LSP_INVALID_PROVIDER",
            ),
        ];
        for (provider, code) in cases {
            let error = registry.register_provider(provider).expect_err("invalid");
            assert_eq!(error.code, code);
        }
        assert!(
            registry
                .query(&request("a.ts", LspOperation::Hover), None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn conflicts_are_atomic_and_leave_no_partial_reservation() {
        let registry = LspRegistry::new();
        let _ts = registry
            .register_provider(provider("ts", &[(".ts", "typescript")], empty_locations()))
            .expect("ts");
        assert_eq!(
            registry
                .register_provider(provider(
                    "other",
                    &[(".ts", "other-lang")],
                    empty_locations()
                ))
                .expect_err("extension")
                .code,
            "LSP_CONFLICT"
        );
        assert_eq!(
            registry
                .register_provider(provider(
                    "ts",
                    &[(".tsx", "typescriptreact")],
                    empty_locations()
                ))
                .expect_err("id")
                .code,
            "LSP_CONFLICT"
        );
        assert_eq!(
            registry
                .register_provider(provider(
                    "py-ts",
                    &[(".py", "python"), (".ts", "x")],
                    empty_locations(),
                ))
                .expect_err("partial")
                .code,
            "LSP_CONFLICT"
        );
        assert_eq!(
            registry
                .query(&request("a.py", LspOperation::Hover), None)
                .await
                .expect_err("unreserved")
                .code,
            "LSP_UNAVAILABLE"
        );
    }

    #[tokio::test]
    async fn disposal_releases_every_extension_and_the_id() {
        let registry = LspRegistry::new();
        {
            let _registration = registry
                .register_provider(provider(
                    "multi",
                    &[(".ts", "typescript"), (".tsx", "typescriptreact")],
                    empty_locations(),
                ))
                .expect("register");
        }
        for file in ["a.ts", "a.tsx"] {
            assert_eq!(
                registry
                    .query(&request(file, LspOperation::Hover), None)
                    .await
                    .expect_err("released")
                    .code,
                "LSP_UNAVAILABLE"
            );
        }
        registry
            .register_provider(provider(
                "multi",
                &[(".ts", "typescript")],
                empty_locations(),
            ))
            .expect("reusable id");
    }

    #[tokio::test]
    async fn selection_is_order_independent_and_forwards_cancellation() {
        let registry = LspRegistry::new();
        let hover = LspQueryResult::Hover { hover: None };
        let ts = provider("ts", &[(".ts", "typescript")], hover.clone());
        let py = provider("py", &[(".py", "python")], empty_locations());
        let _ts_registration = registry.register_provider(ts.clone()).expect("ts");
        let _py_registration = registry.register_provider(py).expect("py");
        assert_eq!(
            registry
                .query(&request("a.py", LspOperation::Hover), None)
                .await
                .expect("py"),
            empty_locations()
        );
        let token = CancellationToken::new();
        assert_eq!(
            registry
                .query(&request("a.ts", LspOperation::Hover), Some(&token))
                .await
                .expect("ts"),
            hover
        );
        assert!(ts.signals.lock().expect("signals")[0]);
    }
}

#[cfg(unix)]
mod provider_tests {
    use crate::provider::{
        LocalLspConfig, LocalLspProvider, LocalLspServers, compose_local_servers,
        resolve_executable,
    };
    use crate::registry::LspProvider;
    use crate::registry::LspRegistry;
    use crate::seam::LspQueryRequest;
    use crate::seam::{LspHover, LspOperation, LspPosition, LspProviderQuery, LspQueryResult};
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    const SCRIPT: &str = r#"
let buf=Buffer.alloc(0);
function send(m){const b=Buffer.from(JSON.stringify(m));process.stdout.write('Content-Length: '+b.length+'\r\n\r\n'+b)}
function handle(m){
 if(m.method==='initialize'){send({jsonrpc:'2.0',id:m.id,result:{capabilities:{hoverProvider:true,definitionProvider:true,textDocumentSync:{openClose:true}}}})}
 else if(m.method==='initialized'||m.method==='textDocument/didOpen'||m.method==='textDocument/didClose'){}
 else if(m.method==='textDocument/hover'){send({jsonrpc:'2.0',id:m.id,result:{contents:{kind:'markdown',value:'# H'}}})}
 else if(m.method==='shutdown'){send({jsonrpc:'2.0',id:m.id,result:null})}
 else if(m.method==='exit'){process.exit(0)}
}
process.stdin.on('data',(chunk)=>{buf=Buffer.concat([buf,chunk]);for(;;){const i=buf.indexOf('\r\n\r\n');if(i<0)return;const m=/Content-Length: (\d+)/i.exec(buf.slice(0,i).toString());if(!m)process.exit(1);const n=+m[1];const start=i+4;if(buf.length<start+n)return;const msg=JSON.parse(buf.slice(start,start+n).toString());buf=buf.slice(start+n);handle(msg)}});
"#;

    fn node_available() -> bool {
        std::process::Command::new("node")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn extensions() -> BTreeMap<String, String> {
        BTreeMap::from([(".ts".to_owned(), "typescript".to_owned())])
    }

    fn config() -> LocalLspConfig {
        LocalLspConfig {
            command: "node".to_owned(),
            args: vec!["-e".to_owned(), SCRIPT.to_owned()],
            extension_to_language: extensions(),
            kill_grace_ms: 100,
            shutdown_timeout_ms: 500,
            ..LocalLspConfig::default()
        }
    }

    fn provider(config: LocalLspConfig) -> LocalLspProvider {
        LocalLspProvider::new("ts", config).expect("provider")
    }

    fn query(workspace: &Path, file_path: &str) -> LspProviderQuery {
        LspProviderQuery {
            operation: LspOperation::Hover,
            file_path: file_path.to_owned(),
            position: LspPosition {
                line: 0,
                character: 0,
            },
            workspace_root: workspace.to_string_lossy().into_owned(),
            language_id: "typescript".to_owned(),
        }
    }

    #[test]
    fn resolves_an_executable_on_the_overridden_path_and_skips_empty_segments() {
        let temp = tempfile::tempdir().expect("temp");
        let bin = temp.path().join("bin");
        std::fs::create_dir(&bin).expect("bin");
        let executable = bin.join("fake-lsp");
        std::fs::write(&executable, "#!/bin/sh\nexit 0\n").expect("script");
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
            .expect("mode");
        let env = BTreeMap::from([("PATH".to_owned(), format!("::{}:", bin.display()))]);
        assert_eq!(
            resolve_executable("fake-lsp", &env).expect("resolved"),
            executable
        );
        let missing = resolve_executable("not-there", &BTreeMap::new()).expect_err("missing");
        assert!(missing.message.contains("was not found on PATH"));
    }

    #[test]
    fn validates_bounds_before_publishing() {
        let mut invalid = config();
        invalid.kill_grace_ms = 0;
        let error = invalid.validate("bad-budget").expect_err("timer");
        assert!(error.message.contains("servers.bad-budget.killGraceMs"));
        invalid.kill_grace_ms = 1;
        invalid.max_document_bytes = 0;
        let error = invalid.validate("bad-cap").expect_err("cap");
        assert!(error.message.contains("servers.bad-cap.maxDocumentBytes"));
        let error = LocalLspProvider::new("", config()).expect_err("id");
        assert_eq!(error.code, "LSP_INVALID_PROVIDER");
    }

    #[tokio::test]
    async fn queries_and_reuses_one_instance_for_the_workspace() {
        if !node_available() {
            return;
        }
        let temp = tempfile::tempdir().expect("temp");
        let workspace = temp.path().join("ws");
        std::fs::create_dir(&workspace).expect("ws");
        std::fs::write(workspace.join("a.ts"), "const x = 1\n").expect("source");
        let provider = provider(config());

        let result = provider
            .query(&query(&workspace, "a.ts"), None)
            .await
            .expect("hover");
        assert_eq!(
            result,
            LspQueryResult::Hover {
                hover: Some(LspHover {
                    contents: "# H".to_owned(),
                    range: None,
                }),
            }
        );
        provider
            .query(&query(&workspace, "a.ts"), None)
            .await
            .expect("second");
        assert_eq!(provider.live_instances().await, 1);
        provider.dispose_all().await;
        assert_eq!(provider.live_instances().await, 0);
        let error = provider
            .query(&query(&workspace, "a.ts"), None)
            .await
            .expect_err("disposed");
        assert_eq!(error.code, "LSP_DISPOSED");
    }

    #[tokio::test]
    async fn refuses_a_source_outside_the_workspace() {
        let temp = tempfile::tempdir().expect("temp");
        let workspace = temp.path().join("ws");
        std::fs::create_dir(&workspace).expect("ws");
        std::fs::write(temp.path().join("outside.ts"), "x\n").expect("outside");
        let provider = provider(config());
        let error = provider
            .query(&query(&workspace, "../outside.ts"), None)
            .await
            .expect_err("outside");
        assert_eq!(error.code, "LSP_FILE_OUTSIDE_WORKSPACE");
    }

    #[tokio::test]
    async fn refuses_an_oversized_source() {
        let temp = tempfile::tempdir().expect("temp");
        let workspace = temp.path().join("ws");
        std::fs::create_dir(&workspace).expect("ws");
        std::fs::write(workspace.join("a.ts"), "const x = 1\n").expect("source");
        let mut config = config();
        config.max_document_bytes = 4;
        let provider = provider(config);
        let error = provider
            .query(&query(&workspace, "a.ts"), None)
            .await
            .expect_err("large");
        assert_eq!(error.code, "FS_TOO_LARGE");
    }
    #[test]
    fn parses_the_server_table_with_every_default() {
        let table = LocalLspServers::parse(
            r#"{"servers":{"ts":{"command":"node","extensionToLanguage":{".ts":"typescript"}}}}"#,
        )
        .expect("table");
        let config = &table.servers["ts"];
        assert_eq!(config.command, "node");
        assert!(config.args.is_empty());
        assert!(config.env.is_empty());
        assert_eq!(
            config.extension_to_language.get(".ts").map(String::as_str),
            Some("typescript")
        );
        assert_eq!(config.initialization_options, serde_json::Value::Null);
        assert_eq!(config.configuration, serde_json::Value::Null);
        assert_eq!(config.max_message_bytes, 16_000_000);
        assert_eq!(config.max_stderr_bytes, 1_000_000);
        assert_eq!(config.max_document_bytes, 4_000_000);
        assert_eq!(config.shutdown_timeout_ms, 5_000);
        assert_eq!(config.kill_grace_ms, 2_000);
        assert!(LocalLspServers::parse("{}").is_err());
        assert!(LocalLspServers::parse("{").is_err());
    }

    #[test]
    fn rejects_an_empty_server_table_and_empty_ids() {
        let empty = LocalLspServers {
            servers: BTreeMap::new(),
        };
        let error = empty.validate().expect_err("empty table");
        assert!(error.message.contains("at least one server"), "{error}");

        let mut table = LocalLspServers::parse(
            r#"{"servers":{"ts":{"command":"node","extensionToLanguage":{".ts":"typescript"}}}}"#,
        )
        .expect("table");
        table.servers.insert("  ".to_owned(), config());
        let error = table.validate().expect_err("empty id");
        assert!(
            error
                .message
                .contains("server ids must be non-empty strings"),
            "{error}"
        );

        let mut table = LocalLspServers::parse(
            r#"{"servers":{"bad":{"command":"node","extensionToLanguage":{".ts":"typescript"}}}}"#,
        )
        .expect("table");
        table.servers.get_mut("bad").expect("entry").kill_grace_ms = 0;
        let error = table.validate().expect_err("timer");
        assert!(error.message.contains("servers.bad.killGraceMs"), "{error}");
    }

    #[test]
    fn refuses_a_command_that_is_not_an_executable_file() {
        let temp = tempfile::tempdir().expect("temp");
        let plain = temp.path().join("plain.txt");
        std::fs::write(&plain, "plain text").expect("write");
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).expect("mode");
        let error =
            resolve_executable(plain.to_str().expect("path"), &BTreeMap::new()).expect_err("file");
        assert!(
            error.message.contains("is not an executable file"),
            "{error}"
        );
        let error = resolve_executable(temp.path().to_str().expect("path"), &BTreeMap::new())
            .expect_err("directory");
        assert!(
            error.message.contains("is not an executable file"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn composes_routes_and_rolls_back_on_a_conflict() {
        if !node_available() {
            return;
        }
        let first = LocalLspServers::parse(
            r#"{"servers":{"ts":{"command":"node","extensionToLanguage":{".ts":"typescript"}}}}"#,
        )
        .expect("first table");
        let registry = LspRegistry::new();
        let composition = compose_local_servers(&first, &registry).expect("composed");
        assert_eq!(composition.providers().len(), 1);

        let overlapping = LocalLspServers::parse(
            r#"{"servers":{"js":{"command":"node","extensionToLanguage":{".js":"javascript"}},"ts2":{"command":"node","extensionToLanguage":{".ts":"typescript"}}}}"#,
        )
        .expect("overlapping table");
        let error = compose_local_servers(&overlapping, &registry).expect_err("conflict");
        assert_eq!(error.code, "LSP_CONFLICT");
        let request = LspQueryRequest {
            operation: LspOperation::Hover,
            file_path: "a.js".to_owned(),
            position: LspPosition {
                line: 0,
                character: 0,
            },
            workspace_root: "/".to_owned(),
        };
        let error = registry
            .query(&request, None)
            .await
            .expect_err("rolled back");
        assert_eq!(error.code, "LSP_UNAVAILABLE");
        composition.dispose().await;
    }

    #[tokio::test]
    async fn resolves_every_executable_before_publishing_any_route() {
        if !node_available() {
            return;
        }
        let table = LocalLspServers::parse(
            r#"{"servers":{"ok":{"command":"node","extensionToLanguage":{".ts":"typescript"}},"missing":{"command":"definitely-not-a-real-lsp-binary-xyz","extensionToLanguage":{".py":"python"}}}}"#,
        )
        .expect("table");
        let registry = LspRegistry::new();
        let error = compose_local_servers(&table, &registry).expect_err("missing executable");
        assert!(error.message.contains("was not found on PATH"), "{error}");
        let request = LspQueryRequest {
            operation: LspOperation::Hover,
            file_path: "a.ts".to_owned(),
            position: LspPosition {
                line: 0,
                character: 0,
            },
            workspace_root: "/".to_owned(),
        };
        let error = registry
            .query(&request, None)
            .await
            .expect_err("nothing published");
        assert_eq!(error.code, "LSP_UNAVAILABLE");
    }
}
