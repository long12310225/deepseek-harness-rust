//! The browser answerer for the `ask_user_question` tool.
//!
//! The Rust `QuestionService` reaches a human through a [`QuestionChannel`].
//! This channel keeps each pending timed request keyed by its tool call; the
//! Web client answers through `userQuestions/answer`, and the projection built
//! from the Session log renders the card.

use dsh_interaction::{
    Answer, Question, QuestionChannel, QuestionFailure, QuestionRequest, answer_batch_problem,
};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug)]
struct Pending {
    session_id: String,
    questions: Vec<Question>,
    sender: tokio::sync::oneshot::Sender<Answer>,
}

/// Pending questions the browser can answer.
#[derive(Debug, Default)]
pub struct BrowserQuestionChannel {
    pending: Mutex<HashMap<String, Pending>>,
}

impl BrowserQuestionChannel {
    /// Build an empty channel.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Deliver one browser answer; `Ok(false)` means no call was waiting.
    ///
    /// # Errors
    ///
    /// The answer names another Session, or the batch does not name every
    /// question exactly once.
    pub fn answer(&self, session_id: &str, call_id: &str, answer: Answer) -> Result<bool, String> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = pending.get(call_id) else {
            return Ok(false);
        };
        if !entry.session_id.is_empty() && !session_id.is_empty() && entry.session_id != session_id
        {
            return Err("the answer names a different Session".to_owned());
        }
        if let Some(error) = answer_batch_problem(call_id, &entry.questions, &answer) {
            return Err(error.message);
        }
        let entry = pending.remove(call_id).expect("checked above");
        let _ = entry.sender.send(answer);
        Ok(true)
    }

    /// How many questions currently wait for the browser.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

#[async_trait::async_trait]
impl QuestionChannel for BrowserQuestionChannel {
    async fn ask(&self, request: QuestionRequest) -> Result<Answer, QuestionFailure> {
        let Some(wait) = request.wait.as_ref() else {
            return Err(QuestionFailure::failed(
                "the question request has no tool call key",
            ));
        };
        let call_id = wait.call_id.clone();
        let session_id = request
            .caller
            .as_ref()
            .map(|caller| caller.session_id.clone())
            .unwrap_or_default();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.contains_key(&call_id) {
                return Err(QuestionFailure::coded(
                    "DUPLICATE_WAIT",
                    "the tool call already waits for a question answer",
                ));
            }
            pending.insert(
                call_id.clone(),
                Pending {
                    session_id,
                    questions: request.questions,
                    sender,
                },
            );
        }
        let signal = request.signal.clone();
        tokio::select! {
            answer = receiver => answer.map_err(|_| QuestionFailure::Aborted),
            _ = signal.cancelled() => {
                self.pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&call_id);
                Err(QuestionFailure::Aborted)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_interaction::{AnswerItem, Caller, QuestionOption, WaitKey};
    use std::sync::Arc;

    fn question(id: &str) -> Question {
        Question::new(id, "Pick one")
            .with_options(vec![QuestionOption::new("A"), QuestionOption::new("B")])
    }

    fn request(signal: tokio_util::sync::CancellationToken) -> QuestionRequest {
        QuestionRequest {
            questions: vec![question("what")],
            caller: Some(Caller::live("session-1", None)),
            signal,
            wait: Some(WaitKey {
                call_id: "call-1".to_owned(),
                timed: false,
            }),
        }
    }

    #[tokio::test]
    async fn a_browser_answer_settles_the_waiting_request() {
        let channel = Arc::new(BrowserQuestionChannel::new());
        let waiting = {
            let channel = Arc::clone(&channel);
            tokio::spawn(async move {
                channel
                    .ask(request(tokio_util::sync::CancellationToken::new()))
                    .await
            })
        };
        while channel.pending_count() == 0 {
            tokio::task::yield_now().await;
        }
        let accepted = channel
            .answer(
                "session-1",
                "call-1",
                Answer::new(vec![AnswerItem::new("what", vec!["A".to_owned()])]),
            )
            .expect("accepted");
        assert!(accepted);
        let answer = waiting.await.expect("join").expect("answer");
        assert_eq!(answer.answers[0].selected, vec!["A".to_owned()]);
    }

    #[tokio::test]
    async fn a_batch_must_name_every_question() {
        let channel = Arc::new(BrowserQuestionChannel::new());
        let signal = tokio_util::sync::CancellationToken::new();
        let waiting = {
            let channel = Arc::clone(&channel);
            let signal = signal.clone();
            tokio::spawn(async move { channel.ask(request(signal)).await })
        };
        while channel.pending_count() == 0 {
            tokio::task::yield_now().await;
        }
        let error = channel
            .answer(
                "session-1",
                "call-1",
                Answer::new(vec![AnswerItem::new("other", vec!["A".to_owned()])]),
            )
            .expect_err("batch");
        assert!(error.contains("must name"));
        signal.cancel();
        let _ = waiting.await;
    }

    #[tokio::test]
    async fn an_answer_for_a_settled_call_is_refused() {
        let channel = BrowserQuestionChannel::new();
        assert!(
            !channel
                .answer(
                    "session-1",
                    "missing",
                    Answer::new(vec![AnswerItem::new("what", Vec::new())]),
                )
                .expect("no pending")
        );
    }
}
