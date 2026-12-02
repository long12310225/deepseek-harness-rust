//! Model-facing result rendering for the shell tools.
//!
//! Ports `packages/shell/tool-bash/src/render.ts` plus the shared exit-status
//! marker contract from `packages/shell/shell/src/render.ts`.

use dsh_jobs::JobChunk;
use dsh_subprocess::CollectedOutput;

use crate::types::{SandboxInfo, ShellRunResult};

/// `[sandbox: file access denied under <mode> mode]`.
#[must_use]
pub fn sandbox_denial_marker(mode: &str) -> String {
    format!("[sandbox: file access denied under {mode} mode]")
}

/// The same-turn escalation hint that rides a denial.
#[must_use]
pub fn escalation_hint_marker(subject: &str) -> String {
    format!(
        "[sandbox: escalation available — retry this exact {subject} once with sandbox_permissions (the narrowest wider mode that suffices) + justification; the approval prompt asks the user]"
    )
}

/// The model-facing `sandbox_permissions` description.
#[must_use]
pub fn sandbox_permissions_description(subject: &str) -> String {
    format!(
        "The narrowest wider sandbox mode for a one-shot retry of the exact {subject} the sandbox just denied; the retry asks the user for approval."
    )
}

/// Append the truncation notice (with the full-output spill path) to a
/// stream's text.
fn stream_text(output: &CollectedOutput) -> String {
    if !output.truncated {
        return output.text.clone();
    }
    format!(
        "{}\n[output truncated; full output: {}]",
        output.text,
        output.spill_path.as_deref().unwrap_or("(unavailable)")
    )
}

/// Shape one finished run into the text the model sees.
///
/// Non-zero exits are reported, not errored. Markers are ordered: sandbox
/// denial, timeout, outside stop, then the signal or exit marker last (the
/// exit-status parse anchors there).
#[must_use]
pub fn render_result(result: &ShellRunResult, stopped: Option<&str>) -> String {
    render_result_with_escalation(result, stopped, false)
}

/// [`render_result`] for a composition that advertises the escalation fields:
/// a policy denial then carries the same-turn escalation hint.
#[must_use]
pub fn render_result_with_escalation(
    result: &ShellRunResult,
    stopped: Option<&str>,
    escalation_advertised: bool,
) -> String {
    let out = stream_text(&result.stdout);
    let err = stream_text(&result.stderr);
    let mut body = out;
    if !err.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("[stderr]\n");
        body.push_str(&err);
    }
    if body.is_empty() {
        body.push_str("(no output)");
    }

    let mut markers: Vec<String> = Vec::new();
    if let Some(sandbox) = &result.sandbox {
        if sandbox.denied {
            markers.push(sandbox_denial_marker(&sandbox.mode));
            if escalation_advertised {
                markers.push(escalation_hint_marker("command"));
            }
        }
    }
    if result.timed_out {
        markers.push(format!("[timed out after {}ms]", result.timeout_ms));
    }
    if let Some(stopped) = stopped {
        markers.push(format!("[stopped: {stopped}]"));
    }
    if let Some(signal) = &result.signal {
        markers.push(format!("[killed by signal: {signal}]"));
    } else if result.exit_code != Some(0) {
        // `null` renders literally: a preparation timeout has no exit code.
        let code = match result.exit_code {
            Some(code) => code.to_string(),
            None => "null".to_owned(),
        };
        markers.push(format!("[exit code: {code}]"));
    }
    if markers.is_empty() {
        return body;
    }
    if !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&markers.join("\n"));
    body
}

/// Shape a foreground call that stopped waiting into the text the model sees.
#[must_use]
pub fn render_promoted(job_id: &str, timeout_ms: u64, output: &str) -> String {
    let body = if output.is_empty() {
        String::new()
    } else if output.ends_with('\n') {
        output.to_owned()
    } else {
        format!("{output}\n")
    };
    format!("{body}[still running after {timeout_ms}ms; moved to background job {job_id}]")
}

/// Shape the one consuming registry read a foreground call embeds when it
/// stops waiting: the delta, the dropped-output notice when the cursor fell
/// behind the ring, and any sandbox notice.
#[must_use]
pub fn render_job_read(
    delta: &str,
    lossy: bool,
    spill_paths: &[String],
    sandbox: Option<&SandboxInfo>,
) -> String {
    render_job_read_with_escalation(delta, lossy, spill_paths, sandbox, false)
}

/// [`render_job_read`] for a composition that advertises the escalation fields.
#[must_use]
pub fn render_job_read_with_escalation(
    delta: &str,
    lossy: bool,
    spill_paths: &[String],
    sandbox: Option<&SandboxInfo>,
    escalation_advertised: bool,
) -> String {
    let mut notices: Vec<String> = Vec::new();
    if lossy {
        notices.push(if spill_paths.is_empty() {
            "[some output was dropped from memory; full output: (unavailable)]".to_owned()
        } else {
            format!(
                "[some output was dropped from memory; full output: {}]",
                spill_paths.join(", ")
            )
        });
    }
    if let Some(sandbox) = sandbox {
        if sandbox.runner_failed == Some(true) {
            notices.push(format!(
                "[sandbox: the sandbox runner itself failed under {} mode — the command did not run; this is a sandbox problem, not a command failure]",
                sandbox.mode
            ));
        } else if sandbox.denied {
            notices.push(sandbox_denial_marker(&sandbox.mode));
            if escalation_advertised {
                notices.push(escalation_hint_marker("command"));
            }
        }
    }
    if notices.is_empty() {
        return delta.to_owned();
    }
    let mut body = delta.to_owned();
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&notices.join("\n"));
    body
}

/// The ring chunks of one consuming registry read as the shell tools render a
/// process read: stdout chunks in order, then every stderr chunk in one
/// `[stderr]` section.
#[must_use]
pub fn ring_delta(chunks: &[JobChunk]) -> String {
    let out: String = chunks
        .iter()
        .filter(|chunk| chunk.channel != Some(dsh_jobs::JobChannel::Stderr))
        .map(|chunk| chunk.text.as_str())
        .collect();
    let err: String = chunks
        .iter()
        .filter(|chunk| chunk.channel == Some(dsh_jobs::JobChannel::Stderr))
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
    body
}

/// The structured exit status recovered from a rendered result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedExitStatus {
    /// The output body with the consumed exit marker removed.
    pub body: String,
    /// The recovered status: an exit code or a signal name.
    pub status: ExitStatus,
}

/// One recovered terminal status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    /// A numeric exit code (0 when no marker was present).
    ExitCode(i32),
    /// A terminating signal.
    Signal(String),
}

/// Split a rendered shell-tool result into its output body and the structured
/// exit status — the inverse of the `[exit code: N]` / `[killed by signal: X]`
/// markers the renderer appends.
///
/// The consumed marker is removed from the body; other markers (timeout,
/// sandbox denial) carry facts no terminal pill shows, so they stay.
#[must_use]
pub fn parse_exit_status(text: &str) -> ParsedExitStatus {
    let signal_prefix = "\n[killed by signal: ";
    let exit_prefix = "\n[exit code: ";
    if let Some(rest) = text.strip_suffix(']') {
        if let Some(position) = rest.rfind(signal_prefix) {
            let value = &rest[position + signal_prefix.len()..];
            if !value.is_empty() && !value.contains(']') && !value.contains('\n') {
                return ParsedExitStatus {
                    body: text[..position].to_owned(),
                    status: ExitStatus::Signal(value.to_owned()),
                };
            }
        }
        if let Some(position) = rest.rfind(exit_prefix) {
            let value = &rest[position + exit_prefix.len()..];
            if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
                if let Ok(code) = value.parse::<i32>() {
                    return ParsedExitStatus {
                        body: text[..position].to_owned(),
                        status: ExitStatus::ExitCode(code),
                    };
                }
            }
        }
    }
    ParsedExitStatus {
        body: text.to_owned(),
        status: ExitStatus::ExitCode(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_subprocess::CollectedOutput;

    fn base() -> ShellRunResult {
        ShellRunResult {
            exit_code: Some(0),
            signal: None,
            timed_out: false,
            aborted: false,
            timeout_ms: 1000,
            stdout: CollectedOutput::default(),
            stderr: CollectedOutput::default(),
            sandbox: None,
        }
    }

    fn output(text: &str) -> CollectedOutput {
        CollectedOutput {
            text: text.to_owned(),
            truncated: false,
            spill_path: None,
        }
    }

    #[test]
    fn renders_stderr_only_output_without_a_stdout_prefix() {
        let result = ShellRunResult {
            stderr: output("err\n"),
            ..base()
        };
        assert_eq!(render_result(&result, None), "[stderr]\nerr\n");
    }

    #[test]
    fn adds_a_separator_when_stdout_lacks_a_trailing_newline() {
        let result = ShellRunResult {
            stdout: output("out"),
            stderr: output("err"),
            ..base()
        };
        assert_eq!(render_result(&result, None), "out\n[stderr]\nerr");
    }

    #[test]
    fn appends_exit_markers_after_a_newline() {
        let result = ShellRunResult {
            exit_code: Some(7),
            stdout: output("x"),
            ..base()
        };
        assert_eq!(render_result(&result, None), "x\n[exit code: 7]");
    }

    #[test]
    fn renders_signal_kills_without_a_timeout_marker() {
        let result = ShellRunResult {
            exit_code: None,
            signal: Some("SIGKILL".to_owned()),
            ..base()
        };
        assert_eq!(
            render_result(&result, None),
            "(no output)\n[killed by signal: SIGKILL]"
        );
    }

    #[test]
    fn reports_a_trapped_timeout_that_exited_zero_without_a_kill_marker() {
        let result = ShellRunResult {
            timed_out: true,
            ..base()
        };
        assert_eq!(
            render_result(&result, None),
            "(no output)\n[timed out after 1000ms]"
        );
    }

    #[test]
    fn orders_the_timeout_marker_before_the_kill_marker() {
        let result = ShellRunResult {
            exit_code: None,
            signal: Some("SIGTERM".to_owned()),
            timed_out: true,
            ..base()
        };
        assert_eq!(
            render_result(&result, None),
            "(no output)\n[timed out after 1000ms]\n[killed by signal: SIGTERM]"
        );
    }

    #[test]
    fn reports_an_outside_stop_by_its_reason_ahead_of_the_signal() {
        let result = ShellRunResult {
            exit_code: None,
            signal: Some("SIGTERM".to_owned()),
            ..base()
        };
        assert_eq!(
            render_result(&result, Some("cancelled by the user")),
            "(no output)\n[stopped: cancelled by the user]\n[killed by signal: SIGTERM]"
        );
    }

    #[test]
    fn notes_truncation_with_a_fallback_when_no_spill_path_exists() {
        let result = ShellRunResult {
            stdout: CollectedOutput {
                text: "tail".to_owned(),
                truncated: true,
                spill_path: None,
            },
            ..base()
        };
        assert_eq!(
            render_result(&result, None),
            "tail\n[output truncated; full output: (unavailable)]"
        );
    }

    #[test]
    fn renders_a_preparation_timeout_with_a_null_exit_code() {
        let result = ShellRunResult {
            exit_code: None,
            timed_out: true,
            timeout_ms: 100,
            ..base()
        };
        assert_eq!(
            render_result(&result, None),
            "(no output)\n[timed out after 100ms]\n[exit code: null]"
        );
    }

    #[test]
    fn reports_sandbox_denials_before_exit_status() {
        let result = ShellRunResult {
            exit_code: Some(1),
            stderr: output("denied"),
            sandbox: Some(SandboxInfo {
                mode: "read-only".to_owned(),
                denied: true,
                enforcement: None,
                runner_failed: None,
            }),
            ..base()
        };
        let rendered = render_result(&result, None);
        assert!(rendered.ends_with("denied under read-only mode]\n[exit code: 1]"));
        // This composition advertises no escalation targets, so no hint.
        assert!(!rendered.contains("escalation available"));
    }

    #[test]
    fn an_advertised_escalation_rides_a_denial() {
        let result = ShellRunResult {
            exit_code: Some(1),
            stderr: output("denied"),
            sandbox: Some(SandboxInfo {
                mode: "workspace-write".to_owned(),
                denied: true,
                enforcement: None,
                runner_failed: None,
            }),
            ..base()
        };
        let rendered = render_result_with_escalation(&result, None, true);
        assert!(
            rendered.contains(
                "[sandbox: escalation available — retry this exact command once with \
                 sandbox_permissions (the narrowest wider mode that suffices) + justification; \
                 the approval prompt asks the user]"
            ),
            "{rendered}"
        );
        // The hint stays behind the policy marker, before the exit marker.
        assert!(
            rendered.find("file access denied").unwrap()
                < rendered.find("escalation available").unwrap()
        );
        assert!(rendered.contains("[exit code: 1]"));
        let read =
            render_job_read_with_escalation("tail", false, &[], result.sandbox.as_ref(), true);
        assert!(read.contains("escalation available"), "{read}");
    }

    #[test]
    fn renders_promoted_output_with_one_separating_newline() {
        assert_eq!(
            render_promoted("bash-7", 120_000, ""),
            "[still running after 120000ms; moved to background job bash-7]"
        );
        assert_eq!(
            render_promoted("bash-7", 250, "partial"),
            "partial\n[still running after 250ms; moved to background job bash-7]"
        );
        assert_eq!(
            render_promoted("bash-7", 250, "line\n"),
            "line\n[still running after 250ms; moved to background job bash-7]"
        );
    }

    #[test]
    fn job_read_notices_cover_loss_and_sandbox_facts() {
        assert_eq!(render_job_read("out\n", false, &[], None), "out\n");
        assert_eq!(render_job_read("tail", false, &[], None), "tail");
        assert_eq!(
            render_job_read("out\n", true, &["/spill/out.log".to_owned()], None),
            "out\n[some output was dropped from memory; full output: /spill/out.log]"
        );
        assert_eq!(render_job_read("tail", false, &[], None), "tail");
        let denied = render_job_read(
            "tail",
            false,
            &[],
            Some(&SandboxInfo {
                mode: "read-only".to_owned(),
                denied: true,
                enforcement: None,
                runner_failed: None,
            }),
        );
        assert_eq!(
            denied,
            "tail\n[sandbox: file access denied under read-only mode]"
        );
        let runner = render_job_read(
            "",
            false,
            &[],
            Some(&SandboxInfo {
                mode: "workspace-write".to_owned(),
                denied: true,
                enforcement: None,
                runner_failed: Some(true),
            }),
        );
        assert!(runner.contains("sandbox runner itself failed under workspace-write mode"));
        assert!(!runner.contains("file access denied"));
    }

    #[test]
    fn ring_delta_orders_stdout_then_one_stderr_section() {
        let chunk = |text: &str, channel| JobChunk {
            at: 0,
            text: text.to_owned(),
            channel: Some(channel),
            gap_before: false,
        };
        assert_eq!(ring_delta(&[]), "");
        assert_eq!(
            ring_delta(&[
                chunk("a\n", dsh_jobs::JobChannel::Stdout),
                chunk("warn\n", dsh_jobs::JobChannel::Stderr),
                chunk("b", dsh_jobs::JobChannel::Stdout),
            ]),
            "a\nb\n[stderr]\nwarn\n"
        );
        assert_eq!(
            ring_delta(&[chunk("only\n", dsh_jobs::JobChannel::Stderr)]),
            "[stderr]\nonly\n"
        );
    }

    #[test]
    fn parses_exit_status_as_the_inverse_of_the_markers() {
        let clean = parse_exit_status("hi\n\n");
        assert_eq!(clean.body, "hi\n\n");
        assert_eq!(clean.status, ExitStatus::ExitCode(0));

        let nonzero = parse_exit_status("oops\n[exit code: 3]");
        assert_eq!(nonzero.body, "oops");
        assert_eq!(nonzero.status, ExitStatus::ExitCode(3));

        // Marker-like output with no leading newline is not a marker.
        let falsy = parse_exit_status("[exit code: 5]");
        assert_eq!(falsy.body, "[exit code: 5]");
        assert_eq!(falsy.status, ExitStatus::ExitCode(0));

        let killed = parse_exit_status("gone\n[killed by signal: SIGKILL]");
        assert_eq!(killed.body, "gone");
        assert_eq!(killed.status, ExitStatus::Signal("SIGKILL".to_owned()));

        let fake_signal = parse_exit_status("[killed by signal: SIGKILL]");
        assert_eq!(fake_signal.status, ExitStatus::ExitCode(0));

        // A marker no pill shows (the timeout) stays in the body.
        let timed = parse_exit_status("slow\n[timed out after 100ms]\n[exit code: 143]");
        assert_eq!(timed.body, "slow\n[timed out after 100ms]");
        assert_eq!(timed.status, ExitStatus::ExitCode(143));
    }
}
