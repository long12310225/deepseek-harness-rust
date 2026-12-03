use super::*;

fn text(key: TextKey, param: Option<&str>) -> String {
    match param {
        Some(param) => format!("{}:{param}", key.token()),
        None => key.token().to_owned(),
    }
}

fn op(
    kind: OperationKind,
    phase: Phase,
    cancellable: bool,
    url: Option<&str>,
) -> Option<Operation> {
    Some(Operation {
        id: Some("op".to_owned()),
        kind,
        phase,
        cancellable,
        authorization_url: url.map(str::to_owned),
    })
}

fn result(
    kind: OperationKind,
    outcome: OperationOutcome,
    failure: Option<(&str, i32)>,
) -> Option<OperationResult> {
    Some(OperationResult {
        id: "op".to_owned(),
        kind,
        outcome,
        failure: failure.map(|(command, exit_code)| OperationFailure {
            command: command.to_owned(),
            exit_code,
        }),
    })
}

fn view(
    account: AccountState,
    operation: Option<Operation>,
    result: Option<OperationResult>,
) -> View {
    View {
        account,
        operation,
        result,
    }
}

fn labels(display: &AccountDisplay) -> Vec<&str> {
    display
        .buttons
        .iter()
        .map(|button| button.label.as_str())
        .collect()
}

#[test]
fn names_the_executable_and_locates_it_in_an_explicit_or_platform_bin() {
    assert_eq!(executable_file_name("win32"), "wecom-cli.exe");
    assert_eq!(executable_file_name("darwin"), "wecom-cli");

    let temp = tempfile::tempdir().expect("temp");
    let bin = temp.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    let program = bin.join(executable_file_name("linux"));
    std::fs::write(&program, "#!/bin/sh\n").expect("write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
    assert_eq!(
        resolve_cli_executable(Some(&bin), "linux", "x64", None).expect("explicit"),
        program
    );
    assert_eq!(
        resolve_cli_executable(None, "linux", "x64", Some(&bin)).expect("platform"),
        program
    );
    let error = resolve_cli_executable(None, "linux", "fixture-arch", None).expect_err("missing");
    assert_eq!(
        error.to_string(),
        "wecom: @wecom/cli-linux-fixture-arch is not installed; @wecom/cli has no binary for this platform, or set binDir"
    );
    let empty = temp.path().join("empty");
    std::fs::create_dir(&empty).expect("empty");
    let error = resolve_cli_executable(Some(&empty), "linux", "x64", None).expect_err("executable");
    assert!(
        error
            .to_string()
            .contains("is not executable; reinstall the plugin or set binDir")
    );
}

#[test]
fn parses_auth_show_states_and_authorization_links() {
    assert_eq!(
        parse_auth_show("Status: authorized\nBot ID: bot-1\n", 0).expect("authorized"),
        AccountState::Authorized {
            bot_id: Some("bot-1".to_owned())
        }
    );
    assert_eq!(
        parse_auth_show("Status: authorized\n", 0).expect("authorized"),
        AccountState::Authorized { bot_id: None }
    );
    assert_eq!(
        parse_auth_show("Status: unauthorized\n", 0).expect("unauthorized"),
        AccountState::Unauthorized
    );
    for (stdout, exit) in [
        ("Status: unknown\n", 0),
        ("Status: authorized\n", 1),
        ("no status\n", 0),
    ] {
        assert_eq!(
            parse_auth_show(stdout, exit),
            Err(AccountError(format!(
                "wecom: auth show exited with {exit} or printed an unknown status"
            )))
        );
    }

    assert_eq!(
        authorization_link("  https://work.weixin.qq.com/qr  "),
        Some("https://work.weixin.qq.com/qr".to_owned())
    );
    assert_eq!(authorization_link("http://work.weixin.qq.com/qr"), None);
    assert_eq!(
        authorization_link("Scan https://work.weixin.qq.com/qr"),
        None
    );
}

#[test]
fn offers_the_next_step_for_each_state() {
    let unauthorized = AccountState::Unauthorized;
    let shown = present_account(&view(unauthorized.clone(), None, None), &text);
    assert_eq!(shown.phase, "disconnected");
    assert_eq!(shown.status, "status.disconnected");
    assert_eq!(shown.badge.as_deref(), Some("badge.disconnected"));
    assert_eq!(shown.detail.as_deref(), Some("detail.disconnected"));
    assert_eq!(
        shown.connect,
        Some(Command::Start {
            operation: OperationKind::Connect
        })
    );
    assert_eq!(labels(&shown), vec!["action.connect"]);
    assert_eq!(shown.buttons[0].variant, Some(Variant::Primary));

    let shown = present_account(
        &view(
            unauthorized.clone(),
            op(OperationKind::Connect, Phase::Authorizing, true, None),
            None,
        ),
        &text,
    );
    assert_eq!(shown.phase, "connecting");
    assert_eq!(shown.status, "step.authorizing");
    assert_eq!(shown.badge.as_deref(), Some("badge.connecting"));
    assert_eq!(shown.detail, None);
    assert_eq!(labels(&shown), vec!["action.cancel"]);

    let shown = present_account(
        &view(
            unauthorized.clone(),
            op(
                OperationKind::Connect,
                Phase::Authorizing,
                true,
                Some("https://qr"),
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.detail.as_deref(), Some("detail.authorizing"));
    assert_eq!(
        shown
            .buttons
            .iter()
            .map(|button| button.command.clone())
            .collect::<Vec<_>>(),
        vec![Command::Open, Command::Cancel]
    );

    let shown = present_account(
        &view(
            unauthorized.clone(),
            op(OperationKind::Connect, Phase::Checking, false, None),
            None,
        ),
        &text,
    );
    assert_eq!(shown.status, "step.connecting");
    assert!(shown.buttons.is_empty());

    let shown = present_account(
        &view(
            AccountState::Authorized {
                bot_id: Some("bot-1".to_owned()),
            },
            None,
            None,
        ),
        &text,
    );
    assert_eq!(shown.phase, "connected");
    assert_eq!(shown.status, "status.connected");
    assert_eq!(shown.detail.as_deref(), Some("detail.connected"));
    assert_eq!(labels(&shown), vec!["action.rebind"]);
    assert!(shown.buttons[0].confirm.is_some());
    assert_eq!(shown.notes[0].text, "bot.bound:bot-1");
    assert!(
        present_account(
            &view(AccountState::Authorized { bot_id: None }, None, None),
            &text
        )
        .notes
        .is_empty()
    );

    for view in [
        view(
            AccountState::Authorized { bot_id: None },
            op(OperationKind::Check, Phase::Checking, false, None),
            None,
        ),
        view(AccountState::Unchecked, None, None),
    ] {
        let shown = present_account(&view, &text);
        assert_eq!(shown.phase, "checking");
        assert_eq!(shown.status, "status.checking");
        assert!(shown.buttons.is_empty());
        assert_eq!(shown.badge, None);
    }
}

#[test]
fn reports_failed_connections_and_retries_unreadable_authorizations() {
    let unauthorized = AccountState::Unauthorized;
    let shown = present_account(
        &view(
            unauthorized.clone(),
            None,
            result(
                OperationKind::Connect,
                OperationOutcome::Failed,
                Some(("auth-init", 2)),
            ),
        ),
        &text,
    );
    let failure = shown.failure.as_ref().expect("failure");
    assert_eq!(failure.text, "failed");
    assert_eq!(
        failure.details.as_deref(),
        Some(["auth-init".to_owned(), "exit 2".to_owned()].as_slice())
    );
    assert_eq!(labels(&shown), vec!["action.connect"]);

    let shown = present_account(
        &view(
            unauthorized.clone(),
            None,
            result(OperationKind::Connect, OperationOutcome::Failed, None),
        ),
        &text,
    );
    assert!(shown.failure.as_ref().expect("failure").details.is_none());
    let shown = present_account(
        &view(
            AccountState::Authorized { bot_id: None },
            None,
            result(OperationKind::Connect, OperationOutcome::Failed, None),
        ),
        &text,
    );
    assert!(shown.failure.is_some());
    assert!(
        present_account(
            &view(
                unauthorized,
                None,
                result(OperationKind::Connect, OperationOutcome::Cancelled, None),
            ),
            &text,
        )
        .failure
        .is_none()
    );

    let shown = present_account(
        &view(
            AccountState::Unchecked,
            None,
            result(
                OperationKind::Check,
                OperationOutcome::Failed,
                Some(("auth-status", 1)),
            ),
        ),
        &text,
    );
    assert_eq!(shown.phase, "unavailable");
    assert_eq!(shown.detail.as_deref(), Some("detail.unavailable"));
    assert_eq!(labels(&shown), vec!["action.retry"]);
    assert_eq!(
        shown.failure.as_ref().expect("failure").details.as_deref(),
        Some(["auth-status".to_owned(), "exit 1".to_owned()].as_slice())
    );
}

#[test]
fn shows_the_download_and_retries_a_missing_upstream() {
    let shown = present_account(
        &view(
            AccountState::Unchecked,
            op(OperationKind::Check, Phase::Downloading, true, None),
            None,
        ),
        &text,
    );
    assert_eq!(shown.phase, "checking");
    assert_eq!(shown.status, "step.downloading");
    assert_eq!(labels(&shown), vec!["action.cancel"]);

    let shown = present_account(
        &view(
            AccountState::NotInstalled,
            None,
            result(OperationKind::Check, OperationOutcome::Failed, None),
        ),
        &text,
    );
    assert_eq!(shown.phase, "unavailable");
    assert_eq!(shown.detail.as_deref(), Some("detail.missing"));
    assert_eq!(labels(&shown), vec!["action.retry"]);
    assert!(shown.failure.is_some());
    assert!(
        present_account(
            &view(
                AccountState::NotInstalled,
                None,
                result(OperationKind::Check, OperationOutcome::Cancelled, None),
            ),
            &text,
        )
        .failure
        .is_none()
    );
}

#[test]
fn writes_copy_and_operations() {
    let list = operations(&text);
    assert_eq!(
        list.iter()
            .map(|operation| operation.kind)
            .collect::<Vec<_>>(),
        vec![OperationKind::Check, OperationKind::Connect]
    );
    assert_eq!(list[0].notice, None);
    assert_eq!(list[1].notice.as_deref(), Some("notice.connected"));
    let copy = copy(&text);
    assert_eq!(copy.title, "section.title");
    assert_eq!(copy.hint, "hint");
    assert_eq!(copy.activation.title, "activation.title");
    assert_eq!(copy.activation.body, "activation.body");
    assert_eq!(copy.activation.connect, "action.connect");
}

use crate::perform::{AccountControl, CliStream, CommandResult, WecomCommand, perform};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

type Script = (Vec<(CliStream, &'static str)>, CommandResult);

struct ScriptedControl {
    stages: Mutex<Vec<Phase>>,
    offers: Mutex<Vec<(String, bool)>>,
    published: Mutex<Vec<AccountState>>,
    calls: Mutex<Vec<(WecomCommand, Vec<String>)>>,
    responses: Mutex<VecDeque<Script>>,
}

impl ScriptedControl {
    fn new(responses: Vec<Script>) -> Self {
        Self {
            stages: Mutex::new(Vec::new()),
            offers: Mutex::new(Vec::new()),
            published: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.into()),
        }
    }
}

impl AccountControl for ScriptedControl {
    fn stage(&self, phase: Phase) {
        self.stages.lock().expect("stages").push(phase);
    }

    fn offer(&self, url: String) -> bool {
        let accepted = url.starts_with("https://work.weixin.qq.com/");
        self.offers.lock().expect("offers").push((url, accepted));
        accepted
    }

    fn publish(&self, account: AccountState) {
        self.published.lock().expect("published").push(account);
    }

    fn run<'a>(
        &'a self,
        command: WecomCommand,
        args: &'a [String],
        _cancellation: Option<&'a CancellationToken>,
        on_line: &'a mut (dyn FnMut(CliStream, &str) + Send),
    ) -> Pin<Box<dyn Future<Output = Result<CommandResult, AccountError>> + Send + 'a>> {
        Box::pin(async move {
            self.calls
                .lock()
                .expect("calls")
                .push((command, args.to_vec()));
            let Some((lines, result)) = self.responses.lock().expect("responses").pop_front()
            else {
                return Err(AccountError("unscripted command".to_owned()));
            };
            for (stream, line) in lines {
                on_line(stream, line);
            }
            Ok(result)
        })
    }
}

fn wecom_command_result(exit_code: i32, stdout: &str, stderr: &str) -> CommandResult {
    CommandResult {
        exit_code,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

const AUTHORIZED: &str = "Status: authorized\nBot ID: bot-1\n";
const UNAUTHORIZED: &str = "Status: unauthorized\n";

#[tokio::test]
async fn checks_and_publishes_the_authorization() {
    let control = ScriptedControl::new(vec![(Vec::new(), wecom_command_result(0, AUTHORIZED, ""))]);
    perform(OperationKind::Check, &control, None)
        .await
        .expect("check");
    assert_eq!(
        control.published.lock().expect("published").as_slice(),
        &[AccountState::Authorized {
            bot_id: Some("bot-1".to_owned())
        }]
    );
    assert_eq!(control.calls.lock().expect("calls")[0].1, ["auth", "show"]);
}

#[tokio::test]
async fn connects_with_a_qr_link_and_verifies_the_binding() {
    let control = ScriptedControl::new(vec![
        (
            vec![
                (CliStream::Stdout, "http://work.weixin.qq.com/qr"),
                (CliStream::Stdout, "  https://work.weixin.qq.com/qr?x=1  "),
            ],
            wecom_command_result(0, "", ""),
        ),
        (Vec::new(), wecom_command_result(0, AUTHORIZED, "")),
    ]);
    perform(OperationKind::Connect, &control, None)
        .await
        .expect("connect");
    assert_eq!(
        control.stages.lock().expect("stages").as_slice(),
        &[Phase::Authorizing, Phase::Checking]
    );
    assert_eq!(
        control.offers.lock().expect("offers").as_slice(),
        &[("https://work.weixin.qq.com/qr?x=1".to_owned(), true)]
    );
    assert!(matches!(
        control.published.lock().expect("published")[0],
        AccountState::Authorized { .. }
    ));
}

#[tokio::test]
async fn refuses_a_failed_or_unauthorized_binding() {
    let control = ScriptedControl::new(vec![(Vec::new(), wecom_command_result(2, "", ""))]);
    let error = perform(OperationKind::Connect, &control, None)
        .await
        .expect_err("exit");
    assert_eq!(error.0, "wecom: auth init exited with 2");

    let control = ScriptedControl::new(vec![
        (Vec::new(), wecom_command_result(0, "", "")),
        (Vec::new(), wecom_command_result(0, UNAUTHORIZED, "")),
    ]);
    let error = perform(OperationKind::Connect, &control, None)
        .await
        .expect_err("unauthorized");
    assert_eq!(error.0, "wecom: auth init left no authorization");
    assert_eq!(
        control.stages.lock().expect("stages").as_slice(),
        &[Phase::Authorizing, Phase::Checking]
    );
}
