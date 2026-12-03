use super::*;

fn slices(text: &str, ranges: &[TextRange]) -> Vec<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    ranges
        .iter()
        .map(|range| String::from_utf16(&units[range.start..range.end]).unwrap_or_default())
        .collect()
}

#[test]
fn estimates_letters_digits_and_pauses_by_kind() {
    assert_eq!(speech_estimate_ms("你好。"), 700.0);
    assert_eq!(speech_estimate_ms("abc"), 210.0);
    assert_eq!(speech_estimate_ms("かな한글𠀀"), 1000.0);
    assert_eq!(speech_estimate_ms("3.14"), 600.0);
    assert_eq!(speech_estimate_ms("a,b"), 140.0);
    assert_eq!(speech_estimate_ms("a, b."), 590.0);
    assert_eq!(speech_estimate_ms("甲、乙：丙，丁\n"), 1550.0);
    assert_eq!(speech_estimate_ms("😀 — *"), 0.0);
    assert_eq!(speech_estimate_ms(""), 0.0);
}

#[test]
fn empty_or_unreadable_text_has_no_segments_and_a_short_text_one() {
    let rule = SegmentRule {
        target_ms: 1000.0,
        max_characters: 100,
    };
    assert!(segment_speech("", rule).is_empty());
    assert!(segment_speech("……\n——", rule).is_empty());
    assert_eq!(
        segment_speech("你好。再见。", rule),
        vec![TextRange { start: 0, end: 6 }]
    );
}

#[test]
fn closes_at_the_first_sentence_end_past_the_target() {
    let text = "甲乙。".repeat(6);
    assert_eq!(
        segment_speech(
            &text,
            SegmentRule {
                target_ms: 1000.0,
                max_characters: 100,
            }
        ),
        vec![
            TextRange { start: 0, end: 6 },
            TextRange { start: 6, end: 12 },
            TextRange { start: 12, end: 18 }
        ]
    );
}

#[test]
fn keeps_a_remainder_of_at_most_half_the_target_in_the_previous_segment() {
    let text = "甲乙。".repeat(3);
    assert_eq!(
        segment_speech(
            &text,
            SegmentRule {
                target_ms: 1300.0,
                max_characters: 100,
            }
        ),
        vec![
            TextRange { start: 0, end: 6 },
            TextRange { start: 6, end: 9 }
        ]
    );
    assert_eq!(
        segment_speech(
            &text,
            SegmentRule {
                target_ms: 1400.0,
                max_characters: 100,
            }
        ),
        vec![TextRange { start: 0, end: 9 }]
    );
}

#[test]
fn waits_longer_at_weak_and_hard_boundaries() {
    let clauses = "甲乙，".repeat(8);
    assert_eq!(
        segment_speech(
            &clauses,
            SegmentRule {
                target_ms: 1000.0,
                max_characters: 100,
            }
        ),
        vec![
            TextRange { start: 0, end: 9 },
            TextRange { start: 9, end: 18 },
            TextRange { start: 18, end: 24 }
        ]
    );
    let words = "word ".repeat(50);
    assert_eq!(
        slices(
            &words,
            &segment_speech(
                &words,
                SegmentRule {
                    target_ms: 3000.0,
                    max_characters: 1000,
                }
            )
        ),
        vec!["word ".repeat(20), "word ".repeat(20), "word ".repeat(10)]
    );
    let run = "甲".repeat(300);
    assert_eq!(
        segment_speech(
            &run,
            SegmentRule {
                target_ms: 5000.0,
                max_characters: 1000,
            }
        ),
        vec![
            TextRange { start: 0, end: 100 },
            TextRange {
                start: 100,
                end: 200
            },
            TextRange {
                start: 200,
                end: 300
            }
        ]
    );
    assert_eq!(
        segment_speech(
            &run,
            SegmentRule {
                target_ms: 15_000.0,
                max_characters: 1000,
            }
        ),
        vec![
            TextRange { start: 0, end: 200 },
            TextRange {
                start: 200,
                end: 300
            }
        ]
    );
}

#[test]
fn never_exceeds_the_provider_limit_even_below_one_unit() {
    let text = "甲乙。".repeat(100);
    assert_eq!(
        segment_speech(
            &text,
            SegmentRule {
                target_ms: 1e9,
                max_characters: 150,
            }
        ),
        vec![
            TextRange { start: 0, end: 150 },
            TextRange {
                start: 150,
                end: 300
            }
        ]
    );
    let run = "甲".repeat(25);
    assert_eq!(
        segment_speech(
            &run,
            SegmentRule {
                target_ms: 1e9,
                max_characters: 10,
            }
        ),
        vec![
            TextRange { start: 0, end: 10 },
            TextRange { start: 10, end: 20 },
            TextRange { start: 20, end: 25 }
        ]
    );
}

#[test]
fn leaves_unreadable_text_out_of_every_segment() {
    let text = "——\n甲乙。\n***\n丙丁。\n……";
    assert_eq!(
        slices(
            text,
            &segment_speech(
                text,
                SegmentRule {
                    target_ms: 100.0,
                    max_characters: 100,
                }
            )
        ),
        vec!["甲乙。", "丙丁。"]
    );
    assert_eq!(
        slices(
            text,
            &segment_speech(
                text,
                SegmentRule {
                    target_ms: 1e9,
                    max_characters: 100,
                }
            )
        ),
        vec!["甲乙。\n***\n丙丁。"]
    );
}

#[test]
fn cuts_before_a_surrogate_pair_instead_of_through_it() {
    let text = format!("a{}", "𠀀".repeat(60));
    let parts = slices(
        &text,
        &segment_speech(
            &text,
            SegmentRule {
                target_ms: 1000.0,
                max_characters: 1000,
            },
        ),
    );
    assert_eq!(
        parts
            .iter()
            .map(|part| part.encode_utf16().count())
            .collect::<Vec<_>>(),
        vec![99, 22]
    );
    assert!(parts.iter().all(|part| !part.contains('\u{FFFD}')));
    assert!(
        segment_speech(
            "𠀀",
            SegmentRule {
                target_ms: 1000.0,
                max_characters: 1,
            }
        )
        .is_empty()
    );
}

#[test]
fn frames_full_samples_across_chunk_borders() {
    let mut framer = PcmFramer::new(4);
    let mut frames = Vec::new();
    for chunk in [&[1u8, 2, 3][..], &[4, 5, 6, 7], &[8, 9, 10]] {
        frames.extend(framer.push(chunk));
    }
    let tail = framer.finish();
    assert_eq!(frames, vec![vec![1, 2, 3, 4], vec![5, 6, 7, 8]]);
    assert_eq!(tail, Some(vec![9, 10]));

    let mut framer = PcmFramer::new(4);
    assert!(framer.push(&[]).is_empty());
    assert_eq!(framer.finish(), None);
    let mut framer = PcmFramer::new(4);
    assert!(framer.push(&[1]).is_empty());
    assert_eq!(framer.finish(), None);
}

use crate::message::{ReplyError, ReplyLog, StoredEvent, StoredReply, find_reply, reply_at};
use async_trait::async_trait;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Reads = Arc<Mutex<Vec<(usize, usize)>>>;

struct MemoryLog {
    events: Vec<StoredEvent>,
    reads: Reads,
}

#[async_trait]
impl ReplyLog for MemoryLog {
    async fn read(
        &self,
        offset: usize,
        length: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<StoredEvent>, ReplyError> {
        self.reads.lock().expect("reads").push((offset, length));
        if cancellation.is_some_and(CancellationToken::is_cancelled) {
            return Err(ReplyError("listener left".to_owned()));
        }
        let end = offset.saturating_add(length).min(self.events.len());
        Ok(self.events.get(offset..end).unwrap_or_default().to_vec())
    }
}

fn reply(message_id: &str, blocks: &[&str]) -> StoredEvent {
    StoredEvent::Assistant {
        message_id: message_id.to_owned(),
        text: blocks.iter().map(|block| (*block).to_owned()).collect(),
    }
}

fn make_log(length: usize, replies: &[(usize, StoredEvent)]) -> (Arc<MemoryLog>, Reads) {
    let mut events = vec![StoredEvent::Other; length];
    for (seq, event) in replies {
        events[*seq] = event.clone();
    }
    let reads = Arc::new(Mutex::new(Vec::new()));
    (
        Arc::new(MemoryLog {
            events,
            reads: Arc::clone(&reads),
        }),
        reads,
    )
}

#[tokio::test]
async fn searches_newest_window_first_when_the_length_is_known() {
    let (log, reads) = make_log(
        600,
        &[
            (10, reply("early", &["第一段。", "第二段。"])),
            (590, reply("late", &["最新。"])),
        ],
    );
    assert_eq!(
        find_reply(log.as_ref(), "late", Some(600), None)
            .await
            .expect("find"),
        Some(StoredReply {
            seq: 590,
            markdown: "最新。".to_owned(),
        })
    );
    assert_eq!(*reads.lock().expect("reads"), vec![(344, 256)]);
    reads.lock().expect("reads").clear();
    assert_eq!(
        find_reply(log.as_ref(), "early", Some(600), None)
            .await
            .expect("find"),
        Some(StoredReply {
            seq: 10,
            markdown: "第一段。第二段。".to_owned(),
        })
    );
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![(344, 256), (88, 256), (0, 88)]
    );
    assert!(
        find_reply(log.as_ref(), "absent", Some(600), None)
            .await
            .expect("find")
            .is_none()
    );
    assert!(
        find_reply(log.as_ref(), "early", Some(0), None)
            .await
            .expect("find")
            .is_none()
    );
}

#[tokio::test]
async fn searches_forward_until_a_short_window_when_the_length_is_unknown() {
    let (log, reads) = make_log(300, &[(280, reply("second-window", &["找到了。"]))]);
    assert_eq!(
        find_reply(log.as_ref(), "second-window", None, None)
            .await
            .expect("find"),
        Some(StoredReply {
            seq: 280,
            markdown: "找到了。".to_owned(),
        })
    );
    assert_eq!(*reads.lock().expect("reads"), vec![(0, 256), (256, 256)]);
    assert!(
        find_reply(log.as_ref(), "absent", None, None)
            .await
            .expect("find")
            .is_none()
    );
    let (exact, exact_reads) = make_log(256, &[]);
    assert!(
        find_reply(exact.as_ref(), "absent", None, None)
            .await
            .expect("find")
            .is_none()
    );
    assert_eq!(
        *exact_reads.lock().expect("reads"),
        vec![(0, 256), (256, 256)]
    );
}

#[tokio::test]
async fn matches_only_the_requested_identity_and_reads_one_event_by_seq() {
    let (log, _reads) = make_log(
        3,
        &[
            (1, reply("shared", &["回答。"])),
            (2, reply("other", &["别的。"])),
        ],
    );
    assert_eq!(
        find_reply(log.as_ref(), "shared", Some(3), None)
            .await
            .expect("find"),
        Some(StoredReply {
            seq: 1,
            markdown: "回答。".to_owned(),
        })
    );
    assert_eq!(
        reply_at(log.as_ref(), "shared", 1, None).await.expect("at"),
        Some(StoredReply {
            seq: 1,
            markdown: "回答。".to_owned(),
        })
    );
    for seq in [0, 2, 9] {
        assert!(
            reply_at(log.as_ref(), "shared", seq, None)
                .await
                .expect("at")
                .is_none()
        );
    }
}

#[tokio::test]
async fn stops_reading_when_the_caller_cancels() {
    let (log, _reads) = make_log(10, &[]);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let error = find_reply(log.as_ref(), "x", Some(10), Some(&cancelled))
        .await
        .expect_err("cancelled");
    assert_eq!(error.0, "listener left");
}

#[test]
fn reduces_headings_paragraphs_quotes_and_lists_to_lines() {
    assert_eq!(
        speech_text("# 标题\n\n第一段。\n\n> 引用的话\n\n- 甲\n- 乙\n\n1. 丙\n"),
        "标题\n第一段。\n引用的话\n甲\n乙\n丙"
    );
}

#[test]
fn keeps_emphasis_links_and_code_text_and_drops_unpaired_markers() {
    assert_eq!(
        speech_text(
            "运行 `pnpm test`，见 [文档](https://example.com)，这很 **重要**、*强调*、~~删除~~。"
        ),
        "运行 pnpm test，见 文档，这很 重要、强调、删除。"
    );
    assert_eq!(
        speech_text("未闭合的 **标记 和 __init__ 以及 ~~波浪"),
        "未闭合的 标记 和 init 以及 波浪"
    );
    assert_eq!(
        speech_text("参见 [引用][ref]。\n\n[ref]: https://example.com"),
        "参见 引用。"
    );
}

#[test]
fn leaves_out_code_tables_images_html_rules_formulas_and_footnotes() {
    let markdown = [
        "开头。",
        "```sh\nrm -rf build\n```",
        "| 列 | 值 |\n| --- | --- |\n| a | 1 |",
        "![图](a.png)",
        "<details>隐藏</details>",
        "---",
        "$$\nE = mc^2\n$$",
        "结尾[^1]。",
        "[^1]: 脚注内容",
    ]
    .join("\n\n");
    assert_eq!(speech_text(&markdown), "开头。\n结尾。");
    assert_eq!(speech_text("```ts\nconst a = 1\n```"), "");
}

#[test]
fn reads_a_short_inline_formula_and_skips_a_long_one() {
    assert_eq!(
        speech_text("质能方程 $E = mc^2$ 很短。"),
        "质能方程 E = mc^2 很短。"
    );
    assert_eq!(
        speech_text("这个 $\\int_0^1 x^2 \\, dx = \\frac{1}{3}$ 很长。"),
        "这个  很长。"
    );
    assert_eq!(
        speech_text("下标 $a_1 * b_2 * c_3$ 照读。"),
        "下标 a_1 * b_2 * c_3 照读。"
    );
    assert_eq!(
        speech_text("行内 $$E = mc^2$$ 也按块级公式略过。"),
        "行内  也按块级公式略过。"
    );
}

#[test]
fn reads_dollars_as_delimiters_only_outside_code_and_html_and_only_in_pairs() {
    assert_eq!(
        speech_text("运行 `echo $HOME $PATH` 即可。"),
        "运行 echo $HOME $PATH 即可。"
    );
    assert_eq!(
        speech_text("```sh\necho $A $B\n```\n\n价格是 \\$5 和 \\$10。"),
        "价格是 $5 和 $10。"
    );
    assert_eq!(
        speech_text("只有一个 $ 符号。\n\n下一段还有一个 $ 符号。"),
        "只有一个 $ 符号。\n下一段还有一个 $ 符号。"
    );
    assert_eq!(
        speech_text("<kbd>$x$</kbd> 之后 $y$ 照读。"),
        "x 之后 y 照读。"
    );
    assert_eq!(
        speech_text("<div>\n$x$\n</div>\n\n之后 $y$ 照读。"),
        "之后 y 照读。"
    );
}

#[test]
fn keeps_money_as_text_and_still_finds_a_formula_beside_it() {
    let plans = "Plan A costs $20 per month while plan B costs $35.";
    assert_eq!(speech_text(plans), plans);
    assert_eq!(
        speech_text("套餐 A 每月 $20，套餐 B 每月 $35。"),
        "套餐 A 每月 $20，套餐 B 每月 $35。"
    );
    assert_eq!(
        speech_text("Between $5-$10 each, or US$5 and CA$7."),
        "Between $5-$10 each, or US$5 and CA$7."
    );
    assert_eq!(
        speech_text("It costs $5 and the formula $x$ shows it."),
        "It costs $5 and the formula x shows it."
    );
    assert_eq!(
        speech_text("写成 $ x + y $ 时照原样读。"),
        "写成 $ x + y $ 时照原样读。"
    );
}

#[test]
fn treats_a_source_line_break_as_spacing_and_a_hard_break_as_a_new_line() {
    assert_eq!(speech_text("第一行\n第二行"), "第一行 第二行");
    assert_eq!(speech_text("第一行  \n第二行"), "第一行\n第二行");
    assert_eq!(speech_text("\n\n"), "");
}
