//! Image offload: exact occurrence selection, durable markers, and the
//! model-visible placeholder projection.

mod support;

use dsh_compaction::{
    offload_message_images, offload_oldest_images, offloaded_image_text, project_image_offloads,
    project_offloaded_images, projected_surface_messages, surface_nodes,
};
use dsh_session::{SessionStore, SurfaceOp};
use serde_json::{Value, json};
use support::{MODEL, PROVIDER, append, append_user, image};

fn event_of<'a>(
    store: &'a SessionStore,
    event_type: &str,
) -> Option<&'a dsh_session::SessionEvent> {
    store
        .artifact()
        .events
        .iter()
        .find(|event| event.event_type == event_type)
}

fn attachment_id() -> String {
    format!("sha256:{}", "a".repeat(64))
}

#[test]
fn placeholder_text_is_pinned() {
    assert_eq!(
        offloaded_image_text(&json!({
            "attachmentId": attachment_id(),
            "name": "first",
        })),
        format!(
            "[image omitted to fit request image limits; \"first\" ({}). No local normalized \
             image path is available; ask the user to attach it again if needed.]",
            attachment_id()
        )
    );
    assert_eq!(
        offloaded_image_text(&json!({"attachmentId": attachment_id()})),
        format!(
            "[image omitted to fit request image limits; {}. No local normalized image path is \
             available; ask the user to attach it again if needed.]",
            attachment_id()
        )
    );
}

#[test]
fn records_one_exact_selection_and_skips_assistant_nodes() {
    let mut store = SessionStore::new(support::header("offload-select"));
    append(&mut store, "turn/start", json!({"turn": 1}), None);
    append(
        &mut store,
        "assistant/message",
        json!({
            "stream": [], "turn": 1, "step": 1,
            "message": {
                "role": "assistant", "id": "assistant-1",
                "content": [image("assistant"), {"type": "text", "text": "calling"}],
                "source": {"kind": "model", "provider": PROVIDER, "model": MODEL},
            },
        }),
        Some(SurfaceOp::Append),
    );
    let user = append_user(
        &mut store,
        "user-1",
        vec![image("a"), image("b"), image("c")],
    );
    let nodes = surface_nodes(&store).expect("surface");
    assert!(offload_oldest_images(&mut store, &nodes, 2).expect("offload"));

    let decision = event_of(&store, "image/offload").expect("decision");
    assert_eq!(
        decision.data,
        json!({"targets": [{"seq": user.seq.get(), "imageIndexes": [0, 1]}]})
    );
    assert!(decision.surface_op.is_none());
    // The durable message itself is untouched.
    let user_event = store
        .artifact()
        .events
        .get(user.seq.get() as usize)
        .expect("user event");
    assert!(user_event.data["content"][0].get("offloaded").is_none());
}

#[test]
fn advances_past_previously_offloaded_indexes() {
    let mut store = SessionStore::new(support::header("offload-advance"));
    append(&mut store, "turn/start", json!({"turn": 1}), None);
    let user = append_user(
        &mut store,
        "user-1",
        vec![image("first"), image("second"), image("third")],
    );
    let nodes = surface_nodes(&store).expect("surface");
    assert!(offload_oldest_images(&mut store, &nodes, 1).expect("first offload"));
    assert!(offload_oldest_images(&mut store, &nodes, 1).expect("second offload"));
    let targets: Vec<Value> = store
        .artifact()
        .events
        .iter()
        .filter(|event| event.event_type == "image/offload")
        .map(|event| event.data["targets"].clone())
        .collect();
    assert_eq!(
        targets,
        vec![
            json!([{"seq": user.seq.get(), "imageIndexes": [0]}]),
            json!([{"seq": user.seq.get(), "imageIndexes": [1]}]),
        ]
    );
    assert!(offload_oldest_images(&mut store, &nodes, 1).expect("third offload"));
    // Exhausted: no further decision is recorded.
    assert!(!offload_oldest_images(&mut store, &nodes, 1).expect("exhausted"));
    assert_eq!(
        store
            .artifact()
            .events
            .iter()
            .filter(|event| event.event_type == "image/offload")
            .count(),
        3
    );
}

#[test]
fn offloads_a_tool_result_image() {
    let mut store = SessionStore::new(support::header("offload-tool"));
    append(&mut store, "turn/start", json!({"turn": 1}), None);
    append(
        &mut store,
        "assistant/message",
        json!({
            "stream": [], "turn": 1, "step": 1,
            "message": {
                "role": "assistant", "id": "assistant-1",
                "content": [{"type": "tool-call", "id": "call-1", "name": "read_image", "arguments": "{}"}],
                "source": {"kind": "model", "provider": PROVIDER, "model": MODEL},
            },
        }),
        Some(SurfaceOp::Append),
    );
    let result = append(
        &mut store,
        "tool/result",
        json!({
            "turn": 1, "step": 1,
            "message": {
                "role": "tool", "id": "result-1", "toolCallId": "call-1",
                "content": [image("shot")],
                "source": {"kind": "tool", "callId": "call-1"},
            },
        }),
        Some(SurfaceOp::Append),
    );
    let nodes = surface_nodes(&store).expect("surface");
    assert!(offload_oldest_images(&mut store, &nodes, 1).expect("offload"));
    assert_eq!(
        event_of(&store, "image/offload").expect("decision").data,
        json!({"targets": [{"seq": result.seq.get(), "imageIndexes": [0]}]})
    );
}

#[test]
fn projects_the_offloaded_mark_and_the_request_placeholder() {
    let mut store = SessionStore::new(support::header("offload-project"));
    append(&mut store, "turn/start", json!({"turn": 1}), None);
    let user = append_user(&mut store, "user-1", vec![image("first"), image("second")]);
    append(
        &mut store,
        "image/offload",
        json!({"targets": [{"seq": user.seq.get(), "imageIndexes": [0]}]}),
        None,
    );

    let projected = project_image_offloads(&store).expect("projection");
    let message = projected.get(&user.seq.get()).expect("projected message");
    assert_eq!(message["id"], "user-1");
    assert_eq!(message["content"][0]["offloaded"], true);
    assert!(message["content"][1].get("offloaded").is_none());

    let request = project_offloaded_images(std::slice::from_ref(message));
    assert_eq!(request[0]["content"][0]["type"], "text");
    assert_eq!(
        request[0]["content"][0]["text"],
        offloaded_image_text(&json!({"attachmentId": attachment_id(), "name": "first"}))
    );
    assert_eq!(request[0]["content"][1]["type"], "image");

    let surface = projected_surface_messages(&store).expect("surface messages");
    assert_eq!(surface.len(), 1);
    assert_eq!(surface[0].0, user.seq.get());
}

#[test]
fn offload_message_images_rejects_missing_and_duplicate_occurrences() {
    let message = json!({
        "role": "user",
        "id": "user-1",
        "content": [image("first"), image("second")],
        "source": {"kind": "user"},
    });
    let error = offload_message_images(&message, &[5]).expect_err("missing index");
    assert_eq!(
        error.to_string(),
        "image/offload: image index 5 does not exist"
    );

    let once = offload_message_images(&message, &[0]).expect("first");
    let error = offload_message_images(&once, &[0]).expect_err("already offloaded");
    assert_eq!(
        error.to_string(),
        "image/offload: image index 0 is already offloaded"
    );
}

#[test]
fn projection_validation_rejects_malformed_decisions() {
    let mut store = SessionStore::new(support::header("offload-validate"));
    append(&mut store, "turn/start", json!({"turn": 1}), None);
    let user = append_user(&mut store, "user-1", vec![image("first")]);
    let assistant = append(
        &mut store,
        "assistant/message",
        json!({
            "stream": [], "turn": 1, "step": 1,
            "message": {
                "role": "assistant", "id": "assistant-1",
                "content": [{"type": "text", "text": "answer"}],
                "source": {"kind": "model", "provider": PROVIDER, "model": MODEL},
            },
        }),
        Some(SurfaceOp::Append),
    );

    let cases: Vec<(Value, &str)> = vec![
        (
            json!({}),
            "image/offload: data must contain a nonempty targets array",
        ),
        (
            json!({"targets": []}),
            "image/offload: data must contain a nonempty targets array",
        ),
        (
            json!({"targets": [] , "extra": 1}),
            "image/offload: data must contain a nonempty targets array",
        ),
        (
            json!({"targets": [{"seq": user.seq.get()}]}),
            "image/offload: each target must contain a seq and nonempty imageIndexes",
        ),
        (
            json!({"targets": [{"seq": user.seq.get(), "imageIndexes": []}]}),
            "image/offload: each target must contain a seq and nonempty imageIndexes",
        ),
        (
            json!({"targets": [
                {"seq": user.seq.get(), "imageIndexes": [0]},
                {"seq": user.seq.get(), "imageIndexes": [0]},
            ]}),
            "image/offload: duplicate target seq",
        ),
        (
            json!({"targets": [{"seq": 9_000u64, "imageIndexes": [0]}]}),
            "image/offload: target seq 9000 is not a current surface node",
        ),
        (
            json!({"targets": [{"seq": assistant.seq.get(), "imageIndexes": [0]}]}),
            "image/offload: target seq 2 must be user/message or tool/result",
        ),
        (
            json!({"targets": [{"seq": user.seq.get(), "imageIndexes": [1, 0]}]}),
            "image/offload: imageIndexes must be strictly increasing non-negative safe integers",
        ),
        (
            json!({"targets": [{"seq": user.seq.get(), "imageIndexes": [0, 1]}]}),
            "image/offload: image index 1 does not exist",
        ),
    ];
    for (data, expected) in cases {
        append(&mut store, "image/offload", data, None);
        let error = project_image_offloads(&store).expect_err("invalid decision");
        assert!(
            error.to_string().starts_with(expected),
            "expected {expected:?}, got {error}"
        );
        // Remove the invalid decision so the next case starts clean.
        let last = store.artifact().events.len() - 1;
        let mut artifact = store.clone().into_artifact();
        artifact.events.remove(last);
        store = SessionStore::from_artifact(artifact);
    }
}
