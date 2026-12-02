//! The human `/plan` command surface.
//!
//! Port of the `/plan` child in `@deepseek-ai/dsh-plan-mode/src/index.ts`. The
//! command child activates only when a commands service is composed; the oracle
//! headless/JSON-RPC adapters do not consume `ctx.commands`, and the Rust port has
//! no command registry yet, so this module is the complete grammar, mode change,
//! steer message, and result text a command host can register.

use crate::service::PlanMode;
use crate::types::{PlanModeError, SetOutcome};
use dsh_session::SessionHandle;
use serde_json::{Value, json};

/// Registered command name.
pub const PLAN_COMMAND_NAME: &str = "plan";
/// Registered command description.
pub const PLAN_COMMAND_DESCRIPTION: &str = "Enter or leave plan mode";
/// Registered input hint.
pub const PLAN_COMMAND_INPUT_HINT: &str = "[off|message]";
/// Whether the command declares attachment support.
pub const PLAN_COMMAND_ATTACHMENTS: bool = true;
/// Direct result text after a committed entry.
pub const ENTERED_TEXT: &str = "Plan mode on. Use /plan off to leave.";
/// Direct result text while an entry waits for the next step.
pub const ENTERING_TEXT: &str =
    "Entering plan mode (applies from the next step). Use /plan off to leave.";
/// Direct result text after a committed exit.
pub const LEFT_TEXT: &str = "Plan mode off.";
/// Direct result text while an exit waits for the next step.
pub const LEAVING_TEXT: &str = "Leaving plan mode (applies from the next step).";
/// Direct result text when a pending entry was cancelled.
pub const ENTRY_CANCELLED_TEXT: &str = "Plan mode entry cancelled.";
/// Direct result text when plan mode is already inactive.
pub const ALREADY_INACTIVE_TEXT: &str = "Plan mode is already inactive.";
/// Direct error text when `/plan off` carries attachments.
pub const OFF_ATTACHMENTS_TEXT: &str = "Attachments cannot accompany /plan off.";

/// One command invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanCommandInvocation {
    /// Raw text after `/plan`.
    pub raw_input: String,
    /// Admitted composer attachment blocks in selection order.
    pub attachments: Vec<Value>,
}

/// One user message the command steers as the next step's ordinary input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanSteerMessage {
    /// Message identity.
    pub id: String,
    /// Ordered content blocks: attachments first, then the trimmed text block.
    pub content: Vec<Value>,
    /// Message source (`{"kind":"user"}`).
    pub source: Value,
}

impl PlanSteerMessage {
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
pub struct PlanCommandResult {
    /// `true` for `kind: success`.
    pub success: bool,
    /// Direct UI text; never enters model history.
    pub text: String,
    /// Message the adapter steers through the agent, when the input carried one.
    pub steer: Option<PlanSteerMessage>,
}

impl PlanCommandResult {
    fn success(text: impl Into<String>) -> Self {
        Self {
            success: true,
            text: text.into(),
            steer: None,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            success: false,
            text: text.into(),
            steer: None,
        }
    }
}

/// Execute one parsed `/plan` input through the service that owns persistence.
pub fn execute_plan_command(
    mode: &PlanMode,
    session: &SessionHandle,
    invocation: &PlanCommandInvocation,
) -> Result<PlanCommandResult, PlanModeError> {
    let message = invocation.raw_input.trim();
    if message == "off" {
        if !invocation.attachments.is_empty() {
            return Ok(PlanCommandResult::error(OFF_ATTACHMENTS_TEXT));
        }
        return Ok(match mode.set(session, false)? {
            SetOutcome::Committed => PlanCommandResult::success(LEFT_TEXT),
            SetOutcome::Queued => PlanCommandResult::success(LEAVING_TEXT),
            SetOutcome::Cancelled => PlanCommandResult::success(ENTRY_CANCELLED_TEXT),
            SetOutcome::Noop => {
                if mode.logged_active(session) {
                    // Repeat the queued wording while an exit still awaits the
                    // next accepted pre-step; only a truly inactive session
                    // reads idempotent.
                    PlanCommandResult::success(LEAVING_TEXT)
                } else {
                    PlanCommandResult::success(ALREADY_INACTIVE_TEXT)
                }
            }
        });
    }
    let outcome = mode.set(session, true)?;
    let mut content = invocation.attachments.clone();
    if !message.is_empty() {
        content.push(json!({"type": "text", "text": message}));
    }
    let steer = (!content.is_empty()).then(|| PlanSteerMessage {
        id: uuid::Uuid::new_v4().to_string(),
        content,
        source: json!({"kind": "user"}),
    });
    let text = if outcome == SetOutcome::Committed {
        ENTERED_TEXT
    } else {
        ENTERING_TEXT
    };
    let mut result = PlanCommandResult::success(text);
    result.steer = steer;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::PlanModeConfig;
    use crate::test_support::{commit_plan_mode, open_turn, plan_session};
    use std::sync::Arc;

    fn fixture_mode() -> Arc<PlanMode> {
        Arc::new(
            PlanMode::new(PlanModeConfig {
                section: "Test plan mode instructions.".to_owned(),
            })
            .expect("config"),
        )
    }

    fn run(mode: &PlanMode, session: &SessionHandle, suffix: &str) -> PlanCommandResult {
        execute_plan_command(
            mode,
            session,
            &PlanCommandInvocation {
                raw_input: suffix.to_owned(),
                attachments: Vec::new(),
            },
        )
        .expect("command")
    }

    #[test]
    fn declares_the_oracle_command_metadata() {
        assert_eq!(PLAN_COMMAND_NAME, "plan");
        assert_eq!(PLAN_COMMAND_DESCRIPTION, "Enter or leave plan mode");
        assert_eq!(PLAN_COMMAND_INPUT_HINT, "[off|message]");
        let declares_attachments = PLAN_COMMAND_ATTACHMENTS;
        assert!(declares_attachments);
    }

    #[test]
    fn a_bare_plan_enters_plan_mode_between_turns() {
        let mode = fixture_mode();
        let session = plan_session();
        let result = run(&mode, &session, "");
        assert!(result.success);
        assert_eq!(result.text, ENTERED_TEXT);
        assert!(result.steer.is_none());
        assert!(mode.logged_active(&session));
        assert_eq!(mode.get(&session).pending, None);
    }

    #[test]
    fn a_message_enters_and_steers_one_user_message() {
        let mode = fixture_mode();
        let session = plan_session();
        open_turn(&session, 0);
        let result = run(&mode, &session, "  sketch the refactor first  ");
        assert!(result.success);
        assert_eq!(result.text, ENTERING_TEXT);
        let steer = result.steer.expect("steer");
        assert_eq!(steer.source, json!({"kind": "user"}));
        assert_eq!(
            steer.content,
            vec![json!({"type": "text", "text": "sketch the refactor first"})]
        );
        assert_eq!(mode.get(&session).pending, Some(true));

        let mode = fixture_mode();
        let session = plan_session();
        open_turn(&session, 0);
        let result = run(&mode, &session, "");
        assert!(result.steer.is_none());
        assert_eq!(result.text, ENTERING_TEXT);
    }

    #[test]
    fn attachment_only_input_steers_only_the_attachments() {
        let mode = fixture_mode();
        let session = plan_session();
        open_turn(&session, 0);
        let result = execute_plan_command(
            &mode,
            &session,
            &PlanCommandInvocation {
                raw_input: String::new(),
                attachments: vec![json!({"type": "image", "mediaType": "image/png"})],
            },
        )
        .expect("command");
        let steer = result.steer.expect("steer");
        assert_eq!(steer.content.len(), 1);
        assert_eq!(steer.content[0]["type"], "image");
        assert_eq!(result.text, ENTERING_TEXT);
    }

    #[test]
    fn off_leaves_plan_mode() {
        let mode = fixture_mode();
        let session = plan_session();
        commit_plan_mode(&session, true, 0);
        let result = run(&mode, &session, " off ");
        assert!(result.success);
        assert_eq!(result.text, LEFT_TEXT);
        assert!(!mode.logged_active(&session));
    }

    #[test]
    fn off_cancels_a_pending_entry() {
        let mode = fixture_mode();
        let session = plan_session();
        open_turn(&session, 0);
        run(&mode, &session, "");
        let result = run(&mode, &session, "off");
        assert!(result.success);
        assert_eq!(result.text, ENTRY_CANCELLED_TEXT);
        assert!(
            session
                .snapshot()
                .events
                .iter()
                .all(|event| event.event_type != "plan/mode")
        );
    }

    #[test]
    fn off_repeats_the_queued_wording_while_an_exit_awaits() {
        let mode = fixture_mode();
        let session = plan_session();
        commit_plan_mode(&session, true, 0);
        open_turn(&session, 1);
        assert_eq!(run(&mode, &session, "off").text, LEAVING_TEXT);
        // A second `off` is a no-op but the exit is still pending.
        let result = run(&mode, &session, "off");
        assert!(result.success);
        assert_eq!(result.text, LEAVING_TEXT);
    }

    #[test]
    fn off_when_inactive_reads_idempotent() {
        let mode = fixture_mode();
        let session = plan_session();
        let result = run(&mode, &session, "off");
        assert!(result.success);
        assert_eq!(result.text, ALREADY_INACTIVE_TEXT);
    }

    #[test]
    fn off_with_attachments_is_rejected_before_any_mode_change() {
        let mode = fixture_mode();
        let session = plan_session();
        commit_plan_mode(&session, true, 0);
        let result = execute_plan_command(
            &mode,
            &session,
            &PlanCommandInvocation {
                raw_input: "off".to_owned(),
                attachments: vec![json!({"type": "image"})],
            },
        )
        .expect("command");
        assert_eq!(
            result,
            PlanCommandResult::error("Attachments cannot accompany /plan off.")
        );
        assert!(mode.logged_active(&session));
    }

    #[test]
    fn only_the_exact_argument_off_is_a_control() {
        let mode = fixture_mode();
        let session = plan_session();
        open_turn(&session, 0);
        let result = run(&mode, &session, "OFF");
        assert!(result.success);
        assert_eq!(result.text, ENTERING_TEXT);
        let steer = result.steer.expect("steer");
        assert_eq!(steer.content, vec![json!({"type": "text", "text": "OFF"})]);
        assert_eq!(mode.get(&session).pending, Some(true));
    }
}
