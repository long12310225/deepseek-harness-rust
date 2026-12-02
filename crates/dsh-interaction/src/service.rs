//! The question/answer service: request validation, the answerer seam, and the
//! timed foreground wait.
//!
//! Port of the validation and dispatch half of
//! `@deepseek-ai/dsh-user-questions/src/index.ts`. The oracle dispatches a Cordis
//! waterfall (`user-questions/request`) whose listeners are UI presenters, and
//! fails closed with `NO_PROVIDER` when none accepts. A Rust host implements
//! [`QuestionChannel`] instead; without one this service fails closed with the
//! same diagnostic, exactly like `dsh_plan::PlanReviewer`.
//!
//! The interactive answerer is the only shipped consumer that can answer; the
//! oracle never prompts a human itself, and neither does this service.

use crate::types::{
    Answer, Caller, QuestionError, QuestionFailure, QuestionRequest, WaitKey, codes,
    validate_intents,
};
use async_trait::async_trait;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Largest foreground wait the oracle accepts, in milliseconds.
pub const MAX_TIMEOUT_MS: i64 = 2_147_483_647;

/// The seam a host's human-answer presenter implements.
///
/// The oracle's waterfall listener receives the request and returns the answer,
/// calls `next()` to delegate, or rejects with a coded failure. A Rust host
/// composes one terminal channel; a channel that returns
/// [`QuestionFailure::Failed`] is contained and reported as `PROVIDER_ERROR`, and
/// a channel that returns a coded failure keeps that code.
#[async_trait]
pub trait QuestionChannel: Send + Sync {
    /// Present one request and wait for the human's answer.
    ///
    /// Returning [`QuestionFailure::Aborted`] when `request.signal` fired mirrors
    /// the oracle's `ASK_ABORTED`; an answerer may also abandon its own wait.
    async fn ask(&self, request: QuestionRequest) -> Result<Answer, QuestionFailure>;
}

/// The result of one timed request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimedAnswer {
    /// The submitted answer batch.
    Answer(Answer),
    /// The foreground wait expired before an answer batch arrived.
    ///
    /// The question stays answerable; this is not a skipped answer.
    Pending {
        /// Tool call whose unanswered questions remain pending.
        call_id: String,
    },
}

impl TimedAnswer {
    /// Whether the foreground wait expired.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }
}

/// One in-flight foreground wait, keyed the way the oracle keys its map: by the
/// calling agent and the tool call.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WaitClaim {
    /// Calling session identity; empty for an agentless request.
    caller: String,
    /// Tool call identity.
    call_id: String,
}

impl WaitClaim {
    fn of(request: &QuestionRequest, call_id: &str) -> Self {
        Self {
            caller: request
                .caller
                .as_ref()
                .map(|caller| caller.session_id.clone())
                .unwrap_or_default(),
            call_id: call_id.to_owned(),
        }
    }
}

/// Why the first settlement of a timed wait arrived.
enum FirstSettlement {
    /// The calling turn's cancellation lifetime ended.
    Cancelled,
    /// The foreground deadline expired.
    Deadline,
    /// The answerer settled first.
    Answered(Result<Answer, QuestionError>),
}

/// The question/answer service.
///
/// Shares one answerer channel and one registry of foreground waits. Every
/// method is cancellation-aware; no lock is held across an `await`.
pub struct QuestionService {
    channel: Option<Arc<dyn QuestionChannel>>,
    waits: Mutex<HashSet<WaitClaim>>,
}

impl std::fmt::Debug for QuestionService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("QuestionService")
            .field("connected", &self.channel.is_some())
            .finish()
    }
}

impl Default for QuestionService {
    fn default() -> Self {
        Self::new()
    }
}

impl QuestionService {
    /// Build the service with no answerer: every call fails closed with
    /// `NO_PROVIDER`.
    ///
    /// This is the headless/SDK stance until a host mounts a presenter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            channel: None,
            waits: Mutex::new(HashSet::new()),
        }
    }

    /// Build the service over a host's answerer.
    #[must_use]
    pub fn with_channel(channel: Arc<dyn QuestionChannel>) -> Self {
        Self {
            channel: Some(channel),
            waits: Mutex::new(HashSet::new()),
        }
    }

    /// Whether an answerer is mounted.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.channel.is_some()
    }

    /// Whether one tool call currently owns a foreground wait.
    #[must_use]
    pub fn has_foreground_wait(&self, caller: Option<&Caller>, call_id: &str) -> bool {
        let claim = WaitClaim {
            caller: caller
                .map(|caller| caller.session_id.clone())
                .unwrap_or_default(),
            call_id: call_id.to_owned(),
        };
        self.waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&claim)
    }

    /// Ask the answerer and wait for the human's answer.
    ///
    /// # Errors
    ///
    /// `ASK_ABORTED` when the cancellation lifetime already ended,
    /// `EMPTY_QUESTIONS` for a batch with no questions, `CALLER_NOT_LIVE` or
    /// `DELEGATED_CALLER` for a caller the host cannot use, `BAD_INTENT` for a
    /// presentation intent that contradicts its question, `NO_PROVIDER` without
    /// an answerer, and the answerer's own coded or `PROVIDER_ERROR` failure.
    pub async fn ask(&self, request: QuestionRequest) -> Result<Answer, QuestionError> {
        if request.signal.is_cancelled() {
            return Err(QuestionError::aborted());
        }
        if request.questions.is_empty() {
            return Err(QuestionError::new(
                codes::EMPTY_QUESTIONS,
                crate::types::EMPTY_QUESTIONS_MESSAGE,
            ));
        }
        if let Some(caller) = &request.caller {
            assert_live_root(caller)?;
        }
        validate_intents(&request.questions, request.wait.as_ref())?;
        let Some(channel) = self.channel.clone() else {
            return Err(QuestionError::no_provider());
        };
        let signal = request.signal.clone();
        match channel.ask(request).await {
            Ok(answer) => Ok(answer),
            Err(failure) => Err(map_failure(failure, &signal)),
        }
    }

    /// Ask with a foreground wait that returns [`TimedAnswer::Pending`] at its
    /// deadline instead of failing.
    ///
    /// The deadline settles only the foreground request: it cancels the
    /// foreground lifetime a presenter listens on, abandons the in-flight answer
    /// future, and leaves the calling turn running. The user can still answer
    /// through a late reply.
    ///
    /// # Errors
    ///
    /// `BAD_TIMEOUT` for a wait outside `1..=MAX_TIMEOUT_MS`, `CALLER_NOT_LIVE`
    /// or `DELEGATED_CALLER` for an unusable caller, `DUPLICATE_WAIT` when the
    /// same caller already waits on this call, plus every [`Self::ask`] failure
    /// that is not an expired foreground wait.
    pub async fn ask_timed(
        &self,
        request: QuestionRequest,
        call_id: &str,
        timeout_ms: i64,
    ) -> Result<TimedAnswer, QuestionError> {
        if !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(QuestionError::new(
                codes::BAD_TIMEOUT,
                crate::types::BAD_TIMEOUT_MESSAGE,
            ));
        }
        // The oracle authenticates the caller before it reserves the wait, so a
        // dead caller is reported as such rather than as a duplicate wait.
        if let Some(caller) = &request.caller {
            assert_live_root(caller)?;
        }
        let claim = WaitClaim::of(&request, call_id);
        {
            let mut waits = self
                .waits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !waits.insert(claim.clone()) {
                return Err(QuestionError::new(
                    codes::DUPLICATE_WAIT,
                    crate::types::DUPLICATE_WAIT_MESSAGE,
                ));
            }
        }
        let result = self.run_timed(request, call_id, timeout_ms).await;
        self.waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&claim);
        result
    }

    /// Run one timed wait: the answerer, the deadline, and the calling turn's
    /// cancellation, whichever settles first.
    async fn run_timed(
        &self,
        mut request: QuestionRequest,
        call_id: &str,
        timeout_ms: i64,
    ) -> Result<TimedAnswer, QuestionError> {
        let parent = request.signal.clone();
        // The foreground wait owns a child lifetime so expiring it never aborts
        // the calling turn.
        let foreground = CancellationToken::new();
        request.signal = foreground.clone();
        // A timed call always keys the card by its tool call, and marks the wait
        // as a foreground one unless the row asked for an indefinite wait.
        request.wait = Some(WaitKey {
            call_id: call_id.to_owned(),
            timed: true,
        });
        let pending = || TimedAnswer::Pending {
            call_id: call_id.to_owned(),
        };
        let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms as u64));
        tokio::pin!(deadline);
        let settlement = tokio::select! {
            biased;
            () = parent.cancelled() => FirstSettlement::Cancelled,
            () = &mut deadline => FirstSettlement::Deadline,
            result = self.ask(request) => FirstSettlement::Answered(result),
        };
        match settlement {
            FirstSettlement::Cancelled => Err(QuestionError::aborted()),
            FirstSettlement::Deadline => {
                foreground.cancel();
                Ok(pending())
            }
            FirstSettlement::Answered(Ok(answer)) => Ok(TimedAnswer::Answer(answer)),
            FirstSettlement::Answered(Err(error)) if error.code == codes::ASK_TIMED_OUT => {
                Ok(pending())
            }
            FirstSettlement::Answered(Err(error)) if error.code == codes::NO_PROVIDER => {
                // An unclaimed question keeps waiting for the whole window; the
                // oracle holds it to its deadline rather than failing the call.
                tokio::select! {
                    biased;
                    () = parent.cancelled() => Err(QuestionError::aborted()),
                    () = &mut deadline => {
                        foreground.cancel();
                        Ok(pending())
                    }
                }
            }
            FirstSettlement::Answered(Err(error)) => {
                if foreground.is_cancelled() {
                    Err(QuestionError::aborted())
                } else {
                    Err(error)
                }
            }
        }
    }
}

/// The oracle's exact-live-caller gate.
fn assert_live_root(caller: &Caller) -> Result<(), QuestionError> {
    if !caller.live {
        return Err(QuestionError::new(
            codes::CALLER_NOT_LIVE,
            crate::types::CALLER_NOT_LIVE_MESSAGE,
        ));
    }
    if caller.is_delegated() {
        return Err(QuestionError::new(
            codes::DELEGATED_CALLER,
            crate::types::DELEGATED_CALLER_MESSAGE,
        ));
    }
    Ok(())
}

/// Classify one answerer failure the way the oracle's `ask` catch block does:
/// its own coded error wins, then an aborted cancellation lifetime, then the
/// contained `PROVIDER_ERROR`.
fn map_failure(failure: QuestionFailure, signal: &CancellationToken) -> QuestionError {
    match failure {
        QuestionFailure::Dismissed => QuestionError::cancelled(),
        QuestionFailure::TimedOut => QuestionError::timed_out(),
        QuestionFailure::Aborted => QuestionError::aborted(),
        QuestionFailure::Coded { code, message } => QuestionError::new(code, message),
        QuestionFailure::Failed { message } => {
            if signal.is_cancelled() {
                QuestionError::aborted()
            } else {
                QuestionError::new(
                    codes::PROVIDER_ERROR,
                    message.unwrap_or_else(|| {
                        crate::types::PROVIDER_ERROR_FALLBACK_MESSAGE.to_owned()
                    }),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AnswerItem, Question, QuestionOption};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// One canned answerer whose behaviour the test chooses.
    struct Canned {
        result: Mutex<Option<Result<Answer, QuestionFailure>>>,
        requests: Mutex<Vec<QuestionRequest>>,
        calls: AtomicUsize,
        /// Cancelled just before the canned answer is produced, so a test can
        /// prove which of a coded failure and an abort wins.
        cancel_first: Option<CancellationToken>,
    }

    impl Canned {
        fn answer(answers: Vec<AnswerItem>) -> Arc<Self> {
            Arc::new(Self {
                result: Mutex::new(Some(Ok(Answer::new(answers)))),
                requests: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
                cancel_first: None,
            })
        }

        fn failure(failure: QuestionFailure) -> Arc<Self> {
            Arc::new(Self {
                result: Mutex::new(Some(Err(failure))),
                requests: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
                cancel_first: None,
            })
        }

        fn cancel_then(failure: QuestionFailure, signal: CancellationToken) -> Arc<Self> {
            Arc::new(Self {
                result: Mutex::new(Some(Err(failure))),
                requests: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
                cancel_first: Some(signal),
            })
        }

        fn requests(&self) -> Vec<QuestionRequest> {
            self.requests.lock().expect("requests").clone()
        }
    }

    #[async_trait]
    impl QuestionChannel for Canned {
        async fn ask(&self, request: QuestionRequest) -> Result<Answer, QuestionFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(signal) = &self.cancel_first {
                signal.cancel();
            }
            self.requests.lock().expect("requests").push(request);
            self.result
                .lock()
                .expect("result")
                .take()
                .unwrap_or(Err(QuestionFailure::failed("only one answer")))
        }
    }

    fn question() -> Question {
        Question::new("confirm", "Proceed?").with_options(vec![QuestionOption::new("yes")])
    }

    fn request(questions: Vec<Question>) -> QuestionRequest {
        QuestionRequest::new(questions)
    }

    #[tokio::test]
    async fn delegates_ask_requests_to_the_channel() {
        let channel = Canned::answer(vec![AnswerItem::new("confirm", vec!["yes".to_owned()])]);
        let service = QuestionService::with_channel(channel.clone());
        let questions = vec![question()];
        let answer = service
            .ask(request(questions.clone()))
            .await
            .expect("answer");
        assert_eq!(
            answer,
            Answer::new(vec![AnswerItem::new("confirm", vec!["yes".to_owned()])])
        );
        let seen = channel.requests();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].questions, questions);
        assert!(seen[0].caller.is_none());
        assert!(seen[0].wait.is_none());
    }

    #[tokio::test]
    async fn fails_closed_without_an_answerer() {
        let service = QuestionService::new();
        assert!(!service.is_connected());
        let error = service
            .ask(request(vec![question()]))
            .await
            .expect_err("no channel");
        assert_eq!(error.code, codes::NO_PROVIDER);
        assert_eq!(
            error.message,
            "no user-questions answerer accepted the request"
        );
    }

    #[tokio::test]
    async fn fails_before_the_channel_when_the_signal_already_ended() {
        let channel = Canned::answer(vec![AnswerItem::new(
            "confirm",
            vec!["too late".to_owned()],
        )]);
        let service = QuestionService::with_channel(channel.clone());
        let signal = CancellationToken::new();
        signal.cancel();
        let error = service
            .ask(request(vec![question()]).with_signal(signal))
            .await
            .expect_err("aborted");
        assert_eq!(error.code, codes::ASK_ABORTED);
        assert_eq!(
            error.message,
            "ask_user_question was aborted before the user answered"
        );
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn normalizes_an_in_flight_cancellation_to_ask_aborted() {
        let signal = CancellationToken::new();
        let channel =
            Canned::cancel_then(QuestionFailure::Failed { message: None }, signal.clone());
        let service = QuestionService::with_channel(channel);
        let error = service
            .ask(request(vec![question()]).with_signal(signal))
            .await
            .expect_err("aborted");
        assert_eq!(error.code, codes::ASK_ABORTED);
    }

    #[tokio::test]
    async fn preserves_a_domain_rejection_that_also_aborts_the_signal() {
        let signal = CancellationToken::new();
        let channel = Canned::cancel_then(QuestionFailure::Dismissed, signal.clone());
        let service = QuestionService::with_channel(channel);
        let error = service
            .ask(request(vec![question()]).with_signal(signal))
            .await
            .expect_err("dismissed");
        assert_eq!(error.code, codes::ASK_CANCELLED);
        assert_eq!(error.message, "the user cancelled ask_user_question");
    }

    #[tokio::test]
    async fn classifies_an_uncoded_provider_failure_as_provider_error() {
        let service = QuestionService::with_channel(Canned::failure(QuestionFailure::failed(
            "provider failed",
        )));
        let error = service
            .ask(request(vec![question()]))
            .await
            .expect_err("failed");
        assert_eq!(error.code, codes::PROVIDER_ERROR);
        assert_eq!(error.message, "provider failed");
    }

    #[tokio::test]
    async fn uses_the_fallback_message_for_a_messageless_failure() {
        let service = QuestionService::with_channel(Canned::failure(QuestionFailure::Failed {
            message: None,
        }));
        let error = service
            .ask(request(vec![question()]))
            .await
            .expect_err("failed");
        assert_eq!(error.code, codes::PROVIDER_ERROR);
        assert_eq!(
            error.message,
            "the user-questions answerer failed before the user answered"
        );
    }

    #[tokio::test]
    async fn preserves_a_coded_failure_outside_the_taxonomy() {
        let service = QuestionService::with_channel(Canned::failure(QuestionFailure::coded(
            "PROVIDER_OFFLINE",
            "provider failed",
        )));
        let error = service
            .ask(request(vec![question()]))
            .await
            .expect_err("failed");
        assert_eq!(error.code, "PROVIDER_OFFLINE");
        assert_eq!(error.message, "provider failed");
    }

    #[tokio::test]
    async fn rejects_empty_question_batches_before_the_channel() {
        let channel = Canned::answer(Vec::new());
        let service = QuestionService::with_channel(channel.clone());
        let error = service.ask(request(Vec::new())).await.expect_err("empty");
        assert_eq!(error.code, codes::EMPTY_QUESTIONS);
        assert_eq!(
            error.message,
            "ask_user_question requires at least one question"
        );
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn rejects_a_live_subagent_before_the_channel() {
        let channel = Canned::answer(Vec::new());
        let service = QuestionService::with_channel(channel.clone());
        let error = service
            .ask(
                request(vec![question()])
                    .with_caller(Caller::live("child", Some("subagent".to_owned()))),
            )
            .await
            .expect_err("delegated");
        assert_eq!(error.code, codes::DELEGATED_CALLER);
        assert_eq!(
            error.message,
            "human interaction is unavailable while the calling agent is owned by another live \
             agent; include the unresolved question or decision in the child agent's final result"
        );
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn rejects_a_caller_no_registry_can_attest() {
        let channel = Canned::answer(Vec::new());
        let service = QuestionService::with_channel(channel.clone());
        let error = service
            .ask(request(vec![question()]).with_caller(Caller::unattested("unattested")))
            .await
            .expect_err("unattested");
        assert_eq!(error.code, codes::CALLER_NOT_LIVE);
        assert_eq!(
            error.message,
            "human interaction requires the exact live calling agent when an agent is supplied"
        );
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn reaches_the_channel_for_a_resumed_runtime_root() {
        let channel = Canned::answer(vec![AnswerItem::new("confirm", vec!["yes".to_owned()])]);
        let service = QuestionService::with_channel(channel.clone());
        let answer = service
            .ask(request(vec![question()]).with_caller(Caller::live("resumed-root", None)))
            .await
            .expect("answer");
        assert_eq!(answer.answers[0].selected, vec!["yes"]);
        assert_eq!(
            channel.requests()[0]
                .caller
                .as_ref()
                .expect("caller")
                .session_id,
            "resumed-root"
        );
    }

    #[tokio::test]
    async fn timed_calls_reject_non_positive_waits_before_dispatch() {
        let channel = Canned::answer(Vec::new());
        let service = QuestionService::with_channel(channel.clone());
        for timeout in [0, -1, -2, MAX_TIMEOUT_MS + 1] {
            let error = service
                .ask_timed(request(vec![question()]), "call", timeout)
                .await
                .expect_err("bad timeout");
            assert_eq!(error.code, codes::BAD_TIMEOUT, "{timeout}");
            assert_eq!(error.message, "timeout must fit a positive platform timer");
        }
        assert_eq!(channel.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn timed_calls_reject_a_second_foreground_wait() {
        // A channel that never answers on its own; the wait is released by
        // cancelling the caller.
        struct Holding {
            release: CancellationToken,
        }
        #[async_trait]
        impl QuestionChannel for Holding {
            async fn ask(&self, _request: QuestionRequest) -> Result<Answer, QuestionFailure> {
                self.release.cancelled().await;
                Ok(Answer::new(vec![AnswerItem::new(
                    "confirm",
                    vec!["yes".to_owned()],
                )]))
            }
        }
        let release = CancellationToken::new();
        let service = Arc::new(QuestionService::with_channel(Arc::new(Holding {
            release: release.clone(),
        })));
        let first = {
            let service = Arc::clone(&service);
            let request = request(vec![question()]);
            tokio::spawn(async move { service.ask_timed(request, "call", 5_000).await })
        };
        for _ in 0..100 {
            if service.has_foreground_wait(None, "call") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(service.has_foreground_wait(None, "call"));
        let error = service
            .ask_timed(request(vec![question()]), "call", 5_000)
            .await
            .expect_err("duplicate");
        assert_eq!(error.code, codes::DUPLICATE_WAIT);
        assert_eq!(
            error.message,
            "the question call already has a foreground wait"
        );
        release.cancel();
        let answer = first.await.expect("join").expect("answer");
        assert_eq!(
            answer,
            TimedAnswer::Answer(Answer::new(vec![AnswerItem::new(
                "confirm",
                vec!["yes".to_owned()],
            )]))
        );
        assert!(!service.has_foreground_wait(None, "call"));
    }

    #[tokio::test]
    async fn a_timed_call_returns_the_answer_inside_the_window() {
        let channel = Canned::answer(vec![AnswerItem::new("confirm", vec!["yes".to_owned()])]);
        let service = QuestionService::with_channel(channel.clone());
        let settled = service
            .ask_timed(request(vec![question()]), "ask-timed", 120_000)
            .await
            .expect("answer");
        assert_eq!(
            settled,
            TimedAnswer::Answer(Answer::new(vec![AnswerItem::new(
                "confirm",
                vec!["yes".to_owned()]
            )]))
        );
        let seen = channel.requests();
        let wait = seen[0].wait.as_ref().expect("keyed wait");
        assert_eq!(wait.call_id, "ask-timed");
        assert!(wait.timed);
    }

    #[tokio::test]
    async fn an_unclaimed_timed_question_holds_until_the_deadline() {
        struct Holding;
        #[async_trait]
        impl QuestionChannel for Holding {
            async fn ask(&self, request: QuestionRequest) -> Result<Answer, QuestionFailure> {
                request.signal.cancelled().await;
                Err(QuestionFailure::Aborted)
            }
        }
        let service = QuestionService::with_channel(Arc::new(Holding));
        let settled = service
            .ask_timed(request(vec![question()]), "ask-unclaimed", 10)
            .await
            .expect("pending");
        assert_eq!(
            settled,
            TimedAnswer::Pending {
                call_id: "ask-unclaimed".to_owned()
            }
        );
        assert!(settled.is_pending());
    }

    #[tokio::test]
    async fn a_client_deadline_rejection_becomes_the_pending_result() {
        let service = QuestionService::with_channel(Canned::failure(QuestionFailure::TimedOut));
        let settled = service
            .ask_timed(request(vec![question()]), "ask-timeout", 120_000)
            .await
            .expect("pending");
        assert_eq!(
            settled,
            TimedAnswer::Pending {
                call_id: "ask-timeout".to_owned()
            }
        );
    }

    #[tokio::test]
    async fn a_dismissal_is_never_the_pending_result() {
        let service = QuestionService::with_channel(Canned::failure(QuestionFailure::Dismissed));
        let error = service
            .ask_timed(request(vec![question()]), "ask-cancelled", 120_000)
            .await
            .expect_err("dismissed");
        assert_eq!(error.code, codes::ASK_CANCELLED);
        assert_eq!(error.message, "the user cancelled ask_user_question");
    }

    #[tokio::test]
    async fn a_missing_answerer_holds_to_the_deadline_then_reports_pending() {
        let service = QuestionService::new();
        let settled = service
            .ask_timed(request(vec![question()]), "no-provider", 10)
            .await
            .expect("pending");
        assert_eq!(
            settled,
            TimedAnswer::Pending {
                call_id: "no-provider".to_owned()
            }
        );
    }

    #[tokio::test]
    async fn a_missing_answerer_turns_a_turn_abort_into_ask_aborted() {
        // The answerer reports NO_PROVIDER only after the calling turn's own
        // cancellation, which the oracle gives precedence over the hold.
        struct NoProviderAfterAbort {
            signal: CancellationToken,
        }
        #[async_trait]
        impl QuestionChannel for NoProviderAfterAbort {
            async fn ask(&self, _request: QuestionRequest) -> Result<Answer, QuestionFailure> {
                self.signal.cancel();
                Err(QuestionFailure::Coded {
                    code: codes::NO_PROVIDER.to_owned(),
                    message: crate::types::NO_PROVIDER_MESSAGE.to_owned(),
                })
            }
        }
        let signal = CancellationToken::new();
        let service = QuestionService::with_channel(Arc::new(NoProviderAfterAbort {
            signal: signal.clone(),
        }));
        let error = service
            .ask_timed(
                request(vec![question()]).with_signal(signal),
                "aborted",
                5_000,
            )
            .await
            .expect_err("aborted");
        assert_eq!(error.code, codes::ASK_ABORTED);
        assert_eq!(
            error.message,
            "ask_user_question was aborted before the user answered"
        );
    }

    #[tokio::test]
    async fn an_already_aborted_timed_request_fails_with_ask_aborted() {
        let service =
            QuestionService::with_channel(Canned::answer(vec![AnswerItem::new("confirm", vec![])]));
        let signal = CancellationToken::new();
        signal.cancel();
        let error = service
            .ask_timed(
                request(vec![question()]).with_signal(signal),
                "aborted",
                5_000,
            )
            .await
            .expect_err("aborted");
        assert_eq!(error.code, codes::ASK_ABORTED);
    }
}
