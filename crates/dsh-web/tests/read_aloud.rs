//! `readAloud` planning and streaming over an in-memory Session and a fake
//! synthesis provider.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsh_read_aloud::{Config, ReadAloudService};
use dsh_session::{SessionArtifact, SessionEvent};
use dsh_text_to_speech::{
    ProviderLocation, SpeechSynthesisError, SynthesisAudioFormat, SynthesisInput,
    SynthesisProvider, SynthesisProviderInfo, SynthesisSink, TextToSpeech, TextToSpeechConfig,
};
use dsh_types::{SessionId, SessionSeq};
use dsh_web::{
    MemorySessions, PromptRequest, READ_ALOUD_METHODS, ReadAloudApi, SessionFailure,
    SessionReplies, SessionSource, SessionSummary, WebAuth, WebServerConfig, start_server,
};
use futures::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;

struct FakeTts {
    info: SynthesisProviderInfo,
}

impl FakeTts {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            info: SynthesisProviderInfo {
                id: "fake".to_owned(),
                name: "Fake".to_owned(),
                location: ProviderLocation::HostLocal,
                audio: SynthesisAudioFormat {
                    sample_rate: 16_000,
                },
                max_characters: 5_000,
                voices: vec!["stella".to_owned(), "tide".to_owned()],
            },
        })
    }
}

#[async_trait::async_trait]
impl SynthesisProvider for FakeTts {
    fn info(&self) -> &SynthesisProviderInfo {
        &self.info
    }

    async fn synthesize(
        &self,
        _input: SynthesisInput,
        _cancellation: CancellationToken,
        sink: SynthesisSink,
    ) -> Result<(), SpeechSynthesisError> {
        let _ = sink.send(Ok(vec![1, 2, 3, 4])).await;
        Ok(())
    }
}

fn sessions() -> Arc<MemorySessions> {
    let sessions = Arc::new(MemorySessions::new());
    let artifact = SessionArtifact {
        header: dsh_session::SessionHeader::new(SessionId::new("s-1"), 7),
        inherited_event_count: None,
        events: vec![SessionEvent {
            seq: SessionSeq::new(0),
            time: 1,
            event_type: "assistant/message".to_owned(),
            data: json!({
                "message": {
                    "role": "assistant",
                    "id": "m-1",
                    "content": [{"type": "text", "text": "Hello world."}]
                }
            }),
            ignorable: false,
            source_event_seqs: Vec::new(),
            surface_op: Some(dsh_session::SurfaceOp::Append),
        }],
    };
    sessions.insert(artifact);
    sessions
}

fn api(sessions: Arc<dyn SessionSource>) -> ReadAloudApi {
    let registry = TextToSpeech::new(TextToSpeechConfig {
        default_provider: "fake".to_owned(),
        voice: None,
    });
    registry.register(FakeTts::new()).expect("register");
    let service = Arc::new(
        ReadAloudService::new(
            registry,
            Arc::new(SessionReplies::new(sessions)),
            Config::default(),
        )
        .expect("service"),
    );
    ReadAloudApi::new(service)
}

fn args(value: Value) -> Map<String, Value> {
    serde_json::from_value(value).expect("args object")
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("frame arrives")
        .expect("frame")
}

#[tokio::test]
async fn serves_configure_and_plan_over_the_session_log() {
    let api = api(sessions());
    let configure = api
        .call(
            "readAloud/configure",
            &args(json!({"selection": {"voice": "tide"}})),
        )
        .await
        .expect("configure");
    assert_eq!(configure, Value::Null);
    let plan = api
        .call(
            "readAloud/plan",
            &args(json!({"target": {"sessionId": "s-1", "messageId": "m-1"}})),
        )
        .await
        .expect("plan");
    assert_eq!(plan["seq"], 0);
    assert_eq!(plan["voice"], "tide");
    assert_eq!(plan["sampleRate"], 16_000);
    assert_eq!(plan["dispatchBelowMs"], 15_000);
    assert!(
        plan["segments"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
}

#[tokio::test]
async fn reports_a_missing_message_and_an_unmounted_controller() {
    let api = api(sessions());
    let missing = api
        .call(
            "readAloud/plan",
            &args(json!({"target": {"sessionId": "s-1", "messageId": "nope"}})),
        )
        .await
        .expect_err("missing message");
    assert_eq!(missing.code, "readAloud/message-not-found");
    assert_eq!(missing.details, json!({"reason": "message-not-found"}));

    let unmounted = dsh_web::ReadAloudApi::unavailable();
    let refusal = unmounted
        .call("readAloud/plan", &args(json!({"target": {}})))
        .await
        .expect_err("unmounted");
    assert_eq!(refusal.code, "gateway/invocation-unavailable");
}

#[tokio::test]
async fn streams_sample_frames_and_ends() {
    let api = api(sessions());
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let payload = json!({
        "args": {"request": {"voice": "stella", "language": "en"}}
    });
    let _token = api
        .open("readAloud/sample", Some(&payload), "st-1", &sender)
        .expect("open sample");
    let frame = next(&mut receiver).await;
    assert_eq!(frame["type"], "item");
    assert_eq!(frame["streamId"], "st-1");
    assert_eq!(frame["value"], json!({"pcm": "AQIDBA=="}));
    let end = next(&mut receiver).await;
    assert_eq!(end, json!({"type": "end", "streamId": "st-1"}));
}

#[tokio::test]
async fn streams_synthesized_frames_for_a_plan_segment() {
    let api = api(sessions());
    let plan = api
        .call(
            "readAloud/plan",
            &args(json!({"target": {"sessionId": "s-1", "messageId": "m-1"}})),
        )
        .await
        .expect("plan");
    let segment = &plan["segments"][0];
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let payload = json!({
        "args": {"request": {
            "sessionId": "s-1",
            "messageId": "m-1",
            "seq": plan["seq"],
            "voice": plan["voice"],
            "start": segment["start"],
            "end": segment["end"],
        }}
    });
    let _token = api
        .open("readAloud/synthesize", Some(&payload), "st-2", &sender)
        .expect("open synthesize");
    let frame = next(&mut receiver).await;
    assert_eq!(frame["value"], json!({"pcm": "AQIDBA=="}));
    assert_eq!(next(&mut receiver).await["type"], "end");
}

#[tokio::test]
async fn follows_status_until_cancelled() {
    let api = api(sessions());
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let token = api
        .open(
            "readAloud/follow",
            Some(&json!({"args": {}})),
            "st-3",
            &sender,
        )
        .expect("open follow");
    let first = next(&mut receiver).await;
    assert_eq!(first["value"]["state"], "ready");
    assert_eq!(first["value"]["synthesis"]["voice"], "stella");
    api.call(
        "readAloud/configure",
        &args(json!({"selection": {"voice": "tide"}})),
    )
    .await
    .expect("configure");
    let second = next(&mut receiver).await;
    assert_eq!(second["value"]["synthesis"]["voice"], "tide");
    token.cancel();
}

#[tokio::test]
async fn refuses_a_stale_segment_with_the_coded_error() {
    let api = api(sessions());
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let payload = json!({
        "args": {"request": {
            "sessionId": "s-1",
            "messageId": "m-1",
            "seq": 0,
            "voice": "stella",
            "start": 0,
            "end": 1,
        }}
    });
    let _token = api
        .open("readAloud/synthesize", Some(&payload), "st-4", &sender)
        .expect("open synthesize");
    let frame = next(&mut receiver).await;
    assert_eq!(frame["type"], "error");
    assert_eq!(frame["error"]["code"], "readAloud/stale-plan");
}

#[test]
fn declares_every_read_aloud_method() {
    let endpoints: Vec<&str> = READ_ALOUD_METHODS
        .iter()
        .map(|spec| spec.endpoint)
        .collect();
    assert_eq!(
        endpoints,
        vec![
            "readAloud/follow",
            "readAloud/configure",
            "readAloud/plan",
            "readAloud/synthesize",
            "readAloud/sample",
        ]
    );
    assert!(dsh_web::find_method("readAloud/plan").is_some());
    assert!(dsh_web::find_method("readAloud/follow").is_some_and(|spec| spec.stream));
}

#[tokio::test]
async fn serves_a_read_aloud_stream_over_the_mux() {
    let sessions = sessions();
    let api = api(sessions.clone());
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("index.html"), "<html></html>").expect("index");
    let source: Arc<dyn SessionSource> = sessions;
    let server = start_server(
        WebServerConfig::loopback(dir.path(), WebAuth::Anonymous)
            .with_sessions(source)
            .with_read_aloud(api),
    )
    .await
    .expect("server");
    let url = format!("ws://{}/api/remote.mux", server.addr());
    let (mut socket, _) = tokio_tungstenite::connect_async(url)
        .await
        .expect("connect");
    let open = json!({
        "type": "open",
        "streamId": "st-9",
        "endpoint": "readAloud/sample",
        "payload": {"args": {"request": {"voice": "stella", "language": "en"}}}
    });
    socket
        .send(WsMessage::Text(open.to_string().into()))
        .await
        .expect("open");
    let mut frames = Vec::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .expect("frame arrives")
            .expect("socket open")
            .expect("frame");
        let WsMessage::Text(text) = frame else {
            continue;
        };
        let value: Value = serde_json::from_str(text.as_str()).expect("json");
        let terminal = value["type"] == "end" || value["type"] == "error";
        frames.push(value);
        if terminal {
            break;
        }
    }
    assert_eq!(frames[0]["type"], "item");
    assert_eq!(frames[0]["value"], json!({"pcm": "AQIDBA=="}));
    assert_eq!(frames.last().expect("terminal")["type"], "end");
    server.shutdown().await;
}

struct TrackedSessions {
    inner: Arc<MemorySessions>,
    order: Mutex<Vec<&'static str>>,
}

impl SessionSource for TrackedSessions {
    fn list(&self) -> Result<Vec<SessionSummary>, SessionFailure> {
        self.inner.list()
    }

    fn artifact(&self, session_id: &str) -> Result<SessionArtifact, SessionFailure> {
        self.order.lock().expect("order").push("artifact");
        self.inner.artifact(session_id)
    }

    fn flush(&self, _session_id: &str) -> Result<(), SessionFailure> {
        self.order.lock().expect("order").push("flush");
        Ok(())
    }

    fn prompt(&self, request: &PromptRequest) -> Result<Option<SessionEvent>, SessionFailure> {
        self.inner.prompt(request)
    }
}

#[tokio::test]
async fn flushes_the_live_session_before_reading_a_reply() {
    let tracked = Arc::new(TrackedSessions {
        inner: sessions(),
        order: Mutex::new(Vec::new()),
    });
    let api = api(tracked.clone());
    api.call(
        "readAloud/plan",
        &args(json!({"target": {"sessionId": "s-1", "messageId": "m-1"}})),
    )
    .await
    .expect("plan");
    assert_eq!(
        *tracked.order.lock().expect("order"),
        vec!["flush", "artifact"]
    );
}
