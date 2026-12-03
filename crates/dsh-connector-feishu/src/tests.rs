use super::*;
use serde_json::json;

fn status(user: serde_json::Value) -> String {
    json!({"appId": "cli_a", "identities": {"user": user}}).to_string()
}

#[test]
fn checks_every_account_state() {
    assert!(parse_not_configured(
        r#"{"ok":false,"error":{"subtype":"not_configured","message":"x"}}"#
    ));
    assert!(!parse_not_configured(
        r#"{"ok":false,"error":{"subtype":"network"}}"#
    ));
    assert!(!parse_not_configured("boom"));

    for (user, expected) in [
        (
            json!({"status": "ready", "available": true, "verified": true, "userName": "张三", "openId": "ou_1"}),
            AccountState::Connected {
                app_id: "cli_a".to_owned(),
                user_name: Some("张三".to_owned()),
            },
        ),
        (
            json!({"status": "ready", "available": true, "verified": true}),
            AccountState::Connected {
                app_id: "cli_a".to_owned(),
                user_name: None,
            },
        ),
        (
            json!({"status": "missing", "available": false}),
            AccountState::SignedOut {
                app_id: "cli_a".to_owned(),
            },
        ),
        (
            json!({"status": "needs_refresh", "available": true, "verified": false}),
            AccountState::SignedOut {
                app_id: "cli_a".to_owned(),
            },
        ),
        (
            json!({"status": "verify_failed", "available": true, "verified": false}),
            AccountState::Unverified {
                app_id: "cli_a".to_owned(),
            },
        ),
    ] {
        let check = parse_status(&status(user)).expect("status");
        assert_eq!(check.account, expected);
    }
    assert_eq!(
        parse_status(&status(
            json!({"status": "ready", "available": true, "verified": true, "openId": "ou_1"})
        ))
        .expect("status")
        .open_id
        .as_deref(),
        Some("ou_1")
    );
}

#[test]
fn refuses_malformed_statuses() {
    for body in [
        "not json",
        "[]",
        r#"{"appId": ""}"#,
        r#"{"appId": "cli_a"}"#,
        r#"{"appId": "cli_a", "identities": {"user": {"status": "ready"}}}"#,
        r#"{"appId": "cli_a", "identities": {"user": {"status": "ready", "available": "yes"}}}"#,
    ] {
        assert_eq!(
            parse_status(body),
            Err(AccountError("feishu: auth status failed".to_owned())),
            "{body}"
        );
    }
}

#[test]
fn parses_login_events_links_and_completion() {
    assert_eq!(
        login_event(r#"{"event":"device_authorization","verification_uri_complete":"https://x"}"#),
        Ok(Some(LoginEvent::Link("https://x".to_owned())))
    );
    assert_eq!(
        login_event(
            r#"{"event":"authorization_complete","user_open_id":"ou_1","missing":["im:message"]}"#
        ),
        Ok(Some(LoginEvent::Complete {
            user_open_id: "ou_1".to_owned(),
            missing: vec!["im:message".to_owned()],
        }))
    );
    assert_eq!(login_event("stdout noise"), Ok(None));
    assert_eq!(login_event(r#"{"event":"other"}"#), Ok(None));
    assert_eq!(
        login_event("{broken"),
        Err(AccountError(
            "feishu: auth login did not complete".to_owned()
        ))
    );
    assert!(login_event(r#"{"event":"authorization_complete","user_open_id":""}"#).is_err());
}

#[test]
fn accepts_only_https_setup_links_and_guarantees_sign_in() {
    assert_eq!(
        config_link("  https://open.feishu.cn/page/cli?x=2  "),
        Some("https://open.feishu.cn/page/cli?x=2".to_owned())
    );
    assert_eq!(config_link("http://open.feishu.cn/page/cli"), None);
    assert_eq!(
        config_link("https://open.feishu.cn/page/cli?x=1 extra"),
        None
    );
    assert_eq!(config_link("Open https://open.feishu.cn"), None);

    let complete = LoginEvent::Complete {
        user_open_id: "ou_1".to_owned(),
        missing: vec!["im:message".to_owned()],
    };
    assert!(login_accepted(0, Some(&complete)));
    assert!(login_accepted(3, Some(&complete)));
    assert!(!login_accepted(
        3,
        Some(&LoginEvent::Complete {
            user_open_id: "ou_1".to_owned(),
            missing: Vec::new(),
        })
    ));
    assert!(!login_accepted(1, Some(&complete)));
    assert!(!login_accepted(
        0,
        Some(&LoginEvent::Link("https://x".to_owned()))
    ));
    assert!(!login_accepted(0, None));
}

use crate::presentation::{
    Command, FeishuOperationKind, FeishuPhase, FeishuTextKey, FeishuView, Operation,
    OperationFailure, OperationOutcome, OperationResult, Variant, copy, operations,
    present_account,
};

fn text(key: FeishuTextKey, param: Option<&str>) -> String {
    match param {
        Some(param) => format!("{}:{param}", key.token()),
        None => key.token().to_owned(),
    }
}

fn op(
    kind: FeishuOperationKind,
    phase: FeishuPhase,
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
    kind: FeishuOperationKind,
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
) -> FeishuView {
    FeishuView {
        account,
        operation,
        result,
    }
}

fn labels(display: &crate::AccountDisplay) -> Vec<&str> {
    display
        .buttons
        .iter()
        .map(|button| button.label.as_str())
        .collect()
}

#[test]
fn links_an_app_then_signs_in_with_each_steps_page_guidance_and_cancel() {
    let unconfigured = AccountState::Unconfigured;
    let signed_out = AccountState::SignedOut {
        app_id: "cli_a".to_owned(),
    };

    let shown = present_account(&view(unconfigured.clone(), None, None), &text);
    assert_eq!(shown.phase, "disconnected");
    assert_eq!(shown.status, "status.disconnected");
    assert_eq!(shown.badge.as_deref(), Some("badge.disconnected"));
    assert_eq!(shown.detail.as_deref(), Some("detail.no-app"));
    assert_eq!(
        shown.connect,
        Some(Command::Start {
            operation: FeishuOperationKind::LinkApp
        })
    );
    assert_eq!(labels(&shown), vec!["action.linkApp"]);
    assert_eq!(shown.buttons[0].variant, Some(Variant::Primary));

    let shown = present_account(
        &view(
            unconfigured.clone(),
            op(
                FeishuOperationKind::LinkApp,
                FeishuPhase::Configuring,
                true,
                None,
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.phase, "connecting");
    assert_eq!(shown.status, "step.configuring");
    assert_eq!(shown.badge.as_deref(), Some("badge.connecting"));
    assert_eq!(labels(&shown), vec!["action.cancel"]);
    assert_eq!(shown.detail, None);

    let shown = present_account(
        &view(
            unconfigured.clone(),
            op(
                FeishuOperationKind::LinkApp,
                FeishuPhase::Configuring,
                true,
                Some("https://x"),
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.detail.as_deref(), Some("detail.configuring"));

    let shown = present_account(&view(signed_out.clone(), None, None), &text);
    assert_eq!(shown.phase, "disconnected");
    assert_eq!(shown.detail.as_deref(), Some("detail.signed-out"));
    assert_eq!(
        shown.connect,
        Some(Command::Start {
            operation: FeishuOperationKind::SignIn
        })
    );
    assert_eq!(labels(&shown), vec!["action.signIn"]);

    let shown = present_account(
        &view(
            signed_out.clone(),
            op(
                FeishuOperationKind::SignIn,
                FeishuPhase::Authorizing,
                true,
                Some("https://x"),
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.status, "step.authorizing");
    assert_eq!(shown.detail.as_deref(), Some("detail.authorizing"));
    assert_eq!(
        shown
            .buttons
            .iter()
            .map(|button| button.command.clone())
            .collect::<Vec<_>>(),
        vec![Command::Open, Command::Cancel]
    );

    for phase in [
        FeishuPhase::Verifying,
        FeishuPhase::Checking,
        FeishuPhase::Cancelling,
    ] {
        let shown = present_account(
            &view(
                signed_out.clone(),
                op(FeishuOperationKind::SignIn, phase, false, None),
                None,
            ),
            &text,
        );
        assert_eq!(shown.status, "step.connecting");
        assert!(shown.buttons.is_empty());
    }

    let shown = present_account(
        &view(
            signed_out.clone(),
            op(
                FeishuOperationKind::SignOut,
                FeishuPhase::SigningOut,
                false,
                Some("https://x"),
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.status, "step.signing-out");
    assert_eq!(shown.detail, None);
    assert_eq!(labels(&shown), vec!["action.open"]);

    let shown = present_account(
        &view(
            signed_out.clone(),
            op(
                FeishuOperationKind::LinkApp,
                FeishuPhase::SigningOut,
                false,
                None,
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.status, "step.signing-out");

    let shown = present_account(
        &view(
            AccountState::Unchecked,
            op(
                FeishuOperationKind::Check,
                FeishuPhase::Downloading,
                true,
                None,
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.phase, "checking");
    assert_eq!(shown.status, "step.downloading");
    assert_eq!(shown.badge, None);
    assert_eq!(labels(&shown), vec!["action.cancel"]);

    let shown = present_account(
        &view(
            AccountState::Unchecked,
            op(
                FeishuOperationKind::Check,
                FeishuPhase::Cancelling,
                false,
                None,
            ),
            None,
        ),
        &text,
    );
    assert_eq!(shown.status, "status.checking");
    assert!(shown.buttons.is_empty());
}

#[test]
fn retries_an_unverified_app_and_a_failed_first_check() {
    let unverified = AccountState::Unverified {
        app_id: "cli_a".to_owned(),
    };
    let shown = present_account(&view(unverified, None, None), &text);
    assert_eq!(shown.phase, "unavailable");
    assert_eq!(shown.status, "status.unavailable");
    assert_eq!(shown.detail.as_deref(), Some("detail.unavailable"));
    assert_eq!(labels(&shown), vec!["action.retry"]);
    assert_eq!(
        shown.buttons[0].command,
        Command::Start {
            operation: FeishuOperationKind::Check
        }
    );
    assert_eq!(shown.notes.len(), 1);

    let shown = present_account(
        &view(
            AccountState::Unchecked,
            None,
            result(
                FeishuOperationKind::Check,
                OperationOutcome::Failed,
                Some(("auth-status", 3)),
            ),
        ),
        &text,
    );
    assert_eq!(shown.phase, "unavailable");
    assert_eq!(shown.detail.as_deref(), Some("detail.unavailable"));
    assert!(shown.notes.is_empty());
    let failure = shown.failure.as_ref().expect("failure");
    assert_eq!(failure.text, "failed");
    assert_eq!(failure.details, vec!["auth-status", "exit 3"]);
    assert_eq!(labels(&shown), vec!["action.retry"]);
}

#[test]
fn shows_a_missing_cli_connected_user_and_link_failure_guidance() {
    let shown = present_account(
        &view(
            AccountState::NotInstalled,
            None,
            result(FeishuOperationKind::Check, OperationOutcome::Failed, None),
        ),
        &text,
    );
    assert_eq!(shown.phase, "unavailable");
    assert_eq!(shown.detail.as_deref(), Some("detail.missing"));

    let connected = AccountState::Connected {
        app_id: "cli_a".to_owned(),
        user_name: Some("张三".to_owned()),
    };
    let shown = present_account(&view(connected, None, None), &text);
    assert_eq!(shown.phase, "connected");
    assert_eq!(shown.detail.as_deref(), Some("detail.connectedAs:张三"));
    assert_eq!(labels(&shown), vec!["action.signOut"]);
    assert!(shown.buttons[0].confirm.is_some());
    assert_eq!(shown.notes[0].text, "app.linked:cli_a");
    assert_eq!(
        shown.notes[0].button.as_ref().map(|button| &button.command),
        Some(&Command::Start {
            operation: FeishuOperationKind::LinkApp
        })
    );

    let signed_out = AccountState::SignedOut {
        app_id: "cli_a".to_owned(),
    };
    let shown = present_account(
        &view(
            signed_out,
            None,
            result(
                FeishuOperationKind::LinkApp,
                OperationOutcome::Failed,
                Some(("config-init", 5)),
            ),
        ),
        &text,
    );
    let failure = shown.failure.as_ref().expect("failure");
    assert_eq!(failure.text, "failed.linkApp");
    assert_eq!(failure.details, vec!["config-init", "exit 5"]);
}

#[test]
fn writes_operations_and_copy_from_the_host_locale_table() {
    let list = operations(&text);
    assert_eq!(
        list.iter()
            .map(|operation| operation.kind)
            .collect::<Vec<_>>(),
        vec![
            FeishuOperationKind::Check,
            FeishuOperationKind::LinkApp,
            FeishuOperationKind::SignIn,
            FeishuOperationKind::SignOut,
        ]
    );
    assert_eq!(list[0].notice, None);
    assert_eq!(list[1].notice.as_deref(), Some("notice.app-linked"));
    assert_eq!(list[2].notice.as_deref(), Some("notice.connected"));
    assert_eq!(list[3].notice.as_deref(), Some("notice.signed-out"));
    let copy = copy(&text);
    assert_eq!(copy.title, "section.title");
    assert_eq!(copy.hint, "hint");
    assert_eq!(copy.activation.title, "activation.title");
    assert_eq!(copy.activation.body, "activation.body");
    assert_eq!(copy.activation.connect, "action.connect");
}

use crate::perform::{AccountControl, CliStream, CommandResult, FeishuCommand, perform};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

type Script = (Vec<(CliStream, &'static str)>, CommandResult);

struct ScriptedControl {
    stages: Mutex<Vec<FeishuPhase>>,
    offers: Mutex<Vec<(String, bool)>>,
    published: Mutex<Vec<AccountState>>,
    calls: Mutex<Vec<(FeishuCommand, Vec<String>)>>,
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
    fn stage(&self, phase: FeishuPhase) {
        self.stages.lock().expect("stages").push(phase);
    }

    fn offer(&self, url: String) -> bool {
        let accepted = url.starts_with("https://open.feishu.cn/");
        self.offers.lock().expect("offers").push((url, accepted));
        accepted
    }

    fn publish(&self, account: AccountState) {
        self.published.lock().expect("published").push(account);
    }

    fn run<'a>(
        &'a self,
        command: FeishuCommand,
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

fn command_result(exit_code: i32, stdout: &str, stderr: &str) -> CommandResult {
    CommandResult {
        exit_code,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

const NOT_CONFIGURED: &str = r#"{"ok":false,"error":{"subtype":"not_configured"}}"#;
const CONNECTED: &str = r#"{"appId":"cli_a","identities":{"user":{"status":"ready","available":true,"verified":true,"userName":"张三","openId":"ou_1"}}}"#;
const SIGNED_OUT: &str =
    r#"{"appId":"cli_a","identities":{"user":{"status":"missing","available":false}}}"#;

#[tokio::test]
async fn checks_unconfigured_and_connected_accounts() {
    let control = ScriptedControl::new(vec![(Vec::new(), command_result(3, "", NOT_CONFIGURED))]);
    perform(
        crate::presentation::FeishuOperationKind::Check,
        &control,
        None,
    )
    .await
    .expect("unconfigured");
    assert_eq!(
        control.published.lock().expect("published").as_slice(),
        &[AccountState::Unconfigured]
    );

    let control = ScriptedControl::new(vec![(Vec::new(), command_result(0, CONNECTED, ""))]);
    perform(
        crate::presentation::FeishuOperationKind::Check,
        &control,
        None,
    )
    .await
    .expect("connected");
    assert_eq!(
        control.published.lock().expect("published").as_slice(),
        &[AccountState::Connected {
            app_id: "cli_a".to_owned(),
            user_name: Some("张三".to_owned()),
        }]
    );
    assert_eq!(
        control.calls.lock().expect("calls")[0].1,
        ["auth", "status", "--verify", "--json"]
    );
}

#[tokio::test]
async fn links_an_app_offering_only_trusted_links_and_checks_afterwards() {
    let control = ScriptedControl::new(vec![
        (
            vec![
                (CliStream::Stderr, "Open this link:"),
                (CliStream::Stderr, "  http://open.feishu.cn/page/cli?x=1"),
                (CliStream::Stderr, "  https://evil.example/page"),
                (CliStream::Stderr, "  https://open.feishu.cn/page/cli?x=2"),
                (CliStream::Stderr, "  https://open.feishu.cn/page/cli?x=3"),
            ],
            command_result(0, "", ""),
        ),
        (Vec::new(), command_result(0, SIGNED_OUT, "")),
    ]);
    perform(
        crate::presentation::FeishuOperationKind::LinkApp,
        &control,
        None,
    )
    .await
    .expect("link");
    assert_eq!(
        control.stages.lock().expect("stages").as_slice(),
        &[FeishuPhase::Configuring, FeishuPhase::Checking]
    );
    assert_eq!(
        control.offers.lock().expect("offers").as_slice(),
        &[
            ("https://evil.example/page".to_owned(), false),
            ("https://open.feishu.cn/page/cli?x=2".to_owned(), true),
        ]
    );
    assert_eq!(control.published.lock().expect("published").len(), 1);
}

#[tokio::test]
async fn signs_in_with_links_and_accepts_ungranted_permissions() {
    let control = ScriptedControl::new(vec![
        (
            vec![
                (
                    CliStream::Stdout,
                    r#"{"event":"device_authorization","verification_uri_complete":"https://accounts.feishu.cn/oauth/device?code=1"}"#,
                ),
                (
                    CliStream::Stdout,
                    r#"{"event":"authorization_complete","user_open_id":"ou_1","missing":["im:message"]}"#,
                ),
            ],
            command_result(3, "", ""),
        ),
        (Vec::new(), command_result(0, CONNECTED, "")),
    ]);
    perform(
        crate::presentation::FeishuOperationKind::SignIn,
        &control,
        None,
    )
    .await
    .expect("sign in");
    assert_eq!(
        control.stages.lock().expect("stages").as_slice(),
        &[FeishuPhase::Authorizing, FeishuPhase::Verifying]
    );
    assert_eq!(
        control.offers.lock().expect("offers")[0].0,
        "https://accounts.feishu.cn/oauth/device?code=1"
    );
    assert!(matches!(
        control.published.lock().expect("published")[0],
        AccountState::Connected { .. }
    ));
}

#[tokio::test]
async fn refuses_a_sign_in_that_does_not_verify() {
    let control = ScriptedControl::new(vec![
        (
            vec![(
                CliStream::Stdout,
                r#"{"event":"authorization_complete","user_open_id":"ou_1","missing":[]}"#,
            )],
            command_result(0, "", ""),
        ),
        (Vec::new(), command_result(0, SIGNED_OUT, "")),
    ]);
    let error = perform(
        crate::presentation::FeishuOperationKind::SignIn,
        &control,
        None,
    )
    .await
    .expect_err("not verified");
    assert_eq!(error.0, "feishu: sign-in did not verify");
}

#[tokio::test]
async fn signs_out_and_reports_command_failures() {
    let control = ScriptedControl::new(vec![(Vec::new(), command_result(1, "", ""))]);
    let error = perform(
        crate::presentation::FeishuOperationKind::SignOut,
        &control,
        None,
    )
    .await
    .expect_err("logout");
    assert_eq!(error.0, "feishu: auth logout failed");
    assert_eq!(
        control.stages.lock().expect("stages").as_slice(),
        &[FeishuPhase::SigningOut]
    );

    let control = ScriptedControl::new(vec![(Vec::new(), command_result(5, "", ""))]);
    let error = perform(
        crate::presentation::FeishuOperationKind::LinkApp,
        &control,
        None,
    )
    .await
    .expect_err("config init");
    assert_eq!(error.0, "feishu: config init failed");

    let control = ScriptedControl::new(vec![
        (Vec::new(), command_result(0, "", "")),
        (Vec::new(), command_result(3, "", NOT_CONFIGURED)),
    ]);
    let error = perform(
        crate::presentation::FeishuOperationKind::LinkApp,
        &control,
        None,
    )
    .await
    .expect_err("left no app");
    assert_eq!(error.0, "feishu: config init left no app");
}
