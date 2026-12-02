//! Model-facing rendering of registry reads: the consuming delta (stdout, then
//! one marked stderr section), the `[status: …]` line, and the public job
//! projection the tool schemas expose.
//!
//! These functions are the Rust port of `packages/jobs/tool-jobs/src/render.ts`;
//! the shell tools render their own foreground results through the same
//! vocabulary in `dsh-shell`.

use crate::JobView;
use crate::ring::JobChunk;

/// Job state safe for model-authored programs: ownership and offsets are omitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicJobSnapshot {
    /// Registry-issued id.
    pub id: String,
    /// Producer kind.
    pub kind: String,
    /// Producer-supplied label.
    pub label: String,
    /// Current lifecycle state.
    pub status: &'static str,
    /// The live progress line while running, the terminal reason once settled.
    pub detail: Option<String>,
    /// Epoch ms when the job was registered.
    pub started_at: u64,
    /// Epoch ms when the job settled.
    pub finished_at: Option<u64>,
}

/// The one-line qualifier the model reads beside a status.
#[must_use]
pub fn job_detail(job: &JobView) -> Option<String> {
    job.progress.clone().or_else(|| job.detail.clone())
}

/// Remove ownership, offsets, and limits from a registry projection.
#[must_use]
pub fn public_job(job: &JobView) -> PublicJobSnapshot {
    PublicJobSnapshot {
        id: job.id.clone(),
        kind: job.kind.clone(),
        label: job.label.clone(),
        status: job.status.as_str(),
        detail: job_detail(job),
        started_at: job.started_at,
        finished_at: job.finished_at,
    }
}

/// Render generic status with optional detail.
#[must_use]
pub fn status_line(snapshot: &PublicJobSnapshot) -> String {
    match &snapshot.detail {
        Some(detail) => format!("[status: {}, {detail}]", snapshot.status),
        None => format!("[status: {}]", snapshot.status),
    }
}

/// Render one consuming read for the model.
///
/// `stdout` and unlabeled chunks keep their order, then every `stderr` chunk
/// appears in one `[stderr]` section — exactly as the shell tools render a
/// foreground result. `log` chunks never reach the model. Lost bytes end the
/// read with the dropped-output notice naming the job's spill files.
#[must_use]
pub fn render_model_delta(chunks: &[JobChunk], lossy: bool, spill_paths: &[String]) -> String {
    let visible: Vec<&JobChunk> = chunks
        .iter()
        .filter(|chunk| chunk.channel != Some(crate::JobChannel::Log))
        .collect();
    let out: String = visible
        .iter()
        .filter(|chunk| chunk.channel != Some(crate::JobChannel::Stderr))
        .map(|chunk| chunk.text.as_str())
        .collect();
    let err: String = visible
        .iter()
        .filter(|chunk| chunk.channel == Some(crate::JobChannel::Stderr))
        .map(|chunk| chunk.text.as_str())
        .collect();
    let separator = if !out.is_empty() && !out.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let mut body = out;
    if !err.is_empty() {
        body.push_str(separator);
        body.push_str("[stderr]\n");
        body.push_str(&err);
    }
    if !lossy && !visible.iter().any(|chunk| chunk.gap_before) {
        return body;
    }
    let notice = if spill_paths.is_empty() {
        "[some output was dropped from memory; full output: (unavailable)]".to_owned()
    } else {
        format!(
            "[some output was dropped from memory; full output: {}]",
            spill_paths.join(", ")
        )
    };
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&notice);
    body
}

/// Keep at most `max_bytes` from the end of `text` without splitting a
/// character.
#[must_use]
pub fn truncate_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// Fit `content` plus a mandatory `suffix` into `max_bytes`, tail-trimming the
/// content and marking the omission.
#[must_use]
pub fn fit_with_suffix(
    content: &str,
    suffix: &str,
    max_bytes: Option<usize>,
    omitted: &str,
) -> String {
    let complete = format!("{content}{suffix}");
    let Some(max_bytes) = max_bytes else {
        return complete;
    };
    if complete.len() <= max_bytes {
        return complete;
    }
    let marker = if content.ends_with(omitted.trim_start()) {
        ""
    } else {
        omitted
    };
    let fixed = format!("{marker}{suffix}");
    if fixed.len() >= max_bytes {
        return truncate_tail(&fixed, max_bytes);
    }
    let available = max_bytes - fixed.len();
    format!("{}{fixed}", truncate_tail(content, available))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::JobChannel;

    fn chunk(at: u64, text: &str, channel: JobChannel) -> JobChunk {
        JobChunk {
            at,
            text: text.to_owned(),
            channel: Some(channel),
            gap_before: false,
        }
    }

    #[test]
    fn renders_stdout_then_one_stderr_section() {
        let chunks = vec![
            chunk(0, "a\n", JobChannel::Stdout),
            chunk(2, "warn\n", JobChannel::Stderr),
            chunk(7, "b", JobChannel::Stdout),
        ];
        assert_eq!(
            render_model_delta(&chunks, false, &[]),
            "a\nb\n[stderr]\nwarn\n"
        );
        assert_eq!(
            render_model_delta(&[chunk(0, "only\n", JobChannel::Stderr)], false, &[]),
            "[stderr]\nonly\n"
        );
    }

    #[test]
    fn skips_log_chunks_and_appends_the_loss_notice() {
        let chunks = vec![
            chunk(0, "out\n", JobChannel::Stdout),
            chunk(4, "phase\n", JobChannel::Log),
        ];
        assert_eq!(render_model_delta(&chunks, false, &[]), "out\n");
        assert_eq!(
            render_model_delta(&chunks, true, &["/spill/out.log".to_owned()]),
            "out\n[some output was dropped from memory; full output: /spill/out.log]"
        );
        assert_eq!(
            render_model_delta(&[], true, &[]),
            "[some output was dropped from memory; full output: (unavailable)]"
        );
    }

    #[test]
    fn status_line_includes_the_detail_only_when_present() {
        let snapshot = PublicJobSnapshot {
            id: "bash-1".to_owned(),
            kind: "bash".to_owned(),
            label: "echo".to_owned(),
            status: "completed",
            detail: Some("exit code: 0".to_owned()),
            started_at: 1,
            finished_at: Some(2),
        };
        assert_eq!(status_line(&snapshot), "[status: completed, exit code: 0]");
        let running = PublicJobSnapshot {
            detail: None,
            status: "running",
            ..snapshot
        };
        assert_eq!(status_line(&running), "[status: running]");
    }

    #[test]
    fn fitting_keeps_the_suffix_and_marks_the_omission() {
        assert_eq!(
            fit_with_suffix("body", "\nsuffix", None, ""),
            "body\nsuffix"
        );
        assert_eq!(
            fit_with_suffix("body", "\nsuffix", Some(100), "\n[output truncated]"),
            "body\nsuffix"
        );
        let fitted = fit_with_suffix(
            &"x".repeat(200),
            "\n[status: completed, exit code: 0]",
            Some(90),
            "\n[output truncated]",
        );
        assert!(fitted.ends_with("[status: completed, exit code: 0]"));
        assert!(fitted.contains("[output truncated]"));
        assert!(fitted.len() <= 90);
    }
}
