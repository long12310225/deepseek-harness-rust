//! One connector account operation at a time with trusted links and
//! credential-free failure reporting.
//!
//! Ports `packages/connector/cli-account/src/runtime.ts`.

use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::error::CliAccountError;
use crate::types::{
    CliAccountPerform, CliAccountView, CliCommandExecutor, CliCommandFailure, CliCommandResult,
    CliOperationOutcome, CliOperationResult, CliOperationView, CliRunOptions,
};

/// The registration fields, executor, and warning sink the runtime works with.
pub struct CliAccountRuntimeConfig<Account> {
    /// The plugin's short name, prefixing its errors and warnings.
    pub name: String,
    /// The account before the first check.
    pub account: Account,
    /// The operation a refresh starts.
    pub check: String,
    /// Plugin phases in which an operation may be cancelled.
    pub cancellable: Vec<String>,
    /// Hosts whose HTTPS links, and their subdomains' links, may reach the page.
    pub authorization_hosts: Vec<String>,
    /// Carries out one operation.
    pub perform: Arc<dyn CliAccountPerform<Account>>,
    /// Runs the plugin's CLI commands.
    pub executor: Arc<dyn CliCommandExecutor>,
    /// Receives contained observer failures and failed-operation records.
    pub warn: Arc<dyn Fn(String) + Send + Sync>,
}

/// One connector CLI account source.
pub struct CliAccountRuntime<Account> {
    inner: Arc<RuntimeInner<Account>>,
}

impl<Account> Clone for CliAccountRuntime<Account> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct RuntimeInner<Account> {
    name: String,
    check: String,
    cancellable: HashSet<String>,
    authorization_hosts: Vec<String>,
    perform: Arc<dyn CliAccountPerform<Account>>,
    executor: Arc<dyn CliCommandExecutor>,
    warn: Arc<dyn Fn(String) + Send + Sync>,
    state: Mutex<State<Account>>,
    listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    lifetime: CancellationToken,
}

struct State<Account> {
    account: Account,
    active: Option<Operation>,
    result: Option<CliOperationResult>,
}

struct Operation {
    id: String,
    kind: String,
    phase: String,
    cancellation: CancellationToken,
    authorization_url: Option<String>,
    failure: Option<CliCommandFailure>,
    done: Arc<Notify>,
}

/// What one running operation may do while it works.
pub struct CliOperationControl<Account> {
    inner: Arc<RuntimeInner<Account>>,
    operation_id: String,
}

impl<Account> CliAccountRuntime<Account>
where
    Account: Clone + Send + Sync + 'static,
{
    /// Build a runtime.
    #[must_use]
    pub fn new(config: CliAccountRuntimeConfig<Account>) -> Self {
        Self {
            inner: Arc::new(RuntimeInner {
                name: config.name,
                check: config.check,
                cancellable: config.cancellable.into_iter().collect(),
                authorization_hosts: config
                    .authorization_hosts
                    .into_iter()
                    .map(|host| host.to_ascii_lowercase())
                    .collect(),
                perform: config.perform,
                executor: config.executor,
                warn: config.warn,
                state: Mutex::new(State {
                    account: config.account,
                    active: None,
                    result: None,
                }),
                listeners: Mutex::new(Vec::new()),
                lifetime: CancellationToken::new(),
            }),
        }
    }

    /// Read the account, the active operation, and the last result.
    #[must_use]
    pub fn snapshot(&self) -> CliAccountView<Account> {
        let state = lock(&self.inner.state);
        CliAccountView {
            account: state.account.clone(),
            operation: state.active.as_ref().map(|operation| CliOperationView {
                id: operation.id.clone(),
                kind: operation.kind.clone(),
                phase: operation.phase.clone(),
                cancellable: self.inner.can_cancel(operation),
                authorization_url: operation.authorization_url.clone(),
            }),
            result: state.result.clone(),
        }
    }

    /// Replace the account the view reports and notify observers.
    pub fn publish(&self, account: Account) {
        {
            lock(&self.inner.state).account = account;
        }
        self.inner.notify_changed();
    }

    /// Start one operation.
    ///
    /// # Errors
    ///
    /// Another operation is active, or the runtime is disposed.
    pub fn start(&self, kind: &str) -> Result<String, CliAccountError> {
        if self.inner.lifetime.is_cancelled() {
            return Err(CliAccountError::disposed(&self.inner.name));
        }
        let (id, cancellation, done) = {
            let mut state = lock(&self.inner.state);
            if state.active.is_some() {
                return Err(CliAccountError::busy(&self.inner.name));
            }
            let id = Uuid::new_v4().to_string();
            let cancellation = CancellationToken::new();
            let done = Arc::new(Notify::new());
            state.active = Some(Operation {
                id: id.clone(),
                kind: kind.to_owned(),
                phase: "checking".to_owned(),
                cancellation: cancellation.clone(),
                authorization_url: None,
                failure: None,
                done: Arc::clone(&done),
            });
            state.result = None;
            (id, cancellation, done)
        };
        self.inner.notify_changed();
        let runtime = self.clone();
        let kind = kind.to_owned();
        let spawn_id = id.clone();
        tokio::spawn(async move {
            runtime.execute(spawn_id, kind, cancellation, done).await;
        });
        Ok(id)
    }

    /// Start a check unless an operation already runs or the runtime is disposed.
    pub fn refresh(&self) {
        if self.inner.lifetime.is_cancelled() {
            return;
        }
        if lock(&self.inner.state).active.is_some() {
            return;
        }
        let _ = self.start(&self.inner.check);
    }

    /// Cancel the named operation if its current phase is cancellable.
    pub async fn cancel(&self, id: &str) {
        let Some(done) = self.interrupt(id, true) else {
            return;
        };
        self.inner.notify_changed();
        wait_for_done(&self.inner, id, done).await;
    }

    /// Call `listener` after each change; the returned function stops it.
    pub fn observe(
        &self,
        listener: impl Fn() + Send + Sync + 'static,
    ) -> impl Fn() + Send + Sync + 'static {
        let listener: Arc<dyn Fn() + Send + Sync> = Arc::new(listener);
        lock(&self.inner.listeners).push(Arc::clone(&listener));
        let inner = Arc::clone(&self.inner);
        move || {
            lock(&inner.listeners).retain(|existing| !Arc::ptr_eq(existing, &listener));
        }
    }

    /// Refuse new work, cancel the active operation, wait, and dispose the
    /// executor.
    pub async fn dispose(&self) {
        self.inner.lifetime.cancel();
        let done = {
            let mut state = lock(&self.inner.state);
            state.active.as_mut().map(|operation| {
                operation.cancellation.cancel();
                operation.phase = "cancelling".to_owned();
                operation.authorization_url = None;
                Arc::clone(&operation.done)
            })
        };
        if let Some(done) = done {
            let id = self
                .snapshot()
                .operation
                .map_or_else(String::new, |operation| operation.id);
            self.inner.notify_changed();
            wait_for_done(&self.inner, &id, done).await;
        }
        self.inner.executor.dispose().await;
    }

    fn interrupt(&self, id: &str, require_cancellable: bool) -> Option<Arc<Notify>> {
        let mut state = lock(&self.inner.state);
        let operation = state.active.as_mut()?;
        if operation.id != id || operation.cancellation.is_cancelled() {
            return None;
        }
        if require_cancellable && !self.inner.can_cancel(operation) {
            return None;
        }
        operation.cancellation.cancel();
        operation.phase = "cancelling".to_owned();
        operation.authorization_url = None;
        Some(Arc::clone(&operation.done))
    }

    async fn execute(
        self,
        id: String,
        kind: String,
        cancellation: CancellationToken,
        done: Arc<Notify>,
    ) {
        let control = CliOperationControl {
            inner: Arc::clone(&self.inner),
            operation_id: id.clone(),
        };
        let result = self
            .inner
            .perform
            .perform(&kind, &control, &cancellation)
            .await;
        let (phase, failure) = {
            let state = lock(&self.inner.state);
            state
                .active
                .as_ref()
                .filter(|operation| operation.id == id)
                .map_or(("checking".to_owned(), None), |operation| {
                    (operation.phase.clone(), operation.failure.clone())
                })
        };
        let outcome = if cancellation.is_cancelled() {
            CliOperationOutcome::Cancelled
        } else if result.is_ok() {
            CliOperationOutcome::Succeeded
        } else {
            CliOperationOutcome::Failed
        };
        let failure = if outcome == CliOperationOutcome::Failed {
            failure
        } else {
            None
        };
        {
            let mut state = lock(&self.inner.state);
            state.result = Some(CliOperationResult {
                id: id.clone(),
                kind: kind.clone(),
                outcome,
                failure: failure.clone(),
            });
            state.active = None;
        }
        if outcome == CliOperationOutcome::Failed {
            (self.inner.warn)(format!(
                "{}: account operation failed: id={id} kind={kind} phase={phase} command={:?} exit={:?}",
                self.inner.name,
                failure.as_ref().map(|failure| failure.command.as_str()),
                failure.as_ref().and_then(|failure| failure.exit_code)
            ));
        }
        done.notify_waiters();
        self.inner.notify_changed();
    }
}

impl<Account> RuntimeInner<Account>
where
    Account: Clone + Send + Sync + 'static,
{
    fn can_cancel(&self, operation: &Operation) -> bool {
        operation.phase != "checking"
            && operation.phase != "cancelling"
            && self.cancellable.contains(&operation.phase)
    }

    fn notify_changed(&self) {
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> = lock(&self.listeners).clone();
        for listener in listeners {
            if std::panic::catch_unwind(AssertUnwindSafe(|| listener())).is_err() {
                (self.warn)(format!("{}: account observer failed", self.name));
            }
        }
    }
}

impl<Account> CliOperationControl<Account>
where
    Account: Clone + Send + Sync + 'static,
{
    /// Enter a phase and withdraw the current link.
    ///
    /// # Errors
    ///
    /// The operation was cancelled or is no longer active.
    pub fn stage(&self, phase: &str) -> Result<(), CliAccountError> {
        let mut state = lock(&self.inner.state);
        let Some(operation) = state.active.as_mut() else {
            return Err(CliAccountError::cancelled(&self.inner.name));
        };
        if operation.id != self.operation_id || operation.cancellation.is_cancelled() {
            return Err(CliAccountError::cancelled(&self.inner.name));
        }
        operation.phase = phase.to_owned();
        operation.authorization_url = None;
        drop(state);
        self.inner.notify_changed();
        Ok(())
    }

    /// Offer an HTTPS link on a trusted host; return whether the page shows it.
    pub fn offer(&self, value: &str) -> bool {
        let Ok(url) = Url::parse(value) else {
            return false;
        };
        if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        let trusted = self.inner.authorization_hosts.iter().any(|allowed| {
            host.eq_ignore_ascii_case(allowed)
                || host
                    .to_ascii_lowercase()
                    .ends_with(&format!(".{}", allowed.to_ascii_lowercase()))
        });
        if !trusted {
            return false;
        }
        let mut state = lock(&self.inner.state);
        let Some(operation) = state.active.as_mut() else {
            return false;
        };
        if operation.id != self.operation_id || operation.cancellation.is_cancelled() {
            return false;
        }
        operation.authorization_url = Some(url.as_str().to_owned());
        drop(state);
        self.inner.notify_changed();
        true
    }

    /// Run one command and record it as the operation's last failure.
    ///
    /// # Errors
    ///
    /// The executor's failure, such as executable lookup or spawn.
    pub async fn run(
        &self,
        command: &str,
        args: &[String],
        signal: &CancellationToken,
        options: CliRunOptions,
    ) -> Result<CliCommandResult, CliAccountError> {
        {
            let mut state = lock(&self.inner.state);
            if let Some(operation) = state.active.as_mut()
                && operation.id == self.operation_id
            {
                operation.failure = Some(CliCommandFailure {
                    command: command.to_owned(),
                    exit_code: None,
                });
            }
        }
        let result = self.inner.executor.run(args, signal, options).await;
        {
            let mut state = lock(&self.inner.state);
            if let Some(operation) = state.active.as_mut()
                && operation.id == self.operation_id
                && let Some(failure) = operation.failure.as_mut()
            {
                failure.exit_code = result.as_ref().ok().and_then(|result| result.exit_code);
            }
        }
        result
    }

    /// Replace the account the view reports and notify subscribers.
    pub fn publish(&self, account: Account) {
        {
            lock(&self.inner.state).account = account;
        }
        self.inner.notify_changed();
    }
}

async fn wait_for_done<Account>(inner: &Arc<RuntimeInner<Account>>, id: &str, done: Arc<Notify>) {
    loop {
        let notified = done.notified();
        let active = lock(&inner.state)
            .active
            .as_ref()
            .is_some_and(|operation| operation.id == id);
        if !active {
            return;
        }
        notified.await;
    }
}

/// List the last command of a failed operation with its exit code when it has
/// one.
#[must_use]
pub fn failure_details(failure: &CliCommandFailure) -> Vec<String> {
    failure.details()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
