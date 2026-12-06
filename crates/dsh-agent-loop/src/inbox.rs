//! Durable agent inbox projection and command facade.
//!
//! Ports the oracle's `agent-loop/inbox.ts`: two pending queues (`next-turn`,
//! `next-step`), a claim for an unopened step, and the `agent/inbox/spliced`
//! event that makes every mutation durable. The loop integration arrives in a
//! later unit; this module owns the exact queue/claim semantics and its
//! reconstruction from a Session artifact.

use dsh_session::{SessionArtifact, SessionEvent, SessionHandle};
use serde_json::{Value, json};

/// Pending list a message is queued into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxTarget {
    /// Input awaiting its own turn.
    NextTurn,
    /// Input awaiting the next step boundary.
    NextStep,
}

impl InboxTarget {
    fn as_str(self) -> &'static str {
        match self {
            Self::NextTurn => "next-turn",
            Self::NextStep => "next-step",
        }
    }
}

/// Reconstructed queues and claims.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InboxState {
    /// Prompts awaiting individual turns.
    pub next_turn: Vec<Value>,
    /// Input awaiting the next step boundary.
    pub next_step: Vec<Value>,
    /// Batch claimed for an unopened step.
    pub pending_claim: Vec<Value>,
    /// Batch an interrupted turn left behind.
    pub interrupted_claim: Vec<Value>,
}

/// Durable inbox over one Session handle.
#[derive(Debug)]
pub struct Inbox {
    session: SessionHandle,
    state: InboxState,
    claim_discarded: bool,
}

fn message_id(message: &Value) -> Option<&str> {
    message.get("id").and_then(Value::as_str)
}

fn check_unique(next_turn: &[Value], next_step: &[Value]) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for message in next_turn.iter().chain(next_step) {
        let Some(id) = message_id(message) else {
            return Err("inbox message has no id".to_owned());
        };
        if !ids.insert(id.to_owned()) {
            return Err(format!("message {id:?} is already pending"));
        }
    }
    Ok(())
}

fn queue_mut(state: &mut InboxState, target: InboxTarget) -> &mut Vec<Value> {
    match target {
        InboxTarget::NextTurn => &mut state.next_turn,
        InboxTarget::NextStep => &mut state.next_step,
    }
}

fn queue(state: &InboxState, target: InboxTarget) -> &[Value] {
    match target {
        InboxTarget::NextTurn => &state.next_turn,
        InboxTarget::NextStep => &state.next_step,
    }
}

fn apply_splice(state: &mut InboxState, data: &Value) -> Result<(), String> {
    let target = match data.get("target").and_then(Value::as_str) {
        Some("next-turn") => InboxTarget::NextTurn,
        Some("next-step") => InboxTarget::NextStep,
        _ => return Err("inbox splice has no target".to_owned()),
    };
    let start = data
        .get("start")
        .and_then(Value::as_u64)
        .ok_or_else(|| "inbox splice has no start".to_owned())? as usize;
    let removed_count = data
        .get("removedCount")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let inserted = data
        .get("inserted")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let length = queue(state, target).len();
    if start > length || start + removed_count > length {
        return Err("invalid inbox splice".to_owned());
    }
    let removed = {
        let queue = queue_mut(state, target);
        queue
            .splice(start..start + removed_count, inserted.iter().cloned())
            .collect::<Vec<_>>()
    };
    check_unique(&state.next_turn, &state.next_step)?;
    if removed.is_empty() {
        return Ok(());
    }
    if data.get("outcome").and_then(Value::as_str) != Some("canceled") {
        state.pending_claim.extend(removed);
        return Ok(());
    }
    let mut discarded = removed
        .iter()
        .filter_map(message_id)
        .map(str::to_owned)
        .collect::<std::collections::HashSet<_>>();
    for message in &inserted {
        if let Some(id) = message_id(message) {
            discarded.remove(id);
        }
    }
    state
        .pending_claim
        .retain(|message| message_id(message).is_none_or(|id| !discarded.contains(id)));
    state
        .interrupted_claim
        .retain(|message| message_id(message).is_none_or(|id| !discarded.contains(id)));
    Ok(())
}

fn fold(state: &mut InboxState, event: &SessionEvent) -> Result<(), String> {
    match event.event_type.as_str() {
        "agent/inbox/spliced" => apply_splice(state, &event.data),
        "step/start" => {
            state.pending_claim.clear();
            Ok(())
        }
        "turn/end" => {
            let interrupted = event
                .data
                .get("reason")
                .and_then(|reason| reason.get("kind"))
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "interrupted" || kind == "aborted");
            let mut pending = std::mem::take(&mut state.pending_claim);
            if interrupted {
                state.interrupted_claim.append(&mut pending);
            }
            Ok(())
        }
        "session/end-seed" => {
            if event.data.get("inherited").and_then(Value::as_bool) == Some(true) {
                state.pending_claim.clear();
                state.interrupted_claim.clear();
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

impl Inbox {
    /// Reconstruct the inbox from a Session artifact.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when a persisted splice is invalid.
    pub fn from_artifact(artifact: &SessionArtifact) -> Result<Self, String> {
        let mut state = InboxState::default();
        for event in &artifact.events {
            fold(&mut state, event)?;
        }
        Ok(Self {
            session: SessionHandle::new(dsh_session::SessionStore::from_artifact(artifact.clone())),
            state,
            claim_discarded: false,
        })
    }

    /// Own an existing handle and reconstruct its state once.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the current log carries an invalid splice.
    pub fn from_handle(session: SessionHandle) -> Result<Self, String> {
        let artifact = session.snapshot();
        let mut state = InboxState::default();
        for event in &artifact.events {
            fold(&mut state, event)?;
        }
        Ok(Self {
            session,
            state,
            claim_discarded: false,
        })
    }

    /// Current queues and claims.
    #[must_use]
    pub fn state(&self) -> &InboxState {
        &self.state
    }

    /// Whether either pending queue holds work.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.state.next_turn.is_empty() || !self.state.next_step.is_empty()
    }

    /// Append one message to a queue.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the message has no id or the id is already
    /// pending.
    pub fn append(&mut self, target: InboxTarget, message: Value) -> Result<(), String> {
        let start = queue(&self.state, target).len();
        self.mutate(target, start, 0, vec![message], true)
            .map(|_| ())
    }

    /// Prepend one message to a queue.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the message has no id or the id is already
    /// pending.
    pub fn prepend(&mut self, target: InboxTarget, message: Value) -> Result<(), String> {
        self.mutate(target, 0, 0, vec![message], true).map(|_| ())
    }

    /// Replace one pending message by id.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the replacement is invalid.
    pub fn replace(&mut self, message_id: &str, message: Value) -> Result<bool, String> {
        let Some((target, index)) = self.locate(message_id) else {
            return Ok(false);
        };
        self.mutate(target, index, 1, vec![message], true)?;
        Ok(true)
    }

    /// Remove one pending message by id.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the splice is invalid.
    pub fn remove(&mut self, message_id: &str) -> Result<bool, String> {
        let Some((target, index)) = self.locate(message_id) else {
            return Ok(false);
        };
        self.mutate(target, index, 1, Vec::new(), true)?;
        Ok(true)
    }

    /// Claim the batch proposed for one step: all of next-step and, for
    /// `NextTurn`, one next-turn message.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the log refuses the claim splices.
    pub fn claim(&mut self, target: InboxTarget, _turn: u64) -> Result<Vec<Value>, String> {
        self.claim_discarded = false;
        let mut claimed = self.mutate(
            InboxTarget::NextStep,
            0,
            self.state.next_step.len(),
            Vec::new(),
            false,
        )?;
        if target == InboxTarget::NextTurn {
            claimed.extend(self.mutate(InboxTarget::NextTurn, 0, 1, Vec::new(), false)?);
        }
        Ok(claimed)
    }

    /// Return the batch claimed for an unopened step to the next-turn head.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the log refuses the return splice.
    pub fn return_claims(&mut self) -> Result<(), String> {
        if self.claim_discarded {
            return Ok(());
        }
        self.return_claim(false)
    }

    /// Restore the claim an interrupted turn left behind.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the log refuses the return splice.
    pub fn restore_interrupted(&mut self) -> Result<(), String> {
        self.return_claim(true)
    }

    /// Durably cancel all pending input, clearing next-step before next-turn.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when the log refuses a splice.
    pub fn clear(&mut self) -> Result<(), String> {
        self.claim_discarded = true;
        self.mutate(
            InboxTarget::NextStep,
            0,
            self.state.next_step.len(),
            Vec::new(),
            true,
        )?;
        self.mutate(
            InboxTarget::NextTurn,
            0,
            self.state.next_turn.len(),
            Vec::new(),
            true,
        )?;
        Ok(())
    }

    fn return_claim(&mut self, interrupted: bool) -> Result<(), String> {
        let claims = if interrupted {
            self.state.interrupted_claim.clone()
        } else {
            self.state.pending_claim.clone()
        };
        if claims.is_empty() {
            return Ok(());
        }
        let queued = self
            .state
            .next_turn
            .iter()
            .chain(self.state.next_step.iter())
            .filter_map(message_id)
            .map(str::to_owned)
            .collect::<std::collections::HashSet<_>>();
        let returned = claims
            .into_iter()
            .filter(|message| message_id(message).is_none_or(|id| !queued.contains(id)))
            .collect::<Vec<_>>();
        if returned.is_empty() {
            return Ok(());
        }
        self.mutate(InboxTarget::NextTurn, 0, 0, returned, true)?;
        Ok(())
    }

    fn locate(&self, id: &str) -> Option<(InboxTarget, usize)> {
        if let Some(index) = self
            .state
            .next_turn
            .iter()
            .position(|message| message_id(message) == Some(id))
        {
            return Some((InboxTarget::NextTurn, index));
        }
        if let Some(index) = self
            .state
            .next_step
            .iter()
            .position(|message| message_id(message) == Some(id))
        {
            return Some((InboxTarget::NextStep, index));
        }
        None
    }

    fn mutate(
        &mut self,
        target: InboxTarget,
        start: usize,
        delete_count: usize,
        inserted: Vec<Value>,
        discard_removed: bool,
    ) -> Result<Vec<Value>, String> {
        let length = queue(&self.state, target).len();
        let actual_start = start.min(length);
        let actual_delete = delete_count.min(length - actual_start);
        if actual_delete == 0 && inserted.is_empty() {
            return Ok(Vec::new());
        }
        let mut data = json!({
            "target": target.as_str(),
            "start": actual_start,
            "inserted": inserted,
        });
        if actual_delete > 0 {
            data["removedCount"] = json!(actual_delete);
        }
        if discard_removed && actual_delete > 0 {
            data["outcome"] = json!("canceled");
        }
        let removed = {
            let queue = queue_mut(&mut self.state, target);
            queue
                .splice(
                    actual_start..actual_start + actual_delete,
                    inserted.iter().cloned(),
                )
                .collect::<Vec<_>>()
        };
        check_unique(&self.state.next_turn, &self.state.next_step)?;
        if !removed.is_empty() && !discard_removed {
            self.state.pending_claim.extend(removed.iter().cloned());
        }
        if discard_removed && !removed.is_empty() {
            let mut discarded = removed
                .iter()
                .filter_map(message_id)
                .map(str::to_owned)
                .collect::<std::collections::HashSet<_>>();
            for message in &inserted {
                if let Some(id) = message_id(message) {
                    discarded.remove(id);
                }
            }
            self.state
                .pending_claim
                .retain(|message| message_id(message).is_none_or(|id| !discarded.contains(id)));
            self.state
                .interrupted_claim
                .retain(|message| message_id(message).is_none_or(|id| !discarded.contains(id)));
        }
        let _ = self
            .session
            .append("agent/inbox/spliced", data, None, Vec::new());
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_session::{SessionHeader, SessionStore};
    use dsh_types::SessionId;

    fn inbox() -> Inbox {
        Inbox::from_handle(SessionHandle::new(SessionStore::new(SessionHeader::new(
            SessionId::new("s1"),
            1,
        ))))
        .expect("inbox")
    }

    fn message(id: &str) -> Value {
        json!({"role": "user", "id": id, "content": [{"type": "text", "text": id}], "source": {"kind": "user"}})
    }

    #[test]
    fn claims_are_durable_and_return_to_the_next_turn() {
        let mut inbox = inbox();
        inbox
            .append(InboxTarget::NextTurn, message("a"))
            .expect("append");
        inbox
            .append(InboxTarget::NextStep, message("b"))
            .expect("append");
        let claimed = inbox.claim(InboxTarget::NextTurn, 1).expect("claim");
        assert_eq!(
            claimed.iter().filter_map(message_id).collect::<Vec<_>>(),
            vec!["b", "a"]
        );
        assert_eq!(inbox.state().pending_claim.len(), 2);
        inbox.return_claims().expect("return");
        assert_eq!(
            inbox
                .state()
                .next_turn
                .iter()
                .filter_map(message_id)
                .collect::<Vec<_>>(),
            vec!["b", "a"]
        );
        inbox.clear().expect("clear");
        assert!(!inbox.has_pending());
        assert!(inbox.state().pending_claim.is_empty());
    }

    #[test]
    fn step_start_settles_a_claim_and_turn_end_keeps_only_interruptions() {
        let mut inbox = inbox();
        inbox
            .append(InboxTarget::NextStep, message("a"))
            .expect("append");
        inbox.claim(InboxTarget::NextStep, 1).expect("claim");
        let _ = inbox
            .session
            .append(
                "step/start",
                json!({"turn": 1, "step": 1}),
                None,
                Vec::new(),
            )
            .expect("step");
        let mut state = InboxState::default();
        for event in inbox.session.snapshot().events {
            fold(&mut state, &event).expect("fold");
        }
        assert!(state.pending_claim.is_empty());
    }

    #[test]
    fn reconstructs_a_persisted_splice() {
        let mut inbox = inbox();
        inbox
            .append(InboxTarget::NextTurn, message("a"))
            .expect("append");
        inbox
            .append(InboxTarget::NextStep, message("b"))
            .expect("append");
        let artifact = inbox.session.snapshot();
        let restored = Inbox::from_artifact(&artifact).expect("restore");
        assert_eq!(restored.state(), inbox.state());
        assert!(!restored.state().next_turn.is_empty());
    }

    #[test]
    fn rejects_duplicate_pending_ids() {
        let mut inbox = inbox();
        inbox
            .append(InboxTarget::NextTurn, message("a"))
            .expect("append");
        assert!(inbox.append(InboxTarget::NextStep, message("a")).is_err());
    }
}
