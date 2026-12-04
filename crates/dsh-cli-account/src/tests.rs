use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccountState {
    Unchecked,
    SignedOut,
    SignedIn,
}

#[derive(Clone)]
enum Behavior {
    Check,
    Connect,
    FailAfterRun,
    FailNoCommand,
    Offer(Vec<String>),
    StageWait,
}

struct ScriptedExecutor {
    responses: Mutex<VecDeque<Result<CliCommandResult, CliAccountError>>>,
    disposed: AtomicBool,
    delay_ms: u64,
}

impl ScriptedExecutor {
    fn new(delay_ms: u64) -> Self {
        Self {
            responses: Mutex::new(VecDeque::new()),
            disposed: AtomicBool::new(false),
            delay_ms,
        }
    }

    fn reply(&self, result: CliCommandResult) {
        self.responses.lock().unwrap().push_back(Ok(result));
    }

    fn fail(&self, error: CliAccountError) {
        self.responses.lock().unwrap().push_back(Err(error));
    }
}

#[async_trait]
impl CliCommandExecutor for ScriptedExecutor {
    async fn run(
        &self,
        _args: &[String],
        signal: &CancellationToken,
        _options: CliRunOptions,
    ) -> Result<CliCommandResult, CliAccountError> {
        if self.delay_ms > 0 {
            tokio::select! {
                _ = signal.cancelled() => return Err(CliAccountError::cancelled("fixture")),
                _ = sleep(Duration::from_millis(self.delay_ms)) => {}
            }
        }
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(CliCommandResult {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
    }

    async fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
    }

    fn command_line(&self, args: &[String]) -> String {
        format!("fixture {}", args.join(" "))
    }
}

struct TestPerform {
    behavior: Mutex<Behavior>,
    offers: Mutex<Vec<bool>>,
    late_offers: Mutex<Vec<bool>>,
}

impl TestPerform {
    fn new(behavior: Behavior) -> Self {
        Self {
            behavior: Mutex::new(behavior),
            offers: Mutex::new(Vec::new()),
            late_offers: Mutex::new(Vec::new()),
        }
    }

    async fn check(
        &self,
        control: &CliOperationControl<AccountState>,
        signal: &CancellationToken,
    ) -> Result<(), ()> {
        let result = control
            .run(
                "status",
                &["status".to_owned()],
                signal,
                CliRunOptions::default(),
            )
            .await
            .map_err(|_| ())?;
        if result.exit_code != Some(0) {
            return Err(());
        }
        control.publish(if result.stdout.trim() == "in" {
            AccountState::SignedIn
        } else {
            AccountState::SignedOut
        });
        Ok(())
    }
}

#[async_trait]
impl CliAccountPerform<AccountState> for TestPerform {
    async fn perform(
        &self,
        _kind: &str,
        control: &CliOperationControl<AccountState>,
        signal: &CancellationToken,
    ) -> Result<(), ()> {
        let behavior = self.behavior.lock().unwrap().clone();
        match behavior {
            Behavior::Check => self.check(control, signal).await,
            Behavior::Connect => {
                control.stage("authorizing").map_err(|_| ())?;
                let result = control
                    .run(
                        "login",
                        &["login".to_owned()],
                        signal,
                        CliRunOptions {
                            awaits_user: true,
                            on_line: None,
                        },
                    )
                    .await
                    .map_err(|_| ())?;
                if result.exit_code != Some(0) {
                    return Err(());
                }
                control.stage("checking").map_err(|_| ())?;
                self.check(control, signal).await
            }
            Behavior::FailAfterRun => {
                let _ = control.stage("authorizing");
                let _ = control
                    .run(
                        "login",
                        &["login".to_owned()],
                        signal,
                        CliRunOptions::default(),
                    )
                    .await;
                Err(())
            }
            Behavior::FailNoCommand => Err(()),
            Behavior::Offer(urls) => {
                control.stage("authorizing").map_err(|_| ())?;
                for url in urls {
                    let accepted = control.offer(&url);
                    self.offers.lock().unwrap().push(accepted);
                }
                Ok(())
            }
            Behavior::StageWait => {
                control.stage("authorizing").map_err(|_| ())?;
                signal.cancelled().await;
                let late = control.offer("https://example.com/late");
                self.late_offers.lock().unwrap().push(late);
                Ok(())
            }
        }
    }
}

fn make_runtime(
    perform: Arc<TestPerform>,
    executor: Arc<ScriptedExecutor>,
) -> (CliAccountRuntime<AccountState>, Arc<Mutex<Vec<String>>>) {
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&warnings);
    let runtime = CliAccountRuntime::new(CliAccountRuntimeConfig {
        name: "fixture".to_owned(),
        account: AccountState::Unchecked,
        check: "check".to_owned(),
        cancellable: vec!["authorizing".to_owned()],
        authorization_hosts: vec!["example.com".to_owned()],
        perform,
        executor,
        warn: Arc::new(move |message| sink.lock().unwrap().push(message)),
    });
    (runtime, warnings)
}

async fn wait_for(
    runtime: &CliAccountRuntime<AccountState>,
    predicate: impl Fn(&CliAccountView<AccountState>) -> bool,
) -> CliAccountView<AccountState> {
    for _ in 0..300 {
        let view = runtime.snapshot();
        if predicate(&view) {
            return view;
        }
        sleep(Duration::from_millis(5)).await;
    }
    panic!("operation did not settle: {:?}", runtime.snapshot());
}

#[tokio::test]
async fn checks_publishes_the_account_and_reports_success() {
    let perform = Arc::new(TestPerform::new(Behavior::Check));
    let executor = Arc::new(ScriptedExecutor::new(0));
    executor.reply(CliCommandResult {
        exit_code: Some(0),
        stdout: "in\n".to_owned(),
        stderr: String::new(),
    });
    let (runtime, warnings) = make_runtime(Arc::clone(&perform), executor);
    let id = runtime.start("check").expect("start");
    let active = runtime.snapshot();
    assert_eq!(active.account, AccountState::Unchecked);
    assert_eq!(
        active
            .operation
            .as_ref()
            .map(|operation| operation.phase.as_str()),
        Some("checking")
    );
    let settled = wait_for(&runtime, |view| view.result.is_some()).await;
    assert_eq!(settled.account, AccountState::SignedIn);
    assert_eq!(
        settled.result,
        Some(CliOperationResult {
            id,
            kind: "check".to_owned(),
            outcome: CliOperationOutcome::Succeeded,
            failure: None,
        })
    );
    assert!(warnings.lock().unwrap().is_empty());
}

#[tokio::test]
async fn connect_runs_login_then_a_check() {
    let perform = Arc::new(TestPerform::new(Behavior::Connect));
    let executor = Arc::new(ScriptedExecutor::new(0));
    executor.reply(CliCommandResult {
        exit_code: Some(0),
        stdout: String::new(),
        stderr: String::new(),
    });
    executor.reply(CliCommandResult {
        exit_code: Some(0),
        stdout: "in".to_owned(),
        stderr: String::new(),
    });
    let (account, _) = make_runtime(perform, executor);
    account.start("connect").expect("start");
    let settled = wait_for(&account, |view| view.result.is_some()).await;
    assert_eq!(settled.account, AccountState::SignedIn);
    assert_eq!(
        settled.result.as_ref().map(|result| result.outcome),
        Some(CliOperationOutcome::Succeeded)
    );
}

#[tokio::test]
async fn publishes_and_notifies_observers_until_the_disposer_runs() {
    let perform = Arc::new(TestPerform::new(Behavior::Check));
    let executor = Arc::new(ScriptedExecutor::new(0));
    executor.reply(CliCommandResult {
        exit_code: Some(0),
        stdout: "in".to_owned(),
        stderr: String::new(),
    });
    let (account, _) = make_runtime(perform, executor);
    let changes = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&changes);
    let snapshot_runtime = account.clone();
    let stop = account.observe(move || seen.lock().unwrap().push(snapshot_runtime.snapshot()));
    account.publish(AccountState::SignedOut);
    assert_eq!(
        changes.lock().unwrap().last().map(|view| view.account),
        Some(AccountState::SignedOut)
    );
    let id = account.start("check").expect("start");
    wait_for(&account, |view| view.result.is_some()).await;
    stop();
    let seen_before = changes.lock().unwrap().len();
    account.publish(AccountState::SignedOut);
    assert_eq!(changes.lock().unwrap().len(), seen_before);
    assert_eq!(id.len(), 36);
}

#[tokio::test]
async fn offers_only_trusted_https_links() {
    let perform = Arc::new(TestPerform::new(Behavior::Offer(vec![
        "not a url".to_owned(),
        "http://example.com/a".to_owned(),
        "https://evil.test/a".to_owned(),
        "https://user@example.com/a".to_owned(),
        "https://:pw@example.com/a".to_owned(),
        "https://auth.example.com/device?code=1".to_owned(),
        "https://example.com/second".to_owned(),
    ])));
    let executor = Arc::new(ScriptedExecutor::new(0));
    let (runtime, _) = make_runtime(Arc::clone(&perform), executor);
    runtime.start("connect").expect("start");
    wait_for(&runtime, |view| view.result.is_some()).await;
    assert_eq!(
        *perform.offers.lock().unwrap(),
        vec![false, false, false, false, false, true, true]
    );
}

#[tokio::test]
async fn cancels_only_the_named_operation_in_a_cancellable_phase() {
    let perform = Arc::new(TestPerform::new(Behavior::StageWait));
    let executor = Arc::new(ScriptedExecutor::new(0));
    let (runtime, warnings) = make_runtime(Arc::clone(&perform), executor);
    let id = runtime.start("connect").expect("start");
    wait_for(&runtime, |view| {
        view.operation
            .as_ref()
            .is_some_and(|operation| operation.phase == "authorizing" && operation.cancellable)
    })
    .await;
    runtime.cancel("other").await;
    assert_eq!(
        runtime.snapshot().operation.expect("active").phase,
        "authorizing"
    );
    runtime.cancel(&id).await;
    let settled = runtime.snapshot();
    assert_eq!(
        settled.result.as_ref().map(|result| result.outcome),
        Some(CliOperationOutcome::Cancelled)
    );
    assert_eq!(*perform.late_offers.lock().unwrap(), vec![false]);
    assert!(warnings.lock().unwrap().is_empty());
}

#[tokio::test]
async fn ignores_cancellation_outside_declared_phases() {
    let perform = Arc::new(TestPerform::new(Behavior::Check));
    let executor = Arc::new(ScriptedExecutor::new(40));
    executor.reply(CliCommandResult {
        exit_code: Some(0),
        stdout: "out".to_owned(),
        stderr: String::new(),
    });
    let (runtime, _) = make_runtime(perform, executor);
    let id = runtime.start("check").expect("start");
    runtime.cancel(&id).await;
    assert_eq!(
        runtime.snapshot().operation.expect("active").phase,
        "checking"
    );
    let settled = wait_for(&runtime, |view| view.result.is_some()).await;
    assert_eq!(
        settled.result.as_ref().map(|result| result.outcome),
        Some(CliOperationOutcome::Succeeded)
    );
}

#[tokio::test]
async fn runs_one_operation_at_a_time_and_refreshes_when_idle() {
    let perform = Arc::new(TestPerform::new(Behavior::Check));
    let executor = Arc::new(ScriptedExecutor::new(30));
    executor.reply(CliCommandResult {
        exit_code: Some(0),
        stdout: "out".to_owned(),
        stderr: String::new(),
    });
    executor.reply(CliCommandResult {
        exit_code: Some(0),
        stdout: "in".to_owned(),
        stderr: String::new(),
    });
    let (runtime, _) = make_runtime(perform, executor);
    let id = runtime.start("check").expect("start");
    let busy = runtime.start("connect").expect_err("busy");
    assert_eq!(busy.code, CLI_ACCOUNT_BUSY);
    runtime.refresh();
    wait_for(&runtime, |view| view.result.is_some()).await;
    runtime.refresh();
    wait_for(&runtime, |view| {
        view.result.as_ref().is_some_and(|result| result.id != id)
    })
    .await;
    let settled = wait_for(&runtime, |view| view.result.is_some()).await;
    assert_eq!(settled.account, AccountState::SignedIn);
}

#[tokio::test]
async fn reports_a_failed_operation_by_its_last_command_and_exit_code() {
    let perform = Arc::new(TestPerform::new(Behavior::FailAfterRun));
    let executor = Arc::new(ScriptedExecutor::new(0));
    executor.reply(CliCommandResult {
        exit_code: Some(7),
        stdout: String::new(),
        stderr: "E42 token=secret-token".to_owned(),
    });
    let (runtime, warnings) = make_runtime(perform, executor);
    runtime.start("connect").expect("start");
    let settled = wait_for(&runtime, |view| view.result.is_some()).await;
    let result = settled.result.expect("result");
    assert_eq!(result.outcome, CliOperationOutcome::Failed);
    assert_eq!(
        result.failure,
        Some(CliCommandFailure {
            command: "login".to_owned(),
            exit_code: Some(7),
        })
    );
    let warnings = warnings.lock().unwrap();
    assert!(warnings.iter().any(|warning| warning.contains("login")
        && warning.contains("7")
        && warning.contains("authorizing")));
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.contains("secret-token"))
    );
}

#[tokio::test]
async fn reports_an_attempted_command_with_no_exit_and_a_failure_without_a_command() {
    let perform = Arc::new(TestPerform::new(Behavior::Check));
    let executor = Arc::new(ScriptedExecutor::new(0));
    executor.fail(CliAccountError::new(
        "SPAWN",
        "lookup failed with secret-token",
    ));
    let (runtime, warnings) = make_runtime(Arc::clone(&perform), executor);
    runtime.start("check").expect("start");
    let settled = wait_for(&runtime, |view| view.result.is_some()).await;
    assert_eq!(
        settled.result.expect("result").failure,
        Some(CliCommandFailure {
            command: "status".to_owned(),
            exit_code: None,
        })
    );
    assert!(
        !warnings
            .lock()
            .unwrap()
            .iter()
            .any(|warning| warning.contains("secret-token"))
    );

    let perform = Arc::new(TestPerform::new(Behavior::FailNoCommand));
    let executor = Arc::new(ScriptedExecutor::new(0));
    let (runtime, _) = make_runtime(perform, executor);
    runtime.start("check").expect("start");
    let settled = wait_for(&runtime, |view| view.result.is_some()).await;
    let result = settled.result.expect("result");
    assert_eq!(result.outcome, CliOperationOutcome::Failed);
    assert!(result.failure.is_none());
}

#[tokio::test]
async fn dispose_cancels_the_active_operation_and_refuses_new_work() {
    let perform = Arc::new(TestPerform::new(Behavior::StageWait));
    let executor = Arc::new(ScriptedExecutor::new(0));
    let (runtime, _) = make_runtime(perform, Arc::clone(&executor));
    let id = runtime.start("connect").expect("start");
    wait_for(&runtime, |view| {
        view.operation
            .as_ref()
            .is_some_and(|operation| operation.phase == "authorizing")
    })
    .await;
    runtime.dispose().await;
    assert_eq!(
        runtime.snapshot().result,
        Some(CliOperationResult {
            id,
            kind: "connect".to_owned(),
            outcome: CliOperationOutcome::Cancelled,
            failure: None,
        })
    );
    let disposed = runtime.start("check").expect_err("disposed");
    assert_eq!(disposed.code, CLI_ACCOUNT_DISPOSED);
    runtime.refresh();
    assert!(runtime.snapshot().operation.is_none());
    runtime.dispose().await;
    assert!(executor.disposed.load(Ordering::SeqCst));
}

#[test]
fn failure_details_names_the_command_and_exit() {
    assert_eq!(
        failure_details(&CliCommandFailure {
            command: "login".to_owned(),
            exit_code: Some(3),
        }),
        vec!["login".to_owned(), "exit 3".to_owned()]
    );
    assert_eq!(
        failure_details(&CliCommandFailure {
            command: "status".to_owned(),
            exit_code: None,
        }),
        vec!["status".to_owned()]
    );
}
