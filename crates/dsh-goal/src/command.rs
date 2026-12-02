//! The human-facing `/goal` command surface.
//!
//! Port of `@deepseek-ai/dsh-command-goal`. Commands and their direct output
//! stay in the UI command plane and never enter model requests; the durable
//! mutation still lands as a `goal/change` session event. The oracle registers
//! this producer on `ctx.commands`, which the headless and JSON-RPC adapters do
//! not consume; the Rust port has no command registry yet, so this module is the
//! complete grammar, status rendering, and execution contract a future command
//! host can register.

use crate::service::GoalDomain;
use crate::types::{GoalError, GoalErrorCode, GoalPhase, GoalRef, GoalView};
use dsh_session::SessionHandle;
use serde_json::{Value, json};

/// Registered command name.
pub const COMMAND_NAME: &str = "goal";
/// Registered command description.
pub const COMMAND_DESCRIPTION: &str = "Set or view the goal for a long-running task";
/// Registered input hint.
pub const COMMAND_INPUT_HINT: &str = "[<objective>|clear|edit <objective>|pause|resume]";
/// Whether the command declares attachment support.
pub const COMMAND_ATTACHMENTS: bool = true;
/// Fixed text submitted after admitted attachment blocks.
pub const ATTACHMENT_OBJECTIVE_TEXT: &str = "Reference attachments for the goal objective.";

/// Direct usage line shared by every missing-state result.
pub const USAGE: &str = "Usage: /goal [<objective>|clear|edit <objective>|pause|resume]";

/// One parsed `/goal` input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalCommand {
    /// Bare `/goal`: show status.
    Show,
    /// Create a goal with this objective.
    Create(String),
    /// Replace the current objective.
    Edit(String),
    /// `edit` with no replacement.
    InvalidEdit,
    /// Pause the current goal.
    Pause,
    /// Resume the current goal.
    Resume,
    /// Clear the current goal.
    Clear,
}

/// Parse only the grammar owned by `/goal`; arbitrary other input is an objective.
#[must_use]
pub fn parse_goal_command(raw_input: &str) -> GoalCommand {
    let input = raw_input.trim();
    if input.is_empty() {
        return GoalCommand::Show;
    }
    let control = input.to_lowercase();
    match control.as_str() {
        "clear" => return GoalCommand::Clear,
        "pause" => return GoalCommand::Pause,
        "resume" => return GoalCommand::Resume,
        "edit" => return GoalCommand::InvalidEdit,
        _ => {}
    }
    let lower = input.to_lowercase();
    if lower.starts_with("edit") && input.chars().nth(4).is_some_and(char::is_whitespace) {
        return GoalCommand::Edit(input.get(4..).unwrap_or_default().trim().to_owned());
    }
    GoalCommand::Create(input.to_owned())
}

/// Human label for one durable goal phase.
#[must_use]
pub fn phase_label(phase: GoalPhase) -> &'static str {
    phase.as_str()
}

/// Commands that are meaningful from one exact live state.
#[must_use]
pub fn command_hint(goal: &GoalView) -> &'static str {
    match (goal.phase(), goal.activation) {
        (GoalPhase::Active, crate::types::GoalActivation::Armed) => {
            "/goal edit <objective>, /goal pause, /goal clear"
        }
        (GoalPhase::Active, crate::types::GoalActivation::Disarmed) => {
            "/goal edit <objective>, /goal resume, /goal clear"
        }
        (GoalPhase::Paused, _) | (GoalPhase::Blocked, _) => {
            "/goal edit <objective>, /goal resume, /goal clear"
        }
        (GoalPhase::Complete, _) => "/goal <objective>, /goal clear",
    }
}

/// Render direct UI output without exposing compare-and-set internals.
#[must_use]
pub fn render_goal_status(title: &str, goal: &GoalView) -> String {
    let mut lines = vec![
        title.to_owned(),
        format!("Status: {}", phase_label(goal.phase())),
    ];
    if let Some(reason) = goal.blocked_reason() {
        lines.push(format!("Blocker: {}: {}", reason.code, reason.message));
    }
    lines.push(format!("Objective: {}", goal.objective()));
    lines.push(format!(
        "Rounds: {}/{}",
        goal.rounds_started,
        goal.max_goal_rounds()
    ));
    lines.push(format!("Activation: {}", goal.activation.as_str()));
    lines.push(String::new());
    lines.push(format!("Commands: {}", command_hint(goal)));
    lines.join("\n")
}

/// One user message a successful objective command wants queued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FollowupMessage {
    /// Message identity.
    pub id: String,
    /// Ordered content blocks: attachments first, then the fixed text block.
    pub content: Vec<Value>,
    /// Message source (`{"kind":"user"}`).
    pub source: Value,
}

impl FollowupMessage {
    /// Encode the message as a session `user/message` payload.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "role": "user",
            "id": self.id,
            "content": self.content,
            "source": self.source,
        })
    }
}

/// One direct command result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalCommandResult {
    /// `true` for `kind: success`.
    pub success: bool,
    /// Direct UI text; never enters model history.
    pub text: String,
    /// Optional user followup the adapter queues after an objective command.
    pub followup: Option<FollowupMessage>,
}

impl GoalCommandResult {
    fn success(text: impl Into<String>) -> Self {
        Self {
            success: true,
            text: text.into(),
            followup: None,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            success: false,
            text: text.into(),
            followup: None,
        }
    }
}

/// One command invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GoalCommandInvocation {
    /// Raw text after `/goal`.
    pub raw_input: String,
    /// Admitted composer attachment blocks in selection order.
    pub attachments: Vec<Value>,
}

fn goal_ref(goal: &GoalView) -> GoalRef {
    goal.goal_ref()
}

fn missing_goal(action: &str) -> GoalCommandResult {
    GoalCommandResult::error(format!(
        "No goal is currently set; /goal {action} requires one. {USAGE}"
    ))
}

fn followup(attachments: &[Value]) -> Option<FollowupMessage> {
    if attachments.is_empty() {
        return None;
    }
    let mut content = attachments.to_vec();
    content.push(json!({"type": "text", "text": ATTACHMENT_OBJECTIVE_TEXT}));
    Some(FollowupMessage {
        id: uuid::Uuid::new_v4().to_string(),
        content,
        source: json!({"kind": "user"}),
    })
}

/// Execute one parsed human command through the domain that owns persistence.
pub fn execute_goal_command(
    domain: &GoalDomain,
    session: &SessionHandle,
    invocation: &GoalCommandInvocation,
) -> Result<GoalCommandResult, GoalError> {
    let command = parse_goal_command(&invocation.raw_input);
    let objective_command = matches!(command, GoalCommand::Create(_) | GoalCommand::Edit(_));
    if !invocation.attachments.is_empty() && !objective_command {
        return Ok(GoalCommandResult::error(
            "Attachments only accompany a goal objective: /goal <objective> or /goal edit \
             <objective>.",
        ));
    }
    let current = domain.get(session)?;
    match command {
        GoalCommand::Show => Ok(match current {
            None => GoalCommandResult::success(format!("No goal is currently set.\n{USAGE}")),
            Some(goal) => GoalCommandResult::success(render_goal_status("Goal", &goal)),
        }),
        GoalCommand::InvalidEdit => Ok(GoalCommandResult::error(format!(
            "Goal editing requires a replacement objective.\n{USAGE}"
        ))),
        GoalCommand::Create(objective) => {
            if let Some(current) = current
                .as_ref()
                .filter(|current| current.phase() != GoalPhase::Complete)
            {
                return Ok(GoalCommandResult::error(format!(
                    "A goal is already {}. Use /goal edit <objective> to change it or /goal \
                     clear before replacing it.",
                    phase_label(current.phase())
                )));
            }
            let created = domain.create(
                session,
                crate::types::CreateGoalRequest {
                    objective,
                    max_goal_rounds: None,
                },
            )?;
            let mut result =
                GoalCommandResult::success(render_goal_status("Goal created", &created));
            result.followup = followup(&invocation.attachments);
            Ok(result)
        }
        GoalCommand::Edit(objective) => {
            let Some(current) = current else {
                return Ok(missing_goal("edit"));
            };
            if current.phase() == GoalPhase::Complete {
                let replaced = domain.create(
                    session,
                    crate::types::CreateGoalRequest {
                        objective,
                        max_goal_rounds: None,
                    },
                )?;
                let mut result =
                    GoalCommandResult::success(render_goal_status("Goal created", &replaced));
                result.followup = followup(&invocation.attachments);
                return Ok(result);
            }
            let edited = domain.edit(
                session,
                &goal_ref(&current),
                crate::types::EditGoalRequest {
                    objective: Some(objective),
                    max_goal_rounds: None,
                },
            )?;
            let mut result =
                GoalCommandResult::success(render_goal_status("Goal updated", &edited));
            result.followup = followup(&invocation.attachments);
            Ok(result)
        }
        GoalCommand::Pause => {
            let Some(current) = current else {
                return Ok(missing_goal("pause"));
            };
            let paused = domain.pause(session, &goal_ref(&current))?;
            Ok(GoalCommandResult::success(render_goal_status(
                "Goal paused",
                &paused,
            )))
        }
        GoalCommand::Resume => {
            let Some(current) = current else {
                return Ok(missing_goal("resume"));
            };
            let resumed = domain.resume(session, &goal_ref(&current))?;
            Ok(GoalCommandResult::success(render_goal_status(
                "Goal resumed",
                &resumed,
            )))
        }
        GoalCommand::Clear => {
            let Some(current) = current else {
                return Ok(GoalCommandResult::success("No goal to clear."));
            };
            domain.clear(session, &goal_ref(&current))?;
            Ok(GoalCommandResult::success("Goal cleared."))
        }
    }
}

/// Convert one expected domain rejection into the oracle's direct command error.
///
/// `GOAL_STATE_CORRUPT` and unexpected failures are not command-shape problems
/// and propagate so an adapter reports a command failure.
#[must_use]
pub fn command_error_for(error: &GoalError) -> Option<GoalCommandResult> {
    if error.code == GoalErrorCode::StateCorrupt {
        return None;
    }
    Some(GoalCommandResult::error(
        "The goal command is not valid for the current state. Run /goal to view available \
         commands.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::FixedClock;
    use crate::test_support::{append_human_message, goal_session, open_turn};
    use serde_json::json;
    use std::sync::Arc;

    struct Bench {
        domain: GoalDomain,
        session: SessionHandle,
    }

    fn bench() -> Bench {
        let domain = GoalDomain::new().with_clock(Arc::new(FixedClock::new(100)));
        let session = goal_session();
        open_turn(&session, 0);
        append_human_message(&session, "m0");
        Bench { domain, session }
    }

    fn run(bench: &Bench, suffix: &str) -> GoalCommandResult {
        let invocation = GoalCommandInvocation {
            raw_input: suffix.to_owned(),
            attachments: Vec::new(),
        };
        match execute_goal_command(&bench.domain, &bench.session, &invocation) {
            Ok(result) => result,
            Err(error) => {
                command_error_for(&error).unwrap_or_else(|| panic!("unexpected: {error}"))
            }
        }
    }

    #[test]
    fn declares_the_oracle_command_metadata() {
        assert_eq!(COMMAND_NAME, "goal");
        assert_eq!(
            COMMAND_DESCRIPTION,
            "Set or view the goal for a long-running task"
        );
        assert_eq!(
            COMMAND_INPUT_HINT,
            "[<objective>|clear|edit <objective>|pause|resume]"
        );
        let declares_attachments = COMMAND_ATTACHMENTS;
        assert!(declares_attachments);
        assert_eq!(
            USAGE,
            "Usage: /goal [<objective>|clear|edit <objective>|pause|resume]"
        );
    }

    #[test]
    fn parses_only_exact_control_words() {
        assert_eq!(parse_goal_command(""), GoalCommand::Show);
        assert_eq!(parse_goal_command("clear"), GoalCommand::Clear);
        assert_eq!(parse_goal_command("CLEAR"), GoalCommand::Clear);
        assert_eq!(parse_goal_command("pause"), GoalCommand::Pause);
        assert_eq!(parse_goal_command("resume"), GoalCommand::Resume);
        assert_eq!(parse_goal_command("edit"), GoalCommand::InvalidEdit);
        assert_eq!(
            parse_goal_command(" EDIT\n  second  "),
            GoalCommand::Edit("second".to_owned())
        );
        assert_eq!(
            parse_goal_command(" pause after verification"),
            GoalCommand::Create("pause after verification".to_owned())
        );
        assert_eq!(
            parse_goal_command("paused"),
            GoalCommand::Create("paused".to_owned())
        );
    }

    #[test]
    fn shows_an_empty_status_without_mutating_the_session() {
        let bench = bench();
        assert_eq!(
            run(&bench, ""),
            GoalCommandResult::success(
                "No goal is currently set.\nUsage: /goal [<objective>|clear|edit \
                 <objective>|pause|resume]"
            )
        );
        assert!(
            bench
                .session
                .snapshot()
                .events
                .iter()
                .all(|event| event.event_type != "goal/change")
        );
    }

    #[test]
    fn creates_a_trimmed_objective_and_refuses_silent_replacement() {
        let bench = bench();
        let created = run(&bench, "\n  finish the release  ");
        assert!(created.success);
        assert!(created.text.contains("Goal created\nStatus: active"));
        assert!(created.text.contains("Objective: finish the release"));
        assert!(created.text.contains("Rounds: 0/256"));
        assert!(created.text.contains("Activation: armed"));
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .objective(),
            "finish the release"
        );
        let count = bench
            .session
            .snapshot()
            .events
            .iter()
            .filter(|event| event.event_type == "goal/change")
            .count();
        assert_eq!(count, 1);
        assert_eq!(
            run(&bench, " replacement"),
            GoalCommandResult::error(
                "A goal is already active. Use /goal edit <objective> to change it or /goal \
                 clear before replacing it."
            )
        );
        assert_eq!(
            bench
                .session
                .snapshot()
                .events
                .iter()
                .filter(|event| event.event_type == "goal/change")
                .count(),
            count
        );
    }

    #[test]
    fn edits_inline_and_starts_a_new_goal_after_completion() {
        let bench = bench();
        let invalid = run(&bench, " edit");
        assert!(!invalid.success);
        assert!(invalid.text.contains("requires a replacement objective"));
        let missing = run(&bench, " edit replacement");
        assert!(!missing.success);
        assert!(missing.text.contains("/goal edit requires one"));

        let first = run(&bench, " first");
        assert!(first.success);
        let before = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        let updated = run(&bench, " EDIT\n  second  ");
        assert!(updated.success);
        assert!(updated.text.contains("Goal updated"));
        let current = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        assert_eq!(current.id(), before.id());
        assert_eq!(current.objective(), "second");
        assert_eq!(current.revision(), 2);
        bench
            .domain
            .complete(&bench.session, &current.goal_ref())
            .expect("complete");
        let replacement = run(&bench, " edit third");
        assert!(replacement.success);
        assert!(replacement.text.contains("Goal created"));
        let current = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        assert_eq!(current.objective(), "third");
        assert_eq!(current.revision(), 1);
        assert_ne!(current.id(), before.id());
    }

    #[test]
    fn returns_direct_missing_state_results() {
        let bench = bench();
        assert_eq!(
            run(&bench, " pause"),
            GoalCommandResult::error(
                "No goal is currently set; /goal pause requires one. Usage: /goal \
                 [<objective>|clear|edit <objective>|pause|resume]"
            )
        );
        assert_eq!(
            run(&bench, " resume"),
            GoalCommandResult::error(
                "No goal is currently set; /goal resume requires one. Usage: /goal \
                 [<objective>|clear|edit <objective>|pause|resume]"
            )
        );
        assert_eq!(
            run(&bench, " clear"),
            GoalCommandResult::success("No goal to clear.")
        );
    }

    #[test]
    fn pauses_resumes_and_converts_domain_rejections() {
        let bench = bench();
        run(&bench, " work");
        assert_eq!(
            run(&bench, " RESUME"),
            GoalCommandResult::error(
                "The goal command is not valid for the current state. Run /goal to view \
                 available commands."
            )
        );
        let paused = run(&bench, " PAUSE");
        assert!(paused.success);
        assert!(paused.text.contains("Goal paused"));
        assert_eq!(
            bench
                .domain
                .get(&bench.session)
                .expect("get")
                .expect("goal")
                .phase(),
            GoalPhase::Paused
        );
        let resumed = run(&bench, " resume");
        assert!(resumed.success);
        assert!(resumed.text.contains("Goal resumed"));
        assert_eq!(
            run(&bench, " clear"),
            GoalCommandResult::success("Goal cleared.")
        );
        assert_eq!(bench.domain.get(&bench.session).expect("get"), None);
    }

    #[test]
    fn renders_every_durable_phase_and_distinguishes_disarmed_active() {
        let bench = bench();
        bench
            .domain
            .create(
                &bench.session,
                crate::types::CreateGoalRequest {
                    objective: "state matrix".to_owned(),
                    max_goal_rounds: Some(1),
                },
            )
            .expect("create");
        let _ = bench.domain.disarm(&bench.session);
        let shown = run(&bench, "");
        assert!(shown.text.contains(
            "Status: active\nObjective: state matrix\nRounds: 0/1\nActivation: disarmed"
        ));
        assert!(shown.text.contains("/goal resume"));

        let current = bench
            .domain
            .get(&bench.session)
            .expect("get")
            .expect("goal");
        let resumed = bench
            .domain
            .resume(&bench.session, &current.goal_ref())
            .expect("resume");
        let paused = bench
            .domain
            .pause(&bench.session, &resumed.goal_ref())
            .expect("pause");
        assert!(run(&bench, "").text.contains("Status: paused"));
        let resumed = bench
            .domain
            .resume(&bench.session, &paused.goal_ref())
            .expect("resume");
        let blocked = bench
            .domain
            .block(
                &bench.session,
                &resumed.goal_ref(),
                "upstream-unavailable",
                "Provider unavailable",
            )
            .expect("block");
        let shown = run(&bench, "");
        assert!(shown.text.contains("Status: blocked"));
        assert!(
            shown
                .text
                .contains("Blocker: upstream-unavailable: Provider unavailable")
        );
        let resumed = bench
            .domain
            .resume(&bench.session, &blocked.goal_ref())
            .expect("resume");
        bench
            .domain
            .complete(&bench.session, &resumed.goal_ref())
            .expect("complete");
        let shown = run(&bench, "");
        assert!(shown.text.contains("Status: complete"));
        assert!(
            shown
                .text
                .contains("Commands: /goal <objective>, /goal clear")
        );
    }

    #[test]
    fn reports_corrupt_state_instead_of_the_generic_command_error() {
        let bench = bench();
        bench
            .session
            .append(
                "goal/change",
                json!({"kind": "goal/change", "version": 1, "operation": "create"}),
                None,
                Vec::new(),
            )
            .expect("malformed");
        let error = execute_goal_command(
            &bench.domain,
            &bench.session,
            &GoalCommandInvocation::default(),
        )
        .expect_err("corrupt");
        assert_eq!(error.code, GoalErrorCode::StateCorrupt);
        assert!(command_error_for(&error).is_none());
    }

    #[test]
    fn submits_one_followup_for_an_objective_command() {
        let bench = bench();
        let invocation = GoalCommandInvocation {
            raw_input: " rebuild the cathedral".to_owned(),
            attachments: vec![
                json!({"type": "image", "mediaType": "image/png", "data": "AAAA"}),
                json!({"type": "file", "attachmentId": "notes"}),
            ],
        };
        let result =
            execute_goal_command(&bench.domain, &bench.session, &invocation).expect("create");
        assert!(result.success);
        let message = result.followup.expect("followup");
        assert_eq!(message.source, json!({"kind": "user"}));
        assert_eq!(
            message
                .content
                .iter()
                .map(|block| block["type"].as_str().unwrap_or_default())
                .collect::<Vec<_>>(),
            vec!["image", "file", "text"]
        );
        assert_eq!(
            message.content.last().expect("text"),
            &json!({"type": "text", "text": "Reference attachments for the goal objective."})
        );
        assert_eq!(message.to_value()["role"], "user");
    }

    #[test]
    fn rejects_attachments_on_sub_commands_without_mutating() {
        let bench = bench();
        let invocation = GoalCommandInvocation {
            raw_input: " pause".to_owned(),
            attachments: vec![json!({"type": "image"})],
        };
        let result =
            execute_goal_command(&bench.domain, &bench.session, &invocation).expect("error");
        assert_eq!(
            result,
            GoalCommandResult::error(
                "Attachments only accompany a goal objective: /goal <objective> or /goal edit \
                 <objective>."
            )
        );
        assert_eq!(bench.domain.get(&bench.session).expect("get"), None);
    }
}
