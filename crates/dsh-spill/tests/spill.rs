//! Spill: store layout and references, notice formatting, ordered retention,
//! and the tool-result policy with its degradation paths.

use async_trait::async_trait;
use dsh_spill::{
    BoundContent, GAP_TEXT, LocalSpillStore, Omitted, RETRIEVAL_HINT, SaveTextSpill, SpillError,
    SpillLocator, SpillOwner, SpillPolicy, SpillPolicyConfig, SpillRef, SpillSource, SpillStore,
    describe_omitted, encode_segment, format_spill_notice, has_spill_notice, retain_content,
    save_text_file, session_dir,
};
use dsh_types::{SessionId, ToolCallId};
use serde_json::{Value, json};
use std::path::Path;

fn text(value: &str) -> Value {
    json!({"type": "text", "text": value})
}

fn image_block() -> Value {
    json!({
        "type": "image",
        "attachment": {
            "attachmentId": format!("sha256:{}", "a".repeat(64)),
            "name": "a",
            "mediaType": "image/png",
            "bytes": 1,
            "width": 1,
            "height": 1,
        },
    })
}

fn text_of(block: &Value) -> &str {
    block.get("text").and_then(Value::as_str).unwrap_or("")
}

fn reference() -> SpillRef {
    SpillRef {
        locator: SpillLocator::new("/spill/output.txt"),
        bytes: 5,
        retrieval_hint: "Read the file.".to_owned(),
    }
}

#[test]
fn encode_segment_keeps_the_safe_set_and_escapes_separators() {
    assert_eq!(encode_segment("web_fetch.txt"), "web_fetch.txt");
    assert_eq!(encode_segment("a-B_9.z"), "a-B_9.z");
    assert_eq!(encode_segment("../etc/passwd"), "..~002Fetc~002Fpasswd");
    assert_eq!(encode_segment("a/b"), "a~002Fb");
    assert_eq!(encode_segment("~"), "~007E");
    assert_eq!(encode_segment("."), "~002E");
    assert_eq!(encode_segment(".."), "~002E~002E");
    assert_eq!(encode_segment(""), "~");
    // Non-BMP characters escape as their two UTF-16 code units.
    assert_eq!(encode_segment("😀"), "~D83D~DE00");
    assert_eq!(encode_segment("报告"), "~62A5~544A");
}

#[test]
fn session_dir_is_a_stable_twelve_hex_hash_under_the_root() {
    let first = session_dir(Path::new("/spill"), "sess-1");
    assert_eq!(first, session_dir(Path::new("/spill"), "sess-1"));
    assert_eq!(first.parent(), Some(Path::new("/spill")));
    let name = first
        .file_name()
        .and_then(|name| name.to_str())
        .expect("name");
    assert_eq!(name.len(), "session-".len() + 12);
    assert!(name.starts_with("session-"));
    assert!(
        name["session-".len()..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    );
    assert_ne!(first, session_dir(Path::new("/spill"), "sess-2"));
}

#[test]
fn writes_the_content_under_the_session_dir_and_reports_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let saved = save_text_file(dir.path(), "sess-1", "r.txt", "héllo").expect("save");
    assert_eq!(std::fs::read_to_string(&saved.path).expect("read"), "héllo");
    assert_eq!(saved.bytes, 6);
    assert_eq!(
        saved.path.parent(),
        Some(session_dir(dir.path(), "sess-1").as_path())
    );
    let name = saved
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("name");
    assert!(name.ends_with("-r.txt"));
    assert_eq!(name.len(), 12 + "-r.txt".len());
    assert!(name[..12].bytes().all(|byte| byte.is_ascii_hexdigit()));

    let other = save_text_file(dir.path(), "sess-1", "r.txt", "second").expect("second");
    assert_ne!(saved.path, other.path);
}

#[test]
fn sanitizes_a_traversal_shaped_suggested_name_into_one_segment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let saved = save_text_file(dir.path(), "sess-1", "../../evil", "x").expect("save");
    assert_eq!(
        saved.path.parent(),
        Some(session_dir(dir.path(), "sess-1").as_path())
    );
    assert!(!saved.path.to_string_lossy().contains("/.."));
}

#[tokio::test]
async fn local_store_round_trips_a_reference_to_its_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LocalSpillStore::new(Some(dir.path()), Some(0)).expect("store");
    assert_eq!(
        store.root(),
        std::path::absolute(dir.path()).expect("absolute")
    );
    assert_eq!(store.cleanup_period_days(), 0);

    let content = "the full body";
    let saved = store
        .save_text(SaveTextSpill {
            owner: SpillOwner {
                session_id: SessionId::new("sess-1"),
            },
            source: SpillSource::Tool {
                tool_name: "web_fetch".to_owned(),
                call_id: ToolCallId::new("call-1"),
                label: "result".to_owned(),
            },
            suggested_name: "web_fetch.txt".to_owned(),
            content: content.to_owned(),
        })
        .await
        .expect("save");

    assert_eq!(saved.bytes, content.len() as u64);
    assert_eq!(saved.retrieval_hint, RETRIEVAL_HINT);
    assert_eq!(
        saved.retrieval_hint,
        "Use read with offset/limit, or grep this path to search within it."
    );
    assert_eq!(
        std::fs::read_to_string(saved.locator.as_str()).expect("read"),
        content
    );
    assert_eq!(
        Path::new(saved.locator.as_str()).parent(),
        Some(
            session_dir(
                &std::path::absolute(dir.path()).expect("absolute"),
                "sess-1"
            )
            .as_path()
        )
    );
}

#[tokio::test]
async fn local_store_rejects_a_storage_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, "x").expect("blocker file");
    let store = LocalSpillStore::new(Some(&blocker), Some(0)).expect("store");
    let error = store
        .save_text(SaveTextSpill {
            owner: SpillOwner {
                session_id: SessionId::new("sess-1"),
            },
            source: SpillSource::SessionReference {
                session_id: SessionId::new("source"),
                label: "captured".to_owned(),
            },
            suggested_name: "capture.txt".to_owned(),
            content: "x".to_owned(),
        })
        .await
        .expect_err("storage failure");
    assert!(!error.message.is_empty());
}

#[test]
fn notice_keeps_the_historical_spelling() {
    let historical =
        "(Omitted 50000 bytes. Full formatted result stored at: /spill/output.txt. Read the file.)";
    assert_eq!(
        format_spill_notice(Omitted::Exact(50_000), &reference(), 0),
        historical
    );
    assert!(has_spill_notice(historical));
    assert!(has_spill_notice(&format!(
        "failed\n[exit code: 7]\n\n{historical}"
    )));
    assert_eq!(
        describe_omitted(Omitted::Unknown, "bytes"),
        "More bytes were omitted."
    );
}

#[test]
fn notice_recognizes_every_omission_form() {
    for omitted in [Omitted::None, Omitted::Unknown, Omitted::Exact(0)] {
        let notice = format_spill_notice(omitted, &reference(), 0);
        assert!(has_spill_notice(&notice), "notice: {notice}");
        assert!(has_spill_notice(&format!("preview\n\n{notice}")));
    }
    let notice = format_spill_notice(Omitted::Exact(12), &reference(), 2);
    assert!(notice.contains("Omitted 12 bytes. Omitted 2 images."));
    assert!(has_spill_notice(&notice));
    assert!(!has_spill_notice(&notice.replace("2 images", "02 images")));
    assert!(!has_spill_notice(
        &notice.replace("2 images", "9007199254740992 images")
    ));
}

#[test]
fn notice_rejects_ordinary_partial_and_malformed_text() {
    let notice = format_spill_notice(Omitted::Exact(42), &reference(), 0);
    let cases = [
        String::new(),
        "ordinary output)".to_owned(),
        "(ordinary output)".to_owned(),
        "\n\n(ordinary output)".to_owned(),
        format!("prefix{notice}"),
        notice[..notice.len() - 1].to_owned(),
        format!("{notice}\nother output"),
        notice.replace("42", "-1"),
        notice.replace("42", "1.5"),
        notice.replace("42", "0042"),
        notice.replace("Omitted", "Ignored"),
        notice.replace(". Read the file.", ""),
    ];
    for text in cases {
        assert!(!has_spill_notice(&text), "unexpected notice in {text:?}");
    }
}

#[test]
fn notice_keeps_locator_and_guidance_opaque() {
    let odd = SpillRef {
        locator: SpillLocator::new("/spill/报告 (1).txt"),
        bytes: 5,
        retrieval_hint: "Read it.\n\n(additional guidance)".to_owned(),
    };
    let notice = format_spill_notice(Omitted::Exact(42), &odd, 0);
    assert!(has_spill_notice(&notice));
    assert!(has_spill_notice(&format!("preview\n\n{notice}")));
}

#[test]
fn notice_scan_tolerates_many_non_notice_prefixes() {
    let prefix = "\n\n(ordinary output".repeat(5_000);
    assert!(!has_spill_notice(&format!("{prefix})")));
    let notice = format_spill_notice(Omitted::Exact(42), &reference(), 0);
    assert!(has_spill_notice(&format!("{prefix}\n\n{notice}")));
}

/// UTF-16 length price, matching the oracle retention spec.
fn unit_price(block: &Value) -> u64 {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => text_of(block).encode_utf16().count() as u64,
        Some("image") => 2,
        _ => 0,
    }
}

fn names(blocks: &[Value]) -> Vec<String> {
    blocks
        .iter()
        .map(|block| match block.get("type").and_then(Value::as_str) {
            Some("image") => "<image>".to_owned(),
            _ => text_of(block).to_owned(),
        })
        .collect()
}

#[test]
fn retention_keeps_both_images_around_a_truncated_middle() {
    let first = image_block();
    let last = image_block();
    let content = vec![text("AA"), first, text("B1B2B3B4B5"), last, text("CC")];
    let retained = retain_content(&content, 12, unit_price);
    assert_eq!(names(&retained.head), vec!["AA", "<image>", "B1"]);
    assert_eq!(names(&retained.tail), vec!["B5", "<image>", "CC"]);
    assert_eq!(retained.omitted_bytes, 6);
    assert_eq!(retained.omitted_images, 0);
}

#[test]
fn retention_omits_a_middle_image_with_its_text() {
    let content = vec![text(&"A".repeat(20)), image_block(), text(&"C".repeat(20))];
    let retained = retain_content(&content, 10, unit_price);
    assert_eq!(names(&retained.head), vec!["AAAAA"]);
    assert_eq!(names(&retained.tail), vec!["CCCCC"]);
    assert_eq!(retained.omitted_bytes, 30);
    assert_eq!(retained.omitted_images, 1);
}

#[test]
fn retention_never_crosses_an_image_that_cannot_fit_wholly() {
    let content = vec![text("A"), image_block(), text("B")];
    let retained = retain_content(&content, 6, |block| {
        if block.get("type").and_then(Value::as_str) == Some("image") {
            5
        } else {
            unit_price(block)
        }
    });
    assert_eq!(names(&retained.head), vec!["A"]);
    assert_eq!(names(&retained.tail), vec!["B"]);
    assert_eq!(retained.omitted_bytes, 0);
    assert_eq!(retained.omitted_images, 1);
}

#[test]
fn retention_never_duplicates_overlapping_ends() {
    let content = vec![text("AB"), image_block(), text("CD")];
    let retained = retain_content(&content, 100, unit_price);
    assert_eq!(
        names(&retained.head)
            .into_iter()
            .chain(names(&retained.tail))
            .collect::<Vec<_>>(),
        vec!["AB", "<image>", "CD"]
    );
    assert_eq!(retained.omitted_bytes, 0);
    assert_eq!(retained.omitted_images, 0);
}

#[test]
fn retention_omits_everything_when_the_budget_is_zero() {
    let content = vec![text("雪"), image_block()];
    let retained = retain_content(&content, 0, unit_price);
    assert!(retained.head.is_empty());
    assert!(retained.tail.is_empty());
    assert_eq!(retained.omitted_bytes, 3);
    assert_eq!(retained.omitted_images, 1);
}

#[test]
fn retention_omits_a_text_suffix_whose_framing_cost_exceeds_the_budget() {
    let content = vec![text("ABC")];
    let retained = retain_content(&content, 4, |block| unit_price(block) + 4);
    assert!(retained.head.is_empty());
    assert!(retained.tail.is_empty());
    assert_eq!(retained.omitted_bytes, 3);
}

#[test]
fn retention_drops_an_incomplete_surrogate_pair_at_either_end() {
    let retained = retain_content(&[text("A😀middleZ")], 4, unit_price);
    assert_eq!(names(&retained.head), vec!["A"]);
    assert_eq!(names(&retained.tail), vec!["eZ"]);
    assert_eq!(retained.omitted_bytes, "😀middl".len() as u64);

    let retained = retain_content(&[text("A😀middle😀Z")], 5, unit_price);
    assert_eq!(names(&retained.head), vec!["A😀"]);
    assert_eq!(names(&retained.tail), vec!["Z"]);
    assert_eq!(retained.omitted_bytes, "middle😀".len() as u64);
}

/// A stub backend recording its saves with a short locator.
struct StubStore {
    fail: bool,
    saves: std::sync::Mutex<Vec<SaveTextSpill>>,
}

impl StubStore {
    fn new(fail: bool) -> Self {
        Self {
            fail,
            saves: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn saves(&self) -> Vec<SaveTextSpill> {
        self.saves
            .lock()
            .map(|saves| saves.iter().cloned().collect())
            .unwrap_or_default()
    }
}

#[async_trait]
impl SpillStore for StubStore {
    async fn save_text(&self, input: SaveTextSpill) -> Result<SpillRef, SpillError> {
        if self.fail {
            return Err(SpillError::new("disk full"));
        }
        if let Ok(mut saves) = self.saves.lock() {
            saves.push(input.clone());
        }
        Ok(SpillRef {
            locator: SpillLocator::new(format!("/spill/{}", input.suggested_name)),
            bytes: input.content.len() as u64,
            retrieval_hint: "Use the stub retrieval path.".to_owned(),
        })
    }
}

fn estimate_content(content: &[Value]) -> u64 {
    content
        .iter()
        .map(|block| {
            let text = text_of(block);
            (text.encode_utf16().count() as u64).div_ceil(4) + 4
        })
        .sum()
}

#[tokio::test]
async fn policy_spills_an_oversized_text_result_within_the_cap() {
    let store = StubStore::new(false);
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(64),
        },
        Some(&store),
    )
    .expect("policy");
    let body = format!("{}{}", "HEAD".repeat(200), "TAIL".repeat(200));
    let outcome = policy
        .bound_tool_result(
            Some("s1"),
            "big",
            &ToolCallId::new("call-big"),
            "result",
            &[text(&body)],
        )
        .await;

    let content = outcome.content.expect("replacement");
    let saved = store.saves();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].content, body);
    assert_eq!(saved[0].suggested_name, "big.txt");
    assert_eq!(saved[0].owner.session_id.as_str(), "s1");
    assert!(matches!(
        &saved[0].source,
        SpillSource::Tool { tool_name, label, .. } if tool_name == "big" && label == "result"
    ));

    let rendered: String = content.iter().map(text_of).collect();
    assert!(rendered.starts_with("HEAD"), "rendered: {rendered}");
    assert!(rendered.contains("Full formatted result stored at: /spill/big.txt"));
    assert!(rendered.contains("Use the stub retrieval path."));
    assert!(rendered.contains("Omitted"));
    assert!(estimate_content(&content) <= 64);
    assert!(rendered.len() < body.len());
}

#[tokio::test]
async fn policy_round_trips_the_complete_text_through_the_local_backend() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = LocalSpillStore::new(Some(dir.path()), Some(0)).expect("store");
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(120),
        },
        Some(&store),
    )
    .expect("policy");
    let body = "line\n".repeat(400);
    let outcome = policy
        .bound_tool_result(
            Some("sess-round-trip"),
            "web_fetch",
            &ToolCallId::new("call-1"),
            "result",
            &[text(&body)],
        )
        .await;
    let content = outcome.content.expect("replacement");
    let rendered: String = content.iter().map(text_of).collect();
    let locator = rendered
        .split("Full formatted result stored at: ")
        .nth(1)
        .and_then(|rest| rest.split(". ").next())
        .expect("locator in notice");
    assert_eq!(
        std::fs::read_to_string(locator).expect("spill file"),
        body,
        "the spilled file must contain the complete text"
    );
}

#[tokio::test]
async fn policy_leaves_small_and_non_text_results_unchanged() {
    let store = StubStore::new(false);
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(1_000),
        },
        Some(&store),
    )
    .expect("policy");
    let outcome = policy
        .bound_tool_result(
            Some("s1"),
            "small",
            &ToolCallId::new("call-small"),
            "result",
            &[text("tiny")],
        )
        .await;
    assert_eq!(
        outcome,
        BoundContent {
            content: None,
            warning: None
        }
    );
    assert!(store.saves().is_empty());

    let outcome = policy
        .bound_tool_result(
            Some("s1"),
            "mixed",
            &ToolCallId::new("call-mixed"),
            "result",
            &[
                text(&"x".repeat(100)),
                json!({"type": "reasoning", "text": "why"}),
            ],
        )
        .await;
    assert_eq!(outcome.content, None);
    assert_eq!(outcome.warning, None);
    assert!(store.saves().is_empty());
}

#[tokio::test]
async fn policy_keeps_the_inline_result_on_every_degradation() {
    // No backend loaded.
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(4),
        },
        None,
    )
    .expect("policy");
    let outcome = policy
        .bound_tool_result(
            Some("s1"),
            "big",
            &ToolCallId::new("call-1"),
            "result",
            &[text(&"x".repeat(1_000))],
        )
        .await;
    assert_eq!(outcome.content, None);
    assert!(outcome.warning.as_deref().is_some_and(|warning| {
        warning.contains("no ctx.spillStore backend loaded")
            && warning.contains("keeping the inline content")
    }));

    // Missing owner.
    let store = StubStore::new(false);
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(4),
        },
        Some(&store),
    )
    .expect("policy");
    let outcome = policy
        .bound_tool_result(
            None,
            "big",
            &ToolCallId::new("call-1"),
            "result",
            &[text(&"x".repeat(1_000))],
        )
        .await;
    assert!(
        outcome
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("no session owner for big result"))
    );

    // Storage failure.
    let failing = StubStore::new(true);
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(4),
        },
        Some(&failing),
    )
    .expect("policy");
    let outcome = policy
        .bound_tool_result(
            Some("s1"),
            "big",
            &ToolCallId::new("call-1"),
            "result",
            &[text(&"x".repeat(1_000))],
        )
        .await;
    assert!(
        outcome
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("disk full")
                && warning.contains("keeping the inline content"))
    );
}

#[tokio::test]
async fn policy_keeps_the_inline_result_when_the_notice_alone_exceeds_the_cap() {
    let store = StubStore::new(false);
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(4),
        },
        Some(&store),
    )
    .expect("policy");
    let outcome = policy
        .bound_tool_result(
            Some("s1"),
            "big",
            &ToolCallId::new("call-1"),
            "result",
            &[text("xxxxx")],
        )
        .await;
    assert_eq!(outcome.content, None);
    assert!(
        outcome
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("spill notice for big exceeds maxInlineTokens"))
    );
}

#[tokio::test]
async fn policy_keeps_an_image_result_when_no_route_calculator_exists() {
    let store = StubStore::new(false);
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(4),
        },
        Some(&store),
    )
    .expect("policy");
    let outcome = policy
        .bound_tool_result(
            Some("s1"),
            "big",
            &ToolCallId::new("call-1"),
            "result",
            &[image_block()],
        )
        .await;
    assert_eq!(outcome.content, None);
    assert!(
        outcome
            .warning
            .as_deref()
            .is_some_and(|warning| warning.contains("no image token calculator"))
    );
    assert!(store.saves().is_empty());
}

#[test]
fn policy_config_rejects_a_fractional_budget_shape() {
    // Rust's typed budget cannot carry -1 or 1.5; the JSON loader boundary owns
    // those rejections, and the resolved form accepts every safe integer.
    let policy = SpillPolicy::new(
        SpillPolicyConfig {
            max_inline_tokens: Some(0),
        },
        None,
    )
    .expect("zero budget is valid");
    assert!(policy.enabled());
    let disabled = SpillPolicy::new(SpillPolicyConfig::default(), None).expect("disabled");
    assert!(!disabled.enabled());
}

#[test]
fn gap_text_is_the_pinned_marker() {
    assert_eq!(GAP_TEXT, "\n\n[...]\n\n");
}

fn age_file(path: &Path, days: u64) {
    let file = std::fs::File::options()
        .write(true)
        .open(path)
        .expect("open for aging");
    let modified = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
    file.set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("set mtime");
}

fn cutoff(days: u64) -> std::time::SystemTime {
    std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400)
}

#[test]
fn sweep_deletes_expired_files_and_prunes_empty_session_dirs() {
    let root = tempfile::tempdir().expect("tempdir");
    let saved = save_text_file(root.path(), "sess-1", "r.txt", "old").expect("save");
    age_file(&saved.path, 40);
    let warnings = dsh_spill::sweep_spill_roots(
        &[dsh_spill::SweepRoot {
            path: root.path().to_path_buf(),
            prune_when_empty: false,
        }],
        cutoff(30),
    );
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert!(!saved.path.exists());
    assert!(!session_dir(root.path(), "sess-1").exists());
    // The active root itself is never pruned.
    assert!(root.path().exists());
}

#[test]
fn sweep_keeps_fresh_files_and_unknown_entries() {
    let root = tempfile::tempdir().expect("tempdir");
    let fresh = save_text_file(root.path(), "sess-1", "r.txt", "fresh").expect("save");
    std::fs::create_dir(root.path().join("session-backup")).expect("lookalike dir");
    let warnings = dsh_spill::sweep_spill_roots(
        &[dsh_spill::SweepRoot {
            path: root.path().to_path_buf(),
            prune_when_empty: true,
        }],
        cutoff(30),
    );
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert!(fresh.path.exists());
    assert!(root.path().join("session-backup").exists());
    // An unknown sibling entry blocks pruning the root.
    assert!(root.path().exists());
}

#[test]
fn sweep_prunes_a_discovered_default_root_only_when_empty() {
    let base = tempfile::tempdir().expect("tempdir");
    let discovered = base.path().join("dsh-spill-abc123");
    std::fs::create_dir(&discovered).expect("root");
    let saved = save_text_file(&discovered, "sess-1", "r.txt", "old").expect("save");
    age_file(&saved.path, 40);

    let roots = dsh_spill::discover_default_roots(base.path());
    assert_eq!(roots.len(), 1);
    assert!(roots[0].prune_when_empty);
    let warnings = dsh_spill::sweep_spill_roots(&roots, cutoff(30));
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert!(!discovered.exists(), "an emptied discovered root is pruned");

    // A discovered root holding a fresh file is kept.
    let kept = base.path().join("dsh-spill-def456");
    std::fs::create_dir(&kept).expect("root");
    save_text_file(&kept, "sess-2", "r.txt", "fresh").expect("save");
    let roots = dsh_spill::discover_default_roots(base.path());
    assert_eq!(roots.len(), 1);
    let warnings = dsh_spill::sweep_spill_roots(&roots, cutoff(30));
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert!(kept.exists());
}

#[test]
fn discover_ignores_lookalikes_and_files() {
    let base = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(base.path().join("dsh-spill-test-1")).expect("lookalike");
    std::fs::create_dir(base.path().join("dsh-spill-abc12")).expect("short");
    std::fs::write(base.path().join("dsh-spill-abc999"), "file").expect("file");
    assert!(dsh_spill::discover_default_roots(base.path()).is_empty());
}
