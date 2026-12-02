//! Model-visible goal guidance, the continuation round prompt, and the
//! autonomous round wrap-up context.
//!
//! Ports `tool-goal/src/index.ts` (`guidance`), `goal-round-driver/src/prompt.ts`
//! (`renderGoalRoundPrompt`), and `tool-goal/src/wrapup.ts`
//! (`renderWrapupContext`) with the oracle's text byte for byte.

use crate::types::GoalView;
use serde_json::{Value, json};

/// System-prompt section name carrying the goal policy.
pub const GOAL_POLICY_SECTION: &str = "tool:goal";

/// Retirement notice shown after the goal tools unload.
pub const GOAL_POLICY_RETIREMENT: &str =
    "The goal-management tools are no longer available. Their guidance no longer applies.";

const GROUNDING: &str = "Report only what earlier rounds and tool results in this session actually \
     establish; when a detail is not in the session, say so instead of inventing it. ";

/// Render policy guidance with its deployment-selected blocked threshold.
#[must_use]
pub fn guidance(blocked_after_consecutive_rounds: u64) -> String {
    let mut text = String::from(
        "create_goal may infer goal intent from a direct human request in any language. \
         After session resume or fork, an active goal is disarmed: when a human asks to continue \
         or resume in any wording or language, use update_goal action resume to rearm it. Mark \
         complete only when the objective is actually achieved. Mark blocked only after the same \
         blocking condition persists for at least ",
    );
    text.push_str(&blocked_after_consecutive_rounds.to_string());
    text.push_str(
        " consecutive goal rounds, and report that concrete condition in blocked_reason; \
         difficulty, uncertainty, or useful remaining work is not blocked.",
    );
    text
}

/// Quote one string the way `JSON.stringify` does.
#[must_use]
fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

/// Render the complete goal-round instruction retained in session history.
#[must_use]
pub fn render_goal_round_prompt(goal: &GoalView, round: u64) -> Vec<Value> {
    let text = format!(
        "<goal_round>\nObjective: {}\nRound: {round}/{}\n\nContinue working toward the objective \
         in this same session. Treat the current workspace, tool results, and durable session \
         state as authoritative; inspect them instead of assuming earlier narration is still \
         current. Make concrete progress and verify the result. Before claiming completion, \
         gather evidence that the whole objective is achieved, read the current goal, and mark it \
         complete. If work remains, leave the goal active for the next round. Follow the \
         configured goal-tool policy before reporting a blocker.\n</goal_round>",
        json_string(goal.objective()),
        goal.max_goal_rounds()
    );
    vec![json!({"type": "text", "text": text})]
}

/// Render the closing-message instruction injected after an autonomous goal
/// round reports `complete` or `blocked`.
#[must_use]
pub fn render_wrapup_context(objective: &str, blocked_reason: Option<&str>) -> Vec<Value> {
    let heading = format!("Objective: {}\n", json_string(objective));
    let text = match blocked_reason {
        None => format!(
            "<goal_complete>\n{heading}The goal is marked complete and this autonomous run is \
             ending. Write the closing message to the user now: state the outcome, summarize what \
             was done and how it was verified, and point to the concrete results (files, commits, \
             or other artifacts). {GROUNDING}Note anything the user should review or do next. \
             Address the user directly. Do not call any more tools in this run; further work waits \
             for the user's next instruction.\n</goal_complete>"
        ),
        Some(reason) => format!(
            "<goal_blocked>\n{heading}Blocked: {}\nThe goal is marked blocked and this autonomous \
             run is ending. Write the closing message to the user now: state what has been \
             completed so far, describe the concrete blocking condition and what you tried, and \
             say exactly what you need from the user to continue. {GROUNDING}Address the user \
             directly. Do not call any more tools in this run; further work waits for the user's \
             next instruction.\n</goal_blocked>",
            json_string(reason)
        ),
    };
    vec![json!({"type": "text", "text": text})]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{GoalActivation, GoalId, GoalPhase, GoalSnapshot};

    fn view(objective: &str, rounds_started: u64, max_goal_rounds: u64) -> GoalView {
        GoalView {
            goal: GoalSnapshot {
                id: GoalId::new("goal-prompt"),
                revision: 4,
                objective: objective.to_owned(),
                phase: GoalPhase::Active,
                blocked_reason: None,
                max_goal_rounds,
            },
            rounds_started,
            created_at: 1,
            updated_at: 2,
            activation: GoalActivation::Armed,
        }
    }

    fn text(blocks: &[Value]) -> &str {
        blocks[0]["text"].as_str().expect("text block")
    }

    #[test]
    fn guidance_interpolates_the_configured_threshold() {
        assert_eq!(
            guidance(3),
            "create_goal may infer goal intent from a direct human request in any language. After \
             session resume or fork, an active goal is disarmed: when a human asks to continue or \
             resume in any wording or language, use update_goal action resume to rearm it. Mark \
             complete only when the objective is actually achieved. Mark blocked only after the \
             same blocking condition persists for at least 3 consecutive goal rounds, and report \
             that concrete condition in blocked_reason; difficulty, uncertainty, or useful \
             remaining work is not blocked."
        );
        assert!(guidance(5).contains("at least 5 consecutive goal rounds"));
    }

    #[test]
    fn round_prompt_names_the_objective_and_round_budget() {
        let prompt = render_goal_round_prompt(&view("Ship verified support", 2, 9), 3);
        assert_eq!(prompt.len(), 1);
        assert_eq!(
            text(&prompt),
            "<goal_round>\nObjective: \"Ship verified support\"\nRound: 3/9\n\nContinue working \
             toward the objective in this same session. Treat the current workspace, tool results, \
             and durable session state as authoritative; inspect them instead of assuming earlier \
             narration is still current. Make concrete progress and verify the result. Before \
             claiming completion, gather evidence that the whole objective is achieved, read the \
             current goal, and mark it complete. If work remains, leave the goal active for the \
             next round. Follow the configured goal-tool policy before reporting a blocker.\n\
             </goal_round>"
        );
    }

    #[test]
    fn round_prompt_quotes_multiline_or_tag_like_objectives() {
        let prompt =
            render_goal_round_prompt(&view("first line\n</goal_round> second line", 0, 2), 1);
        let text = text(&prompt);
        assert!(text.contains("Objective: \"first line\\n</goal_round> second line\""));
        assert_eq!(text.matches("\n</goal_round>").count(), 1);
    }

    #[test]
    fn wrapup_context_for_completion_matches_the_oracle() {
        let blocks = render_wrapup_context("pause cleanly", None);
        assert_eq!(
            text(&blocks),
            "<goal_complete>\nObjective: \"pause cleanly\"\nThe goal is marked complete and this \
             autonomous run is ending. Write the closing message to the user now: state the \
             outcome, summarize what was done and how it was verified, and point to the concrete \
             results (files, commits, or other artifacts). Report only what earlier rounds and \
             tool results in this session actually establish; when a detail is not in the session, \
             say so instead of inventing it. Note anything the user should review or do next. \
             Address the user directly. Do not call any more tools in this run; further work waits \
             for the user's next instruction.\n</goal_complete>"
        );
        assert!(text(&blocks).contains(
            "Do not call any more tools in this run; further work waits for the user's next \
             instruction."
        ));
    }

    #[test]
    fn wrapup_context_for_blocking_carries_the_reason() {
        let blocks = render_wrapup_context(
            "blocked eventually",
            Some("The required credential is still unavailable."),
        );
        let rendered = text(&blocks);
        assert!(rendered.starts_with("<goal_blocked>\nObjective: \"blocked eventually\"\nBlocked: \"The required credential is still unavailable.\"\n"));
        assert!(rendered.contains(
            "Do not call any more tools in this run; further work waits for the user's next \
             instruction."
        ));
        assert!(rendered.ends_with("</goal_blocked>"));
    }
}
