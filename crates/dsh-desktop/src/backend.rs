//! Backend startup, readiness, containment, and quiescent teardown.
//!
//! Oracle: `apps/desktop/src/backend-controller.ts`. The shell owns exactly one
//! host lifetime at a time: a start attempt prepares the profile, spawns the
//! host, and publishes `ready`; an unexpected host failure publishes `error`
//! and stops the host without restarting it (restarting is the operator's
//! choice in the recovery dialog); a stop cancels a pending preparation or
//! startup and waits for the host to exit.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{Mutex as AsyncMutex, OnceCell};

/// Startup refused because the controller already closed.
pub const CLOSED: &str = "desktop backend is closed";

/// Startup refused because a stop is in progress.
pub const STOPPING: &str = "desktop backend is stopping";

/// Message of the aggregate failure that pairs a startup failure with its
/// cleanup failure (`desktop backend startup and cleanup failed`).
pub const AGGREGATE_STARTUP: &str = "desktop backend startup and cleanup failed";

/// Message of the aggregate failure that pairs a host failure with the failed
/// cleanup that followed it (`Desktop backend failed and could not stop`).
pub const AGGREGATE_STOP: &str = "Desktop backend failed and could not stop";

/// Backend availability presented by the shell window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendState {
    /// Preparing the profile or starting the host.
    Starting,
    /// The host accepts application requests.
    Ready,
    /// The last startup or host failure, rendered for the recovery dialog.
    Error {
        /// The rendered diagnostic.
        message: String,
    },
}

/// Child lifecycle the controller owns.
#[async_trait]
pub trait BackendHost: Send + Sync {
    /// Start the host and resolve once it accepts application requests.
    async fn start(&self) -> Result<(), String>;

    /// Stop the host and resolve once it exited.
    async fn stop(&self) -> Result<(), String>;
}

/// Receives every unexpected host failure.
pub type FailureSink = Box<dyn Fn(String) + Send + Sync>;

/// Allocates a host and routes its fatal failures to the supplied sink.
pub type HostFactory = Arc<dyn Fn(FailureSink) -> Arc<dyn BackendHost> + Send + Sync>;

/// Receives availability changes until the controller closes.
pub type StateSink = Arc<dyn Fn(&BackendState) + Send + Sync>;

/// One startup attempt.
#[derive(Default)]
struct Attempt {
    cancelled: AtomicBool,
    failure: Mutex<Option<String>>,
    host: Mutex<Option<Arc<dyn BackendHost>>>,
    cleanup: OnceCell<Result<(), String>>,
}

impl std::fmt::Debug for Attempt {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Attempt")
            .field("cancelled", &self.cancelled.load(Ordering::SeqCst))
            .field(
                "has_host",
                &self.host.lock().map(|host| host.is_some()).unwrap_or(false),
            )
            .finish_non_exhaustive()
    }
}

impl Attempt {
    /// Stop the attempt's host exactly once; every caller awaits the same
    /// outcome.
    async fn cleanup(&self) -> Result<(), String> {
        let host = self
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.cleanup
            .get_or_init(move || async move {
                match host {
                    Some(host) => host.stop().await,
                    None => Ok(()),
                }
            })
            .await
            .clone()
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn take_failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Serializes retries and prevents hosts from outliving a closed window.
pub struct BackendController {
    inner: Mutex<Inner>,
    /// Serializes attempts so two callers cannot prepare and spawn at once.
    attempts: AsyncMutex<()>,
    closed: AtomicBool,
    create_host: HostFactory,
    publish: StateSink,
}

struct Inner {
    state: BackendState,
    attempt: Option<Arc<Attempt>>,
    stopping: bool,
}

/// Pair a failure with its cleanup failure the way `AggregateError` renders.
#[must_use]
pub fn aggregate(message: &str, failure: &str, cleanup: &str) -> String {
    format!("{message}\n{failure}\n{cleanup}")
}

impl BackendController {
    /// Create the controller.
    ///
    /// `create_host` allocates a host and routes its fatal failures to the
    /// sink; `publish` receives every availability change until the controller
    /// closes.
    #[must_use]
    pub fn new(create_host: HostFactory, publish: StateSink) -> Self {
        Self {
            inner: Mutex::new(Inner {
                state: BackendState::Starting,
                attempt: None,
                stopping: false,
            }),
            attempts: AsyncMutex::new(()),
            closed: AtomicBool::new(false),
            create_host,
            publish,
        }
    }

    /// Current availability, including the last startup or host failure.
    #[must_use]
    pub fn state(&self) -> BackendState {
        self.lock().state.clone()
    }

    /// The host available to application requests; absent during startup and
    /// teardown.
    #[must_use]
    pub fn host(&self) -> Option<Arc<dyn BackendHost>> {
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        let inner = self.lock();
        if inner.stopping || inner.state != BackendState::Ready {
            return None;
        }
        inner
            .attempt
            .as_ref()
            .filter(|attempt| !attempt.is_cancelled())
            .and_then(|attempt| {
                attempt
                    .host
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            })
    }

    /// Prepare the profile and start one host; a concurrent caller waits for
    /// the running attempt instead of spawning a second host.
    ///
    /// # Errors
    ///
    /// Rejects on preparation, startup, or cleanup failure, and when the
    /// controller is closed or stopping.
    pub async fn start<F>(self: &Arc<Self>, prepare: F) -> Result<(), String>
    where
        F: Future<Output = Result<(), String>>,
    {
        if self.closed.load(Ordering::SeqCst) {
            return Err(CLOSED.to_owned());
        }
        {
            let inner = self.lock();
            if inner.stopping {
                return Err(STOPPING.to_owned());
            }
            if inner.state == BackendState::Ready {
                return Ok(());
            }
        }
        let _gate = self.attempts.lock().await;
        // A concurrent caller may have finished the attempt while we waited.
        if self.closed.load(Ordering::SeqCst) {
            return Err(CLOSED.to_owned());
        }
        {
            let inner = self.lock();
            if inner.stopping {
                return Err(STOPPING.to_owned());
            }
            if inner.state == BackendState::Ready {
                return Ok(());
            }
        }
        // A failed attempt whose host has not exited must finish exiting before
        // another host starts.
        let previous = self.lock().attempt.clone();
        if let Some(previous) = previous
            && let Err(error) = previous.cleanup().await
        {
            return Err(error);
        }
        let attempt = Arc::new(Attempt::default());
        {
            let mut inner = self.lock();
            inner.attempt = Some(Arc::clone(&attempt));
            inner.state = BackendState::Starting;
        }
        self.emit(&BackendState::Starting);
        if let Err(error) = prepare.await {
            return Err(self.finish_failure(&attempt, error).await);
        }
        if attempt.is_cancelled() {
            return Ok(());
        }
        let host = {
            let weak = Arc::downgrade(self);
            let attempt_for_sink = Arc::clone(&attempt);
            (self.create_host)(Box::new(move |error| {
                if let Some(controller) = weak.upgrade() {
                    controller.fail(&attempt_for_sink, error);
                }
            }))
        };
        *attempt
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&host));
        if let Err(error) = host.start().await {
            return Err(self.finish_failure(&attempt, error).await);
        }
        let (failure, ready) = {
            let mut inner = self.lock();
            let failure = attempt.take_failure();
            let ready = failure.is_none() && !attempt.is_cancelled();
            if ready {
                inner.state = BackendState::Ready;
            }
            (failure, ready)
        };
        if let Some(failure) = failure {
            return Err(self.finish_failure(&attempt, failure).await);
        }
        if ready {
            self.publish(&BackendState::Ready);
        }
        Ok(())
    }

    /// Stop pending preparation and the host before allowing another start.
    ///
    /// # Errors
    ///
    /// Rejects when the host cleanup failed.
    pub async fn stop(&self) -> Result<(), String> {
        let (attempt, publish_starting) = {
            let mut inner = self.lock();
            inner.stopping = true;
            let publish_starting = !self.closed.load(Ordering::SeqCst);
            if publish_starting {
                inner.state = BackendState::Starting;
            }
            (inner.attempt.clone(), publish_starting)
        };
        if publish_starting {
            self.emit(&BackendState::Starting);
        }
        let cleanup = match &attempt {
            Some(attempt) => {
                attempt.cancel();
                attempt.cleanup().await
            }
            None => Ok(()),
        };
        // Join any in-flight attempt: it observes the cancellation and returns.
        drop(self.attempts.lock().await);
        {
            let mut inner = self.lock();
            let finished = match (&inner.attempt, &attempt) {
                (Some(current), Some(attempt)) => Arc::ptr_eq(current, attempt),
                _ => false,
            };
            if finished {
                inner.attempt = None;
            }
            inner.stopping = false;
        }
        cleanup
    }

    /// Permanently prevent startup and suppress further availability
    /// notifications.
    ///
    /// # Errors
    ///
    /// Rejects when the host cleanup failed.
    pub async fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::SeqCst);
        self.stop().await
    }

    /// Route one unexpected host failure.
    ///
    /// A failure while the host is still starting is recorded and rethrown by
    /// the pending start; a failure after readiness publishes `error` and
    /// stops the host without restarting it.
    fn fail(self: &Arc<Self>, attempt: &Arc<Attempt>, error: String) {
        let inner = self.lock();
        let current = inner
            .attempt
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, attempt));
        if !current || attempt.is_cancelled() {
            return;
        }
        *attempt
            .failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error.clone());
        if inner.state != BackendState::Ready {
            return;
        }
        attempt.cancel();
        drop(inner);
        self.emit(&BackendState::Error {
            message: error.clone(),
        });
        let controller = Arc::clone(self);
        let attempt = Arc::clone(attempt);
        tokio::spawn(async move {
            if let Err(cleanup) = attempt.cleanup().await {
                controller.emit(&BackendState::Error {
                    message: aggregate(AGGREGATE_STOP, &error, &cleanup),
                });
            }
        });
    }

    /// Record and publish one availability change unless the controller closed
    /// meanwhile.
    fn emit(&self, state: &BackendState) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        self.lock().state = state.clone();
        self.publish(state);
    }

    /// Publish one availability change whose state the caller already stored.
    fn publish(&self, state: &BackendState) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        (self.publish)(state);
    }

    /// Clean up a failed attempt and record its error state.
    async fn finish_failure(&self, attempt: &Arc<Attempt>, failure: String) -> String {
        let was_cancelled = attempt.is_cancelled();
        attempt.cancel();
        let failure = match attempt.cleanup().await {
            Ok(()) => failure,
            Err(cleanup) if cleanup == failure => failure,
            Err(cleanup) => aggregate(AGGREGATE_STARTUP, &failure, &cleanup),
        };
        if !was_cancelled {
            self.emit(&BackendState::Error {
                message: failure.clone(),
            });
        }
        failure
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    /// Test-side half of one created host.
    #[derive(Default)]
    struct Connection {
        started: AsyncMutex<Option<UnboundedReceiver<()>>>,
        ready: AsyncMutex<Option<UnboundedSender<Result<(), String>>>>,
        stopping: AsyncMutex<Option<UnboundedReceiver<()>>>,
        exited: AsyncMutex<Option<UnboundedSender<Result<(), String>>>>,
    }

    struct HarnessHost {
        started: UnboundedSender<()>,
        ready: AsyncMutex<Option<UnboundedReceiver<Result<(), String>>>>,
        stopping: UnboundedSender<()>,
        exited: AsyncMutex<Option<UnboundedReceiver<Result<(), String>>>>,
    }

    #[async_trait]
    impl BackendHost for HarnessHost {
        async fn start(&self) -> Result<(), String> {
            let _ = self.started.send(());
            match self.ready.lock().await.take() {
                Some(mut ready) => ready
                    .recv()
                    .await
                    .unwrap_or_else(|| Err("start aborted".to_owned())),
                None => Ok(()),
            }
        }

        async fn stop(&self) -> Result<(), String> {
            let _ = self.stopping.send(());
            match self.exited.lock().await.take() {
                Some(mut exited) => exited.recv().await.unwrap_or(Ok(())),
                None => Ok(()),
            }
        }
    }

    struct Harness {
        controller: Arc<BackendController>,
        connections: Arc<Mutex<Vec<Arc<Connection>>>>,
        failures: Arc<Mutex<Vec<FailureSink>>>,
        states: Arc<Mutex<Vec<BackendState>>>,
        creates: Arc<AtomicUsize>,
    }

    impl Harness {
        fn new() -> Arc<Self> {
            let states = Arc::new(Mutex::new(Vec::<BackendState>::new()));
            let failures = Arc::new(Mutex::new(Vec::<FailureSink>::new()));
            let creates = Arc::new(AtomicUsize::new(0));
            let connections = Arc::new(Mutex::new(Vec::<Arc<Connection>>::new()));
            let factory: HostFactory = {
                let failures = Arc::clone(&failures);
                let creates = Arc::clone(&creates);
                let connections = Arc::clone(&connections);
                Arc::new(move |sink| {
                    let (started_tx, started_rx) = unbounded_channel();
                    let (ready_tx, ready_rx) = unbounded_channel();
                    let (stopping_tx, stopping_rx) = unbounded_channel();
                    let (exited_tx, exited_rx) = unbounded_channel();
                    failures.lock().unwrap().push(sink);
                    creates.fetch_add(1, Ordering::SeqCst);
                    connections.lock().unwrap().push(Arc::new(Connection {
                        started: AsyncMutex::new(Some(started_rx)),
                        ready: AsyncMutex::new(Some(ready_tx)),
                        stopping: AsyncMutex::new(Some(stopping_rx)),
                        exited: AsyncMutex::new(Some(exited_tx)),
                    }));
                    Arc::new(HarnessHost {
                        started: started_tx,
                        ready: AsyncMutex::new(Some(ready_rx)),
                        stopping: stopping_tx,
                        exited: AsyncMutex::new(Some(exited_rx)),
                    }) as Arc<dyn BackendHost>
                })
            };
            let publish_states = Arc::clone(&states);
            let publish: StateSink =
                Arc::new(move |state| publish_states.lock().unwrap().push(state.clone()));
            let controller = Arc::new(BackendController::new(factory, publish));
            Arc::new(Self {
                controller,
                connections,
                failures,
                states,
                creates,
            })
        }

        /// Wait until host `index` was created and return its test-side half.
        async fn connection(&self, index: usize) -> Arc<Connection> {
            for _ in 0..2_000 {
                if let Some(connection) = self.connections.lock().unwrap().get(index) {
                    return Arc::clone(connection);
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            panic!("host {index} was never created");
        }

        /// Wait until host `index` entered `start`.
        async fn pending(&self, index: usize) {
            let connection = self.connection(index).await;
            let mut receiver = connection
                .started
                .lock()
                .await
                .take()
                .expect("host start channel");
            receiver.recv().await.expect("host started");
        }

        /// Wait until host `index` entered `stop`.
        async fn pending_stop(&self, index: usize) {
            let connection = self.connection(index).await;
            let mut receiver = connection
                .stopping
                .lock()
                .await
                .take()
                .expect("host stop channel");
            receiver.recv().await.expect("host stopping");
        }

        /// Settle host `index` readiness.
        async fn ready(&self, index: usize, result: Result<(), String>) {
            let connection = self.connection(index).await;
            let sender = connection
                .ready
                .lock()
                .await
                .take()
                .expect("host ready channel");
            sender.send(result).expect("host awaits readiness");
        }

        /// Settle host `index` exit.
        async fn exited(&self, index: usize, result: Result<(), String>) {
            let connection = self.connection(index).await;
            let sender = connection
                .exited
                .lock()
                .await
                .take()
                .expect("host exit channel");
            sender.send(result).expect("host awaits exit");
        }

        fn fail(&self, index: usize, error: &str) {
            // The sink only touches the controller's own state, so calling it
            // under the harness lock cannot re-enter this lock.
            let failures = self.failures.lock().unwrap();
            (failures[index])(error.to_owned());
        }

        fn states(&self) -> Vec<BackendState> {
            self.states.lock().unwrap().clone()
        }

        fn creates(&self) -> usize {
            self.creates.load(Ordering::SeqCst)
        }
    }

    #[tokio::test]
    async fn shares_preparation_and_startup_between_concurrent_retries() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let prepared = Arc::new(AtomicUsize::new(0));
        let prepare_counter = Arc::clone(&prepared);
        let start = tokio::spawn(async move {
            controller
                .start(async move {
                    prepare_counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .await
        });
        harness.pending(0).await;
        assert!(harness.controller.host().is_none());
        assert_eq!(harness.states(), vec![BackendState::Starting]);
        harness.ready(0, Ok(())).await;
        start.await.expect("join").expect("start");
        assert_eq!(prepared.load(Ordering::SeqCst), 1);
        assert!(harness.controller.host().is_some());
        // A second start joins the ready attempt without preparing again.
        harness
            .controller
            .start(async { panic!("prepare must not run again") })
            .await
            .expect("second start");
        assert_eq!(harness.creates(), 1);
        harness.exited(0, Ok(())).await;
        harness.controller.close().await.expect("close");
    }

    #[tokio::test]
    async fn waits_for_pending_preparation_on_close_and_never_spawns_afterward() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let (preparing_tx, preparing_rx) = tokio::sync::oneshot::channel::<()>();
        let (prepared_tx, prepared_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let start = tokio::spawn(async move {
            controller
                .start(async move {
                    let _ = preparing_tx.send(());
                    prepared_rx.await.unwrap_or(Ok(()))
                })
                .await
        });
        preparing_rx.await.expect("preparing");
        let close_controller = Arc::clone(&harness.controller);
        let close = tokio::spawn(async move { close_controller.close().await });
        tokio::task::yield_now().await;
        assert!(
            !close.is_finished(),
            "close waits for the pending preparation"
        );
        prepared_tx.send(Ok(())).expect("prepared");
        start
            .await
            .expect("join")
            .expect("cancelled start resolves");
        close.await.expect("join").expect("close");
        assert_eq!(harness.creates(), 0);
        assert_eq!(harness.states(), vec![BackendState::Starting]);
        let error = harness
            .controller
            .start(async { Ok(()) })
            .await
            .expect_err("a closed controller refuses startup");
        assert_eq!(error, "desktop backend is closed");
    }

    #[tokio::test]
    async fn stops_a_pending_host_once_and_waits_for_startup_and_exit_on_close() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let start = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        harness.pending(0).await;
        let close_controller = Arc::clone(&harness.controller);
        let close = tokio::spawn(async move { close_controller.close().await });
        harness.pending_stop(0).await;
        harness.ready(0, Err("stopped".to_owned())).await;
        harness.exited(0, Ok(())).await;
        let error = start
            .await
            .expect("join")
            .expect_err("the cancelled startup reports its host failure");
        assert_eq!(error, "stopped");
        close.await.expect("join").expect("close");
        assert_eq!(harness.states(), vec![BackendState::Starting]);
        assert!(harness.controller.host().is_none());
    }

    #[tokio::test]
    async fn publishes_preparation_errors_and_permits_retry() {
        let harness = Harness::new();
        let error = harness
            .controller
            .start(async { Err("invalid profile".to_owned()) })
            .await
            .expect_err("preparation failed");
        assert_eq!(error, "invalid profile");
        assert_eq!(
            harness.controller.state(),
            BackendState::Error {
                message: "invalid profile".to_owned()
            }
        );
        assert_eq!(harness.creates(), 0);
        let controller = Arc::clone(&harness.controller);
        let start = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        harness.pending(0).await;
        harness.ready(0, Ok(())).await;
        start.await.expect("join").expect("retry");
        assert_eq!(harness.controller.state(), BackendState::Ready);
        harness.exited(0, Ok(())).await;
        harness.controller.close().await.expect("close");
    }

    #[tokio::test]
    async fn cleans_up_a_failed_startup_before_rejecting_and_shows_the_actual_failure() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let start = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        harness.pending(0).await;
        harness.ready(0, Err("plugin failed".to_owned())).await;
        harness.pending_stop(0).await;
        harness.exited(0, Ok(())).await;
        let error = start.await.expect("join").expect_err("startup failed");
        assert_eq!(error, "plugin failed");
        assert_eq!(
            harness.controller.state(),
            BackendState::Error {
                message: "plugin failed".to_owned()
            }
        );
        harness.controller.close().await.expect("close");
    }

    #[tokio::test]
    async fn waits_for_failed_ready_host_cleanup_before_preparing_a_retry() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let start = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        harness.pending(0).await;
        harness.ready(0, Ok(())).await;
        start.await.expect("join").expect("start");
        harness.fail(0, "transport failed");
        assert_eq!(
            harness.controller.state(),
            BackendState::Error {
                message: "transport failed".to_owned()
            }
        );
        assert!(harness.controller.host().is_none());
        harness.pending_stop(0).await;
        let prepared = Arc::new(AtomicUsize::new(0));
        let prepare_counter = Arc::clone(&prepared);
        let retry_controller = Arc::clone(&harness.controller);
        let retry = tokio::spawn(async move {
            retry_controller
                .start(async move {
                    prepare_counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .await
        });
        tokio::task::yield_now().await;
        assert_eq!(
            prepared.load(Ordering::SeqCst),
            0,
            "the failed host must exit before the retry prepares"
        );
        harness.exited(0, Ok(())).await;
        harness.pending(1).await;
        harness.ready(1, Ok(())).await;
        retry.await.expect("join").expect("retry");
        assert_eq!(prepared.load(Ordering::SeqCst), 1);
        assert_eq!(harness.creates(), 2);
        harness.exited(1, Ok(())).await;
        harness.controller.close().await.expect("close");
    }

    #[tokio::test]
    async fn does_not_publish_ready_when_the_host_fails_as_readiness_settles() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let start = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        harness.pending(0).await;
        harness.ready(0, Ok(())).await;
        harness.fail(0, "immediate failure");
        harness.pending_stop(0).await;
        harness.exited(0, Ok(())).await;
        let error = start.await.expect("join").expect_err("readiness failed");
        assert_eq!(error, "immediate failure");
        assert_eq!(
            harness.states(),
            vec![
                BackendState::Starting,
                BackendState::Error {
                    message: "immediate failure".to_owned()
                }
            ]
        );
        harness.controller.close().await.expect("close");
    }

    #[tokio::test]
    async fn ignores_failure_callbacks_caused_by_an_intentional_stop() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let start = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        harness.pending(0).await;
        harness.ready(0, Ok(())).await;
        start.await.expect("join").expect("start");
        let stop_controller = Arc::clone(&harness.controller);
        let stop = tokio::spawn(async move { stop_controller.stop().await });
        harness.pending_stop(0).await;
        harness.fail(0, "stopped");
        let error = harness
            .controller
            .start(async { Ok(()) })
            .await
            .expect_err("a stopping controller refuses startup");
        assert_eq!(error, "desktop backend is stopping");
        assert_eq!(harness.controller.state(), BackendState::Starting);
        harness.exited(0, Ok(())).await;
        stop.await.expect("join").expect("stop");
        let retry_controller = Arc::clone(&harness.controller);
        let retry = tokio::spawn(async move { retry_controller.start(async { Ok(()) }).await });
        harness.pending(1).await;
        harness.ready(1, Ok(())).await;
        retry.await.expect("join").expect("retry");
        assert_eq!(harness.creates(), 2);
        harness.exited(1, Ok(())).await;
        harness.controller.close().await.expect("close");
    }

    #[tokio::test]
    async fn propagates_cleanup_failure_and_never_overlaps_the_remaining_host() {
        let harness = Harness::new();
        let controller = Arc::clone(&harness.controller);
        let start = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        harness.pending(0).await;
        harness.ready(0, Ok(())).await;
        start.await.expect("join").expect("start");
        harness.fail(0, "fatal");
        harness.pending_stop(0).await;
        harness
            .exited(0, Err("child did not exit".to_owned()))
            .await;
        let first = harness
            .controller
            .start(async { Ok(()) })
            .await
            .expect_err("the remaining host blocks the retry");
        assert_eq!(first, "child did not exit");
        let second = harness
            .controller
            .start(async { Ok(()) })
            .await
            .expect_err("the remaining host still blocks the retry");
        assert_eq!(second, "child did not exit");
        assert_eq!(harness.creates(), 1);
        let close = harness
            .controller
            .close()
            .await
            .expect_err("close reports the cleanup failure");
        assert_eq!(close, "child did not exit");
    }
}
