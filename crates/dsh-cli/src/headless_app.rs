//! The `dsh --profile headless` app's command line.
//!
//! Mirrors `packages/bundle/headless/src/startup.ts` in the pinned oracle: the
//! task positional, Session identity, permission options, output mode, and
//! help, plus the exact usage validations the action performs.

#![forbid(unsafe_code)]

use crate::help::HEADLESS_HELP;
use serde_json::json;
use std::io::{self, Write};
use std::path::Path;

/// Approval policies the flag accepts, in help order.
pub const APPROVAL_POLICIES: [&str; 2] = ["ask", "never"];

/// Exit status commander uses for every usage diagnostic.
pub const USAGE_ERROR_EXIT: i32 = 1;

/// The task text this invocation asked for and its run options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessInvocation {
    /// The task text, or `None` when the runner reads stdin.
    pub task: Option<String>,
    /// Exact Session identity to adopt.
    pub session_id: Option<String>,
    /// Whether stdout carries the machine-readable event stream.
    pub json: bool,
    /// Permission preset to apply before the task.
    pub permission_mode: Option<String>,
    /// Approval behavior applied after the preset selection.
    pub approval_policy: Option<String>,
    /// Explicit absolute write grants for this invocation.
    pub add_dirs: Vec<String>,
}

/// The parse outcome: run, or an already-printed terminal outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadlessParse {
    /// Run the one-shot task.
    Run(HeadlessInvocation),
    /// Help or a usage diagnostic was already written.
    Exit {
        /// Process exit code the caller must use.
        code: i32,
    },
}

/// Parse the headless app's arguments.
///
/// `stdin_is_terminal` decides whether an interactive invocation without a
/// task is a usage error, exactly as the oracle's action does.
///
/// # Errors
///
/// Returns the sink's I/O error when writing help or diagnostics fails.
pub fn parse(
    argv: &[String],
    stdin_is_terminal: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<HeadlessParse> {
    let json = json_requested(argv);
    let mut tasks: Vec<String> = Vec::new();
    let mut session_id: Option<String> = None;
    let mut permission_mode: Option<String> = None;
    let mut approval_policy: Option<String> = None;
    let mut add_dirs: Vec<String> = Vec::new();
    let mut as_json = false;

    let mut index = 0;
    while index < argv.len() {
        let argument = argv[index].as_str();
        if argument == "--" {
            tasks.extend(argv[index + 1..].iter().cloned());
            break;
        }
        if argument == "-h" || argument == "--help" {
            out.write_all(HEADLESS_HELP.as_bytes())?;
            return Ok(HeadlessParse::Exit { code: 0 });
        }
        if let Some(token) = argument.strip_prefix("--") {
            let (name, inline) = match token.split_once('=') {
                Some((name, value)) => (format!("--{name}"), Some(value.to_owned())),
                None => (format!("--{token}"), None),
            };
            match name.as_str() {
                "--json" => {
                    if inline.is_some() {
                        return fail(
                            json,
                            &format!("error: unknown option '{argument}'"),
                            out,
                            err,
                        );
                    }
                    as_json = true;
                    index += 1;
                    continue;
                }
                "--session-id" | "--permission-mode" | "--approval-policy" | "--add-dir" => {
                    let flags = match name.as_str() {
                        "--session-id" => "--session-id <id>",
                        "--permission-mode" => "--permission-mode <preset>",
                        "--approval-policy" => "--approval-policy <policy>",
                        _ => "--add-dir <path>",
                    };
                    let value = match inline {
                        Some(value) => {
                            index += 1;
                            value
                        }
                        None => match argv.get(index + 1) {
                            Some(value) => {
                                index += 2;
                                value.clone()
                            }
                            None => {
                                return fail(
                                    json,
                                    &format!("error: option '{flags}' argument missing"),
                                    out,
                                    err,
                                );
                            }
                        },
                    };
                    match name.as_str() {
                        "--session-id" => session_id = Some(value),
                        "--permission-mode" => permission_mode = Some(value),
                        "--approval-policy" => {
                            if !APPROVAL_POLICIES.contains(&value.as_str()) {
                                return fail(
                                    json,
                                    &format!(
                                        "error: option '{flags}' argument '{value}' is invalid. \
                                         Allowed choices are {}.",
                                        APPROVAL_POLICIES.join(", ")
                                    ),
                                    out,
                                    err,
                                );
                            }
                            approval_policy = Some(value);
                        }
                        _ => add_dirs.push(value),
                    }
                    continue;
                }
                _ => {
                    return fail(
                        json,
                        &format!("error: unknown option '{argument}'"),
                        out,
                        err,
                    );
                }
            }
        }
        if argument.starts_with('-') && argument.len() > 1 && !crate::is_negative_number(argument) {
            return fail(
                json,
                &format!("error: unknown option '{argument}'"),
                out,
                err,
            );
        }
        tasks.push(argument.to_owned());
        index += 1;
    }

    if tasks.len() > 1 && tasks.iter().any(|task| task == "-") {
        return fail(json, "error: `-` must be the only task argument", out, err);
    }
    let joined = tasks.join(" ");
    if !tasks.is_empty() && joined.trim().is_empty() {
        return fail(json, TASK_REQUIRED, out, err);
    }
    let task = if tasks.is_empty() { None } else { Some(joined) };
    if task.is_none() && stdin_is_terminal {
        return fail(json, TASK_REQUIRED, out, err);
    }
    if session_id
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return fail(
            json,
            "error: --session-id requires a non-empty session id",
            out,
            err,
        );
    }
    if permission_mode
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return fail(
            json,
            "error: --permission-mode requires a non-empty preset name",
            out,
            err,
        );
    }
    if add_dirs
        .iter()
        .any(|path| !Path::new(path).is_absolute() || path.contains('\0'))
    {
        return fail(
            json,
            "error: --add-dir requires an absolute directory path in the execution environment",
            out,
            err,
        );
    }

    Ok(HeadlessParse::Run(HeadlessInvocation {
        task,
        session_id,
        json: as_json,
        permission_mode,
        approval_policy,
        add_dirs,
    }))
}

/// The diagnostic both a blank task and an interactive run without one report.
pub const TASK_REQUIRED: &str =
    "error: a task is required, for example: dsh --profile headless \"run the tests\"";

/// Whether the raw invocation asks for the machine-readable stream.
///
/// The scan stops at `--` and skips option operands, so a literal `--json`
/// used as an option value or a positional never installs the JSON error
/// override.
#[must_use]
pub fn json_requested(argv: &[String]) -> bool {
    let mut index = 0;
    while index < argv.len() {
        let argument = argv[index].as_str();
        if argument == "--" {
            return false;
        }
        if argument == "--json" {
            return true;
        }
        if matches!(
            argument,
            "--session-id" | "--permission-mode" | "--approval-policy" | "--add-dir"
        ) {
            index += 1;
        }
        index += 1;
    }
    false
}

/// Write a usage diagnostic; under `--json` the event replaces the stderr text.
fn fail(
    json: bool,
    message: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<HeadlessParse> {
    if json {
        let sanitized = message.strip_prefix("error: ").unwrap_or(message);
        writeln!(out, "{}", json!({"type": "error", "message": sanitized}))?;
    } else {
        writeln!(err, "{message}")?;
    }
    Ok(HeadlessParse::Exit {
        code: USAGE_ERROR_EXIT,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_rendered(argv: &[&str], stdin_is_terminal: bool) -> (HeadlessParse, String, String) {
        let argv: Vec<String> = argv.iter().map(|value| (*value).to_owned()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let parsed = parse(&argv, stdin_is_terminal, &mut out, &mut err).expect("parse");
        (
            parsed,
            String::from_utf8(out).expect("utf8"),
            String::from_utf8(err).expect("utf8"),
        )
    }

    #[test]
    fn help_prints_the_recorded_text() {
        let (parsed, out, err) = parse_rendered(&["--help"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 0 });
        assert_eq!(out, HEADLESS_HELP);
        assert_eq!(err, "");

        let (parsed, out, _) = parse_rendered(&["-h"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 0 });
        assert_eq!(out, HEADLESS_HELP);
    }

    #[test]
    fn words_are_joined_by_spaces() {
        let (parsed, _, _) = parse_rendered(&["say", "hi", "now"], false);
        assert_eq!(
            parsed,
            HeadlessParse::Run(HeadlessInvocation {
                task: Some("say hi now".to_owned()),
                session_id: None,
                json: false,
                permission_mode: None,
                approval_policy: None,
                add_dirs: Vec::new(),
            })
        );
    }

    #[test]
    fn unknown_option_is_a_usage_error() {
        let (parsed, out, err) = parse_rendered(&["--does-not-exist"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(out, "");
        assert_eq!(err, "error: unknown option '--does-not-exist'\n");
    }

    #[test]
    fn a_boolean_flag_with_a_value_is_an_unknown_option() {
        let (parsed, _, err) = parse_rendered(&["--json=true", "hi"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(err, "error: unknown option '--json=true'\n");
    }

    #[test]
    fn a_missing_option_value_matches_commander() {
        let (parsed, _, err) = parse_rendered(&["--session-id"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(err, "error: option '--session-id <id>' argument missing\n");
    }

    #[test]
    fn approval_policy_choices_are_validated() {
        let (parsed, _, err) = parse_rendered(&["--approval-policy", "sometimes", "hi"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(
            err,
            "error: option '--approval-policy <policy>' argument 'sometimes' is invalid. \
             Allowed choices are ask, never.\n"
        );

        let (parsed, _, _) = parse_rendered(&["--approval-policy", "never", "hi"], false);
        assert!(matches!(
            parsed,
            HeadlessParse::Run(HeadlessInvocation {
                approval_policy: Some(ref policy),
                ..
            }) if policy == "never"
        ));
    }

    #[test]
    fn a_blank_task_is_a_usage_error() {
        let (parsed, out, err) = parse_rendered(&["   "], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(out, "");
        assert_eq!(err, format!("{TASK_REQUIRED}\n"));
    }

    #[test]
    fn json_errors_replace_the_stderr_diagnostic() {
        let (parsed, out, err) = parse_rendered(&["--json", ""], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(
            out,
            "{\"type\":\"error\",\"message\":\"a task is required, for example: \
             dsh --profile headless \\\"run the tests\\\"\"}\n"
        );
        assert_eq!(err, "");

        let (parsed, out, err) = parse_rendered(&["--json", "--bogus"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(
            out,
            "{\"type\":\"error\",\"message\":\"unknown option '--bogus'\"}\n"
        );
        assert_eq!(err, "");
    }

    #[test]
    fn a_lone_dash_must_be_the_only_task_argument() {
        let (parsed, _, err) = parse_rendered(&["a", "-"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(err, "error: `-` must be the only task argument\n");

        let (parsed, _, _) = parse_rendered(&["-"], false);
        assert_eq!(
            parsed,
            HeadlessParse::Run(HeadlessInvocation {
                task: Some("-".to_owned()),
                session_id: None,
                json: false,
                permission_mode: None,
                approval_policy: None,
                add_dirs: Vec::new(),
            })
        );
    }

    #[test]
    fn an_interactive_stdin_without_a_task_is_a_usage_error() {
        let (parsed, _, err) = parse_rendered(&[], true);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(err, format!("{TASK_REQUIRED}\n"));

        let (parsed, _, _) = parse_rendered(&[], false);
        assert_eq!(
            parsed,
            HeadlessParse::Run(HeadlessInvocation {
                task: None,
                session_id: None,
                json: false,
                permission_mode: None,
                approval_policy: None,
                add_dirs: Vec::new(),
            })
        );
    }

    #[test]
    fn blank_option_values_are_rejected() {
        let (parsed, _, err) = parse_rendered(&["--session-id", "", "hi"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(err, "error: --session-id requires a non-empty session id\n");

        let (parsed, _, err) = parse_rendered(&["--permission-mode", "", "hi"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(
            err,
            "error: --permission-mode requires a non-empty preset name\n"
        );
    }

    #[test]
    fn add_dir_requires_an_absolute_path() {
        let (parsed, _, err) = parse_rendered(&["--add-dir", "relative", "hi"], false);
        assert_eq!(parsed, HeadlessParse::Exit { code: 1 });
        assert_eq!(
            err,
            "error: --add-dir requires an absolute directory path in the execution environment\n"
        );
    }

    #[test]
    fn a_negative_number_is_a_task_word() {
        let (parsed, _, _) = parse_rendered(&["-1"], false);
        assert!(matches!(
            parsed,
            HeadlessParse::Run(HeadlessInvocation {
                task: Some(ref task),
                ..
            }) if task == "-1"
        ));
    }

    #[test]
    fn json_requested_skips_option_operands() {
        assert!(!json_requested(&[
            "--session-id".to_owned(),
            "--json".to_owned()
        ]));
        assert!(!json_requested(&["--".to_owned(), "--json".to_owned()]));
        assert!(json_requested(&["--json".to_owned()]));
    }
}
