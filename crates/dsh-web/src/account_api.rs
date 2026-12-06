//! The `account` Remote namespace.
//!
//! Mounted over [`dsh_account::DeepSeekAccount`]: the browser sign-in attempt,
//! the stored grant, sign-out, and the `watch`/`watchExpiry` streams. The
//! desktop composition also supplies a [`BrowserOpener`] so a native sign-in
//! opens the Platform authorization page in the system browser while the app
//! waits for the loopback callback. Without a mounted service the namespace
//! stays signed out (tests and the plain e2e host).

use std::process::Command;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::rpc::{MethodSpec, RpcFailure};
use dsh_account::{
    AccountClientMetadata, AccountError, AccountUpdate, AccountUpdateType, AccountView,
    CallbackReply, DeepSeekAccount, LoginSource, SignInPhase,
};

/// The `account` methods this host implements.
pub const ACCOUNT_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "account/getState",
        parameters: &[],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/watch",
        parameters: &[],
        required: &[],
        stream: true,
    },
    MethodSpec {
        endpoint: "account/watchExpiry",
        parameters: &[],
        required: &[],
        stream: true,
    },
    MethodSpec {
        endpoint: "account/getProfile",
        parameters: &["client"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/getBalance",
        parameters: &["client"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/getNotifications",
        parameters: &["client"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/getNotificationContent",
        parameters: &["id", "client"],
        required: &["id"],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/reportNotificationEvent",
        parameters: &["id", "event", "client"],
        required: &["id", "event"],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/startSignIn",
        parameters: &["client", "callbackOrigin", "loginSource"],
        required: &["callbackOrigin"],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/cancelSignIn",
        parameters: &["attemptId"],
        required: &["attemptId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/signOut",
        parameters: &["client"],
        required: &[],
        stream: false,
    },
    MethodSpec {
        endpoint: "account/hasRunningAccountTasks",
        parameters: &[],
        required: &[],
        stream: false,
    },
];

/// One signed-out `AccountView`.
#[must_use]
pub fn signed_out_view() -> Value {
    json!({
        "status": "signed-out",
        "attempt": null,
        "links": { "usageUrl": "", "topUpUrl": "" },
    })
}

/// Opens one validated authorization URL in the system browser.
pub trait BrowserOpener: Send + Sync {
    /// Open `url`; a failure is reported by the login UI's copy-link fallback.
    ///
    /// # Errors
    ///
    /// Returns the launcher diagnostic.
    fn open(&self, url: &str) -> Result<(), String>;
}

/// The platform browser launcher (`xdg-open`, `open`, or `cmd /C start`).
#[derive(Clone, Debug, Default)]
pub struct SystemBrowserOpener;

impl BrowserOpener for SystemBrowserOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut command = Command::new("cmd");
            command.args(["/C", "start", "", url]);
            command
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = Command::new("open");
            command.arg(url);
            command
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut command = Command::new("xdg-open");
            command.arg(url);
            command
        };
        command
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("cannot open the system browser: {error}"))
    }
}

/// The `account` namespace over one mounted service.
#[derive(Clone, Default)]
pub struct AccountApi {
    account: Option<Arc<DeepSeekAccount>>,
    opener: Option<Arc<dyn BrowserOpener>>,
    opened: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for AccountApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountApi")
            .field("composed", &self.account.is_some())
            .field("browser", &self.opener.is_some())
            .finish()
    }
}

impl AccountApi {
    /// The namespace without a DeepSeek account service.
    #[must_use]
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Mount a real DeepSeek account service and the system browser opener.
    #[must_use]
    pub fn with_service(account: Arc<DeepSeekAccount>) -> Self {
        Self {
            account: Some(account),
            opener: Some(Arc::new(SystemBrowserOpener)),
            opened: Arc::new(Mutex::new(None)),
        }
    }

    /// Replace the browser opener (tests, or a host with its own launcher).
    #[must_use]
    pub fn with_opener(mut self, opener: Arc<dyn BrowserOpener>) -> Self {
        self.opener = Some(opener);
        self
    }

    /// The mounted service, if any.
    #[must_use]
    pub fn service(&self) -> Option<&Arc<DeepSeekAccount>> {
        self.account.as_ref()
    }

    /// Close the account service, ending any attempt and background work.
    pub async fn close(&self) {
        if let Some(account) = &self.account {
            account.close().await;
        }
    }

    /// Dispatch one unary `account` endpoint.
    ///
    /// # Errors
    ///
    /// Reports the account service's coded failure, or the signed-out
    /// namespace's sign-in refusal when no service is mounted.
    pub async fn call(
        &self,
        endpoint: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, RpcFailure> {
        let Some(account) = &self.account else {
            return match endpoint {
                "account/getState" | "account/cancelSignIn" | "account/signOut" => {
                    Ok(signed_out_view())
                }
                "account/getProfile"
                | "account/getBalance"
                | "account/getNotifications"
                | "account/getNotificationContent" => Ok(Value::Null),
                "account/reportNotificationEvent" => Ok(Value::Bool(false)),
                "account/hasRunningAccountTasks" => Ok(Value::Bool(false)),
                "account/startSignIn" => Err(RpcFailure::new(
                    "gateway/bad-request",
                    "DeepSeek Platform sign-in is unavailable in this host: no OAuth client is composed",
                    json!({}),
                )),
                other => Err(RpcFailure::gateway(
                    "gateway/invocation-unavailable",
                    other,
                    "no active Remote method exports this endpoint",
                )),
            };
        };
        match endpoint {
            "account/getState" => account
                .state()
                .await
                .map(|view| view_json(&view))
                .map_err(account_failure),
            "account/startSignIn" => {
                let client = client_metadata(args);
                let callback_origin = args
                    .get("callbackOrigin")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "callbackOrigin must be a non-empty string",
                        )
                    })?;
                let source = args
                    .get("loginSource")
                    .and_then(Value::as_str)
                    .and_then(|value| LoginSource::parse(value).ok())
                    .unwrap_or(LoginSource::Web);
                let view = account
                    .start_sign_in(&client, callback_origin, source)
                    .await
                    .map_err(account_failure)?;
                if source == LoginSource::Desktop {
                    self.open_authorization(&view);
                }
                Ok(view_json(&view))
            }
            "account/cancelSignIn" => {
                let attempt_id = args
                    .get("attemptId")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "attemptId must be a non-empty string",
                        )
                    })?;
                account
                    .cancel_sign_in(attempt_id)
                    .await
                    .map(|view| view_json(&view))
                    .map_err(account_failure)
            }
            "account/signOut" => {
                let client = client_metadata(args);
                account
                    .sign_out(&client)
                    .await
                    .map(|view| view_json(&view))
                    .map_err(account_failure)
            }
            "account/hasRunningAccountTasks" => {
                Ok(Value::Bool(account.has_running_account_tasks()))
            }
            "account/getProfile" => {
                let client = client_metadata(args);
                account
                    .get_profile(&client)
                    .await
                    .map(|profile| profile.unwrap_or(Value::Null))
                    .map_err(account_failure)
            }
            "account/getBalance" => {
                let client = client_metadata(args);
                account
                    .get_balance(&client)
                    .await
                    .map(|balance| balance.unwrap_or(Value::Null))
                    .map_err(account_failure)
            }
            // Notification reads are a separate unit; the signed-in surface
            // tolerates the null projection.
            "account/getNotifications" | "account/getNotificationContent" => Ok(Value::Null),
            "account/reportNotificationEvent" => Ok(Value::Bool(false)),
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Answer a browser request on the loopback `/oauth/callback` route.
    pub async fn handle_callback(&self, method: &str, target: &str) -> CallbackReply {
        match &self.account {
            Some(account) => account.handle_callback(method, target).await,
            None => CallbackReply::not_handled(),
        }
    }

    /// Open the `account/watch` stream with the complete safe state updates.
    #[must_use]
    pub fn open_watch(
        &self,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> CancellationToken {
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        let Some(account) = self.account.clone() else {
            let value = update_value(AccountUpdate {
                r#type: AccountUpdateType::Snapshot,
                state: signed_out_state(),
            });
            tokio::spawn(async move {
                let _ = sender.send(item(&stream_id, value));
                wait_until_cancelled(&token, &sender, &stream_id).await;
            });
            return cancellation;
        };
        tokio::spawn(async move {
            let (changes, mut receiver) = mpsc::unbounded_channel();
            let subscription = account.on_update(Arc::new(move |update| {
                let _ = changes.send(update);
            }));
            match account.state().await {
                Ok(state) => {
                    if sender
                        .send(item(
                            &stream_id,
                            update_value(AccountUpdate {
                                r#type: AccountUpdateType::Snapshot,
                                state,
                            }),
                        ))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(error) => {
                    let _ = sender.send(json!({
                        "type": "error",
                        "streamId": stream_id,
                        "error": {
                            "code": "account/storage",
                            "message": error.message,
                            "details": {},
                        },
                    }));
                    return;
                }
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        drop(subscription);
                        let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
                        return;
                    }
                    update = receiver.recv() => {
                        let Some(update) = update else {
                            return;
                        };
                        if sender
                            .send(item(&stream_id, update_value(update)))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        });
        cancellation
    }

    /// Open the `account/watchExpiry` stream.
    #[must_use]
    pub fn open_watch_expiry(
        &self,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> CancellationToken {
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        let Some(account) = self.account.clone() else {
            tokio::spawn(async move {
                wait_until_cancelled(&token, &sender, &stream_id).await;
            });
            return cancellation;
        };
        tokio::spawn(async move {
            let sender_for_expiry = sender.clone();
            let stream_id_for_expiry = stream_id.clone();
            let subscription = account.on_session_expired(Arc::new(move || {
                let _ = sender_for_expiry.send(json!({
                    "type": "item",
                    "streamId": stream_id_for_expiry,
                    "value": "session-expired",
                }));
            }));
            wait_until_cancelled(&token, &sender, &stream_id).await;
            drop(subscription);
        });
        cancellation
    }
}

impl AccountApi {
    fn open_authorization(&self, view: &AccountView) {
        let Some(attempt) = &view.attempt else {
            return;
        };
        if attempt.phase != SignInPhase::WaitingBrowser {
            return;
        }
        let Some(url) = &attempt.authorize_url else {
            return;
        };
        let mut opened = self
            .opened
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if opened.as_deref() == Some(attempt.id.as_str()) {
            return;
        }
        *opened = Some(attempt.id.clone());
        if let Some(opener) = &self.opener
            && let Err(error) = opener.open(url)
        {
            eprintln!("[account] {error}");
        }
    }
}

fn item(stream_id: &str, value: Value) -> Value {
    json!({ "type": "item", "streamId": stream_id, "value": value })
}

fn update_value(update: AccountUpdate) -> Value {
    serde_json::to_value(update).unwrap_or(Value::Null)
}

fn view_json(view: &AccountView) -> Value {
    serde_json::to_value(view).unwrap_or(Value::Null)
}

fn signed_out_state() -> AccountView {
    AccountView {
        status: dsh_account::AccountStatus::SignedOut,
        links: dsh_account::AccountLinks {
            usage_url: String::new(),
            top_up_url: String::new(),
        },
        attempt: None,
    }
}

fn client_metadata(args: &Map<String, Value>) -> AccountClientMetadata {
    let client = args.get("client");
    AccountClientMetadata {
        version: client
            .and_then(|value| value.get("version"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        locale: client
            .and_then(|value| value.get("locale"))
            .and_then(Value::as_str)
            .unwrap_or("en")
            .to_owned(),
        timezone_offset_seconds: client
            .and_then(|value| value.get("timezoneOffsetSeconds"))
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    }
}

fn account_failure(error: AccountError) -> RpcFailure {
    RpcFailure::new(
        format!("account/{}", error.code.as_str()),
        error.message,
        json!({}),
    )
}

async fn wait_until_cancelled(
    token: &CancellationToken,
    sender: &mpsc::UnboundedSender<Value>,
    stream_id: &str,
) {
    token.cancelled().await;
    let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_account::{NOT_HANDLED, SignInAttemptView};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn reads_signed_out_and_refuses_sign_in_without_a_service() {
        let api = AccountApi::unavailable();
        let state = api
            .call("account/getState", &Map::new())
            .await
            .expect("state");
        assert_eq!(state["status"], "signed-out");
        assert_eq!(state["attempt"], Value::Null);
        assert_eq!(
            api.call("account/getProfile", &Map::new())
                .await
                .expect("profile"),
            Value::Null
        );
        assert_eq!(
            api.call("account/hasRunningAccountTasks", &Map::new())
                .await
                .expect("tasks"),
            Value::Bool(false)
        );
        let sign_in = api
            .call("account/startSignIn", &Map::new())
            .await
            .expect_err("sign-in");
        assert_eq!(sign_in.code, "gateway/bad-request");
        let signed_out = api
            .call("account/signOut", &Map::new())
            .await
            .expect("sign-out");
        assert_eq!(signed_out["status"], "signed-out");
    }

    #[tokio::test]
    async fn watch_emits_the_signed_out_update() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = AccountApi::unavailable().open_watch("account-1", &sender);
        let value = receiver.recv().await.expect("baseline");
        assert_eq!(value["value"]["type"], "snapshot");
        assert_eq!(value["value"]["state"]["status"], "signed-out");
        cancellation.cancel();
        let end = receiver.recv().await.expect("end");
        assert_eq!(end["type"], "end");
    }

    #[derive(Default)]
    struct RecordingOpener {
        opened: Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    impl BrowserOpener for RecordingOpener {
        fn open(&self, url: &str) -> Result<(), String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.opened.lock().unwrap().push(url.to_owned());
            Ok(())
        }
    }

    #[test]
    fn opens_once_per_attempt_for_desktop() {
        let opener = Arc::new(RecordingOpener::default());
        let api = AccountApi {
            account: None,
            opener: Some(opener.clone()),
            opened: Arc::new(Mutex::new(None)),
        };
        let view = AccountView {
            status: dsh_account::AccountStatus::SignedOut,
            links: dsh_account::AccountLinks {
                usage_url: String::new(),
                top_up_url: String::new(),
            },
            attempt: Some(SignInAttemptView {
                id: "attempt-1".to_owned(),
                phase: SignInPhase::WaitingBrowser,
                authorize_url: Some("https://platform.deepseek.com/authorize".to_owned()),
                expires_at: None,
                error_code: None,
            }),
        };
        api.open_authorization(&view);
        api.open_authorization(&view);
        assert_eq!(opener.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            opener.opened.lock().unwrap().as_slice(),
            ["https://platform.deepseek.com/authorize"]
        );
    }

    #[tokio::test]
    async fn browser_callback_commits_the_account_grant() {
        use async_trait::async_trait;
        use dsh_account::{
            AccountConfig, AuthTransport, GrantStore, PlatformRequest, PlatformResponse,
            TransportError,
        };
        use dsh_credentials::{
            CredentialKey, CredentialRecord, CredentialRecordInfo, CredentialsError,
        };

        #[derive(Default)]
        struct Store {
            record: Mutex<Option<CredentialRecord>>,
        }

        impl GrantStore for Store {
            fn read_record(
                &self,
                _key: &CredentialKey,
            ) -> Result<Option<CredentialRecord>, CredentialsError> {
                Ok(self.record.lock().unwrap().clone())
            }

            fn describe_record(
                &self,
                _key: &CredentialKey,
            ) -> Result<CredentialRecordInfo, CredentialsError> {
                Ok(CredentialRecordInfo {
                    configured: self.record.lock().unwrap().is_some(),
                    kind: None,
                    writable: true,
                })
            }

            fn modify_record(
                &self,
                _key: &CredentialKey,
                mutate: &mut dyn FnMut(Option<&CredentialRecord>) -> Option<CredentialRecord>,
            ) -> Result<Option<CredentialRecord>, CredentialsError> {
                let mut slot = self.record.lock().unwrap();
                let next = mutate(slot.as_ref());
                *slot = next.clone();
                Ok(next)
            }

            fn delete_record(&self, _key: &CredentialKey) -> Result<(), CredentialsError> {
                *self.record.lock().unwrap() = None;
                Ok(())
            }
        }

        #[derive(Default)]
        struct FakeTransport {
            state: Mutex<Option<String>>,
        }

        #[async_trait]
        impl AuthTransport for FakeTransport {
            async fn execute(
                &self,
                request: PlatformRequest,
            ) -> Result<PlatformResponse, TransportError> {
                let body = request
                    .body
                    .as_deref()
                    .and_then(|body| serde_json::from_slice::<Value>(body).ok())
                    .unwrap_or(Value::Null);
                let payload = if request.url.ends_with("/auth_init") {
                    let state = body["state"].as_str().unwrap_or_default().to_owned();
                    *self.state.lock().unwrap() = Some(state.clone());
                    json!({
                        "code": 0,
                        "data": {
                            "biz_code": 0,
                            "biz_data": {
                                "authorize_url": format!("https://platform.deepseek.com/dsh/authorize?state={state}"),
                                "authorize_id": "auth-1",
                                "expires_in": 600,
                            },
                        },
                    })
                } else if request.url.ends_with("/auth_exchange") {
                    json!({
                        "code": 0,
                        "data": {
                            "biz_code": 0,
                            "biz_data": {
                                "token": "account-token-1",
                                "authorized_url": "https://platform.deepseek.com/dsh/authorized?ok=1",
                            },
                        },
                    })
                } else if request.url.ends_with("/users/logout") {
                    json!({ "code": 0, "data": { "biz_code": 0, "biz_data": {} } })
                } else if request.url.ends_with("/users/current") {
                    json!({ "code": 0, "data": { "biz_code": 0, "biz_data": {
                        "id": "user-1",
                        "email": "ada@example.com",
                        "id_profile": { "name": "Ada", "picture": "https://img/ada.png" },
                    } } })
                } else if request.url.ends_with("/get_user_summary") {
                    json!({ "code": 0, "data": { "biz_code": 0, "biz_data": {
                        "normal_wallets": [{ "currency": "CNY", "balance": "12.34" }],
                        "bonus_wallets": [],
                    } } })
                } else {
                    return Err(TransportError::new(format!("unexpected {}", request.url)));
                };
                Ok(PlatformResponse::new(
                    200,
                    serde_json::to_vec(&payload).unwrap_or_default(),
                ))
            }
        }

        let transport = Arc::new(FakeTransport::default());
        let account = Arc::new(
            DeepSeekAccount::mount(
                AccountConfig::default(),
                transport.clone(),
                Arc::new(Store::default()),
            )
            .expect("account"),
        );
        let opener = Arc::new(RecordingOpener::default());
        let api = AccountApi::with_service(account).with_opener(opener.clone());
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let cancellation = api.open_watch("account-1", &sender);
        let initial = receiver.recv().await.expect("initial");
        assert_eq!(initial["value"]["state"]["status"], "signed-out");
        let mut args = Map::new();
        args.insert(
            "client".to_owned(),
            json!({ "version": "1.0.0", "locale": "en", "timezoneOffsetSeconds": 0 }),
        );
        args.insert(
            "callbackOrigin".to_owned(),
            Value::String("http://127.0.0.1:1234".to_owned()),
        );
        args.insert(
            "loginSource".to_owned(),
            Value::String("desktop".to_owned()),
        );
        let view = api.call("account/startSignIn", &args).await.expect("start");
        assert_eq!(view["attempt"]["phase"], "waiting-browser");
        assert!(view["attempt"]["authorizeUrl"].is_string());
        assert_eq!(opener.calls.load(Ordering::SeqCst), 1);

        let state = transport.state.lock().unwrap().clone().expect("state");
        let reply = api
            .handle_callback("GET", &format!("/oauth/callback?state={state}&code=code-1"))
            .await;
        assert_eq!(reply.status, 302);
        let view = api
            .call("account/getState", &Map::new())
            .await
            .expect("state");
        assert_eq!(view["status"], "credential-stored");
        assert_eq!(view["attempt"]["phase"], "succeeded");
        let profile = api
            .call("account/getProfile", &args)
            .await
            .expect("profile");
        let mut live = false;
        for _ in 0..10 {
            let Some(item) =
                tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
                    .await
                    .ok()
                    .flatten()
            else {
                break;
            };
            if item["value"]["type"] == "credentials-changed" {
                assert_eq!(item["value"]["state"]["status"], "credential-stored");
                live = true;
                break;
            }
        }
        assert!(live, "the watch relays the committed credential");
        cancellation.cancel();
        assert_eq!(profile["status"], "ready");
        assert_eq!(profile["value"]["name"], "Ada");
        assert_eq!(profile["value"]["contact"], "ada@example.com");
        assert_eq!(profile["value"]["avatarUrl"], "https://img/ada.png");
        let balance = api
            .call("account/getBalance", &args)
            .await
            .expect("balance");
        assert_eq!(balance["status"], "ready");
        assert_eq!(balance["value"][0]["balance"], "12.34");
    }

    #[tokio::test]
    async fn callback_is_not_handled_without_a_service() {
        let reply = AccountApi::unavailable()
            .handle_callback("GET", "/oauth/callback?state=x&code=y")
            .await;
        assert_eq!(reply.status, NOT_HANDLED);
    }
}
