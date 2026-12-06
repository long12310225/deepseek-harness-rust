//! The async tool-result spill adapter over `dsh-tools`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_spill::{
    LocalSpillStore, SaveTextSpill, SpillError, SpillPolicyConfig, SpillRef, SpillStore,
    SpillToolPolicy,
};
use dsh_tools::{
    AsyncPostToolPolicy, PostDecision, PtcDispatchPolicy, ToolCall, ToolContext, ToolOutput,
};
use serde_json::json;

fn context() -> ToolContext {
    let mut context = ToolContext::new("call-1", "/tmp");
    context.session_id = Some("session-1".to_owned());
    context
}

fn output(text: &str) -> ToolOutput {
    ToolOutput::new(
        json!({"text": text}),
        vec![json!({"type": "text", "text": text})],
    )
}

fn policy(store: Arc<dyn SpillStore>, warnings: Arc<Mutex<Vec<String>>>) -> SpillToolPolicy {
    SpillToolPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(64),
        },
        store,
        Arc::new(move |warning| warnings.lock().unwrap().push(warning)),
    )
    .expect("policy")
}

fn notice(output: &PostDecision) -> Option<String> {
    let PostDecision::Accept { content, .. } = output else {
        return None;
    };
    let content = content.as_ref()?;
    let text: String = content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    text.contains("Full formatted result stored at:")
        .then_some(text)
}

fn files(directory: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, found);
        } else {
            found.push(path);
        }
    }
}

#[tokio::test]
async fn spills_an_oversized_result_and_keeps_a_locator() {
    let directory = tempfile::tempdir().expect("temp");
    let store = Arc::new(LocalSpillStore::new(Some(directory.path()), None).expect("store"));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let policy = policy(store, Arc::clone(&warnings));
    let big = "x".repeat(400);
    let decision = policy
        .decide(
            &ToolCall::new("call-1", "bash", json!({})),
            &output(&big),
            &context(),
        )
        .await;
    let text = notice(&decision).expect("spill notice");
    assert!(text.contains("Omitted 400 bytes"), "{text}");
    let mut saved = Vec::new();
    files(directory.path(), &mut saved);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(std::fs::read_to_string(&saved[0]).expect("spill file"), big);
    assert!(warnings.lock().unwrap().is_empty());
}

#[tokio::test]
async fn skips_read_results_and_keeps_small_results_inline() {
    let directory = tempfile::tempdir().expect("temp");
    let store = Arc::new(LocalSpillStore::new(Some(directory.path()), None).expect("store"));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let policy = policy(store, Arc::clone(&warnings));
    let decision = policy
        .decide(
            &ToolCall::new("call-1", "read", json!({})),
            &output(&"x".repeat(400)),
            &context(),
        )
        .await;
    assert_eq!(
        decision,
        PostDecision::Accept {
            content: None,
            value: None
        }
    );
    let decision = policy
        .decide(
            &ToolCall::new("call-2", "bash", json!({})),
            &output("small"),
            &context(),
        )
        .await;
    assert_eq!(
        decision,
        PostDecision::Accept {
            content: None,
            value: None
        }
    );
    assert!(warnings.lock().unwrap().is_empty());
}

struct FailingStore;

#[async_trait]
impl SpillStore for FailingStore {
    async fn save_text(&self, _input: SaveTextSpill) -> Result<SpillRef, SpillError> {
        Err(SpillError::new("disk full"))
    }
}

#[tokio::test]
async fn keeps_the_inline_result_and_warns_when_the_store_fails() {
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let policy = policy(Arc::new(FailingStore), Arc::clone(&warnings));
    let big = "x".repeat(400);
    let decision = policy
        .decide(
            &ToolCall::new("call-1", "bash", json!({})),
            &output(&big),
            &context(),
        )
        .await;
    assert_eq!(
        decision,
        PostDecision::Accept {
            content: None,
            value: None
        }
    );
    let warnings = warnings.lock().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains("keeping the inline content"),
        "{warnings:?}"
    );
    assert!(warnings[0].contains("disk full"), "{warnings:?}");
}

#[tokio::test]
async fn leaves_ptc_nested_results_to_the_dispatch_log_path() {
    let directory = tempfile::tempdir().expect("temp");
    let store = Arc::new(LocalSpillStore::new(Some(directory.path()), None).expect("store"));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let policy = policy(store, Arc::clone(&warnings));
    let mut nested = context();
    nested.parent_call_id = Some("root-call".to_owned());
    let decision = policy
        .decide(
            &ToolCall::new("root-call:ptc:1", "bash", json!({})),
            &output(&"x".repeat(400)),
            &nested,
        )
        .await;
    assert_eq!(
        decision,
        PostDecision::Accept {
            content: None,
            value: None
        }
    );
    let mut saved = Vec::new();
    files(directory.path(), &mut saved);
    assert!(saved.is_empty(), "{saved:?}");
    assert!(warnings.lock().unwrap().is_empty());
}

#[tokio::test]
async fn bounds_a_ptc_dispatch_log_copy() {
    let directory = tempfile::tempdir().expect("temp");
    let store = Arc::new(LocalSpillStore::new(Some(directory.path()), None).expect("store"));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let policy = policy(store, Arc::clone(&warnings));
    let mut nested = context();
    nested.parent_call_id = Some("root-call".to_owned());
    let content = vec![json!({"type": "text", "text": "x".repeat(400)})];
    let bounded = policy
        .bound(
            &ToolCall::new("root-call:ptc:1", "bash", json!({})),
            &content,
            &nested,
        )
        .await
        .expect("bounded dispatch copy");
    let text: String = bounded
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Full formatted result stored at:"), "{text}");
    let mut saved = Vec::new();
    files(directory.path(), &mut saved);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(warnings.lock().unwrap().is_empty());
}
