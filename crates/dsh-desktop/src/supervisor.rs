//! The in-process web host supervisor.
//!
//! The oracle spawns the Web host as an Electron Node-mode child and supervises
//! it over IPC (`apps/desktop/src/host-process.ts` +
//! `apps/desktop-host/src/index.ts`): the child reports `ready` with its URL,
//! the shell navigates the window there, and a child exit becomes the fatal
//! failure the recovery dialog reports. The Rust port runs the same host
//! in-process, so this module supplies the same lifecycle over
//! [`dsh_web::start_server`] and [`dsh_web::WebServerHandle`]:
//!
//! * `start` serves the vendored client over an ephemeral loopback port and
//!   returns the address; the shell navigates to
//!   [`dsh_web::WebServerHandle::entry_url`], which carries the launch token.
//! * `stop` cancels the server and awaits its task.
//! * A health watch reports the host as stopped when `/api/health` stops
//!   answering, which is the in-process equivalent of the child exit the
//!   oracle observes.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use dsh_web::{WebAuth, WebServerConfig, WebServerHandle};

use crate::backend::{
    BackendController, BackendHost, BackendState, FailureSink, HostFactory, StateSink,
};
use crate::host::{exit_message, is_owned_host_url};

/// Interval between health probes while the host runs.
pub const HEALTH_INTERVAL_MS: u64 = 5_000;

/// Consecutive failed probes that report the host as stopped.
pub const HEALTH_FAILURES: u32 = 2;

/// Deadline of one health probe.
pub const HEALTH_PROBE_TIMEOUT_MS: u64 = 2_000;

/// Path the host answers without a credential.
pub const HEALTH_PATH: &str = "/api/health";

/// The refusal when the vendored client is not built.
#[must_use]
pub fn missing_frontend(static_dir: &Path) -> String {
    format!(
        "dsh desktop: vendored frontend missing at {} (run the wave 0 vendoring step)",
        static_dir.display()
    )
}

/// Launch configuration of the in-process host.
#[derive(Clone, Debug)]
pub struct WebHostConfig {
    /// The built client directory.
    pub static_dir: PathBuf,
    /// The private launch token the window's entry URL carries.
    pub launch_token: String,
    /// Bind address; port 0 picks an ephemeral port.
    pub bind: SocketAddr,
}

impl WebHostConfig {
    /// A loopback configuration serving `static_dir` under one launch token.
    #[must_use]
    pub fn loopback(static_dir: impl Into<PathBuf>, launch_token: impl Into<String>) -> Self {
        Self {
            static_dir: static_dir.into(),
            launch_token: launch_token.into(),
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        }
    }

    /// Serve one explicit address instead of an ephemeral port.
    #[must_use]
    pub fn bind(mut self, bind: SocketAddr) -> Self {
        self.bind = bind;
        self
    }
}

/// The current attempt's failure sink, shared so the health watch can report.
type SharedReporter = Arc<dyn Fn(String) + Send + Sync>;

/// One running host's addresses, shared with the shell window.
#[derive(Clone, Default)]
pub struct HostAddress {
    inner: Arc<Mutex<Option<Served>>>,
    /// The current attempt's failure sink; the health watch reports through it.
    reporter: Arc<Mutex<Option<SharedReporter>>>,
}

impl std::fmt::Debug for HostAddress {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostAddress")
            .field(
                "served",
                &self
                    .inner
                    .lock()
                    .map(|inner| inner.is_some())
                    .unwrap_or(false),
            )
            .finish_non_exhaustive()
    }
}

/// The addresses one host lifetime answers on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Served {
    addr: SocketAddr,
    entry_url: String,
    origin: String,
}

impl HostAddress {
    /// Record a freshly served host.
    fn publish(&self, addr: SocketAddr, entry_url: String, origin: String) {
        *self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Served {
            addr,
            entry_url,
            origin,
        });
    }

    /// Forget the host once it stopped.
    fn clear(&self) {
        *self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// The bound address, once listening.
    #[must_use]
    pub fn addr(&self) -> Option<SocketAddr> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|served| served.addr)
    }

    /// The URL the window navigates to, carrying the launch token.
    #[must_use]
    pub fn entry_url(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|served| served.entry_url.clone())
    }

    /// The origin later requests are relative to.
    #[must_use]
    pub fn origin(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|served| served.origin.clone())
    }

    /// Route one host failure to the current attempt's controller.
    pub fn report(&self, message: String) {
        let reporter = self
            .reporter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(reporter) = reporter {
            reporter(message);
        }
    }
}

/// One in-process host lifetime.
pub struct WebHost {
    config: WebHostConfig,
    handle: Mutex<Option<WebServerHandle>>,
    failure: FailureSink,
    address: HostAddress,
}

impl std::fmt::Debug for WebHost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WebHost")
            .field("config", &self.config)
            .field("listening", &self.address.addr().is_some())
            .finish_non_exhaustive()
    }
}

impl WebHost {
    /// Create one host lifetime; `failure` receives the in-process crash
    /// diagnostic and `address` publishes the served URLs.
    #[must_use]
    pub fn new(config: WebHostConfig, failure: FailureSink, address: HostAddress) -> Self {
        let shared: SharedReporter = Arc::from(failure);
        {
            let mut reporter = address
                .reporter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *reporter = Some(Arc::clone(&shared));
        }
        Self {
            config,
            handle: Mutex::new(None),
            failure: Box::new(move |message| shared(message)),
            address,
        }
    }

    /// The bound address, once listening.
    #[must_use]
    pub fn addr(&self) -> Option<SocketAddr> {
        self.address.addr()
    }

    /// The URL the window navigates to, carrying the launch token.
    #[must_use]
    pub fn entry_url(&self) -> Option<String> {
        self.address.entry_url()
    }

    /// The host's origin.
    #[must_use]
    pub fn origin(&self) -> Option<String> {
        self.address.origin()
    }

    /// Report the host as stopped; the supervisor routes this to the controller
    /// and the recovery dialog.
    pub fn report_stopped(&self) {
        (self.failure)(exit_message(None, ""));
    }
}

#[async_trait]
impl BackendHost for WebHost {
    async fn start(&self) -> Result<(), String> {
        if self
            .handle
            .lock()
            .map(|handle| handle.is_some())
            .unwrap_or(false)
        {
            return Ok(());
        }
        if !self.config.static_dir.join("index.html").is_file() {
            return Err(missing_frontend(&self.config.static_dir));
        }
        let mut config = WebServerConfig::loopback(
            self.config.static_dir.clone(),
            WebAuth::LaunchToken(self.config.launch_token.clone()),
        );
        config.bind = self.config.bind;
        let handle = dsh_web::start_server(config).await?;
        if !is_owned_host_url(&handle.url()) {
            // A host that answers anything outside loopback never gets a
            // window; the port refuses it instead of navigating to it.
            let error = format!(
                "dsh desktop: host served an unowned address {}",
                handle.url()
            );
            handle.shutdown().await;
            return Err(error);
        }
        let addr = handle.addr();
        let entry_url = handle.entry_url().to_owned();
        let origin = handle.url();
        *self
            .handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
        self.address.publish(addr, entry_url, origin);
        Ok(())
    }

    async fn stop(&self) -> Result<(), String> {
        let handle = self
            .handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.address.clear();
        match handle {
            Some(handle) => {
                handle.shutdown().await;
                Ok(())
            }
            None => Ok(()),
        }
    }
}
/// Probe `/api/health` over loopback; true when the host answers 200.
pub async fn probe_health(addr: SocketAddr) -> bool {
    let Ok(mut stream) = tokio::net::TcpStream::connect(addr).await else {
        return false;
    };
    let request = format!(
        "GET {HEALTH_PATH} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: */*\r\n\r\n"
    );
    if tokio::io::AsyncWriteExt::write_all(&mut stream, request.as_bytes())
        .await
        .is_err()
    {
        return false;
    }
    let mut response = Vec::new();
    let read = tokio::time::timeout(
        Duration::from_millis(HEALTH_PROBE_TIMEOUT_MS),
        tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut response),
    )
    .await;
    if read.is_err() {
        return false;
    }
    let text = String::from_utf8_lossy(&response);
    text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/1.0 200")
}

/// The host plus the controller that owns its lifecycle.
pub struct WebHostSupervisor {
    controller: Arc<BackendController>,
    address: HostAddress,
}

impl WebHostSupervisor {
    /// Build the supervisor and its controller.
    ///
    /// `on_failure` receives every unexpected host failure as the rendered
    /// diagnostic, which the shell routes to the recovery dialog.
    #[must_use]
    pub fn new(
        config: WebHostConfig,
        publish: StateSink,
        on_failure: impl Fn(String) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let address = HostAddress::default();
        let factory_address = address.clone();
        let on_failure: Arc<dyn Fn(String) + Send + Sync> = Arc::new(on_failure);
        let factory: HostFactory = Arc::new(move |sink| {
            let routed = Arc::clone(&on_failure);
            let forwarding: FailureSink = Box::new(move |message| {
                sink(message.clone());
                routed(message);
            });
            Arc::new(WebHost::new(
                config.clone(),
                forwarding,
                factory_address.clone(),
            )) as Arc<dyn BackendHost>
        });
        let controller = Arc::new(BackendController::new(factory, publish));
        Arc::new(Self {
            controller,
            address,
        })
    }

    /// The controller owning the host lifecycle.
    #[must_use]
    pub fn controller(&self) -> &Arc<BackendController> {
        &self.controller
    }

    /// The shared address of the current host lifetime.
    #[must_use]
    pub fn address(&self) -> &HostAddress {
        &self.address
    }

    /// The URL the window should load, once the host is ready.
    #[must_use]
    pub fn entry_url(&self) -> Option<String> {
        self.address.entry_url()
    }

    /// The host's origin, once ready.
    #[must_use]
    pub fn origin(&self) -> Option<String> {
        self.address.origin()
    }

    /// Current availability.
    #[must_use]
    pub fn state(&self) -> BackendState {
        self.controller.state()
    }

    /// Report the running host as stopped, the way the health watch does when
    /// `/api/health` stops answering.
    ///
    /// The report travels through the current attempt's failure sink, so the
    /// controller publishes its error state and the recovery dialog sees the
    /// same message it would see for a child exit.
    pub fn report_stopped(&self) {
        self.address.report(exit_message(None, ""));
    }
}

/// Timing of the health watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HealthWatchConfig {
    /// Interval between probes.
    pub interval_ms: u64,
    /// Consecutive failures that report the host as stopped.
    pub failures: u32,
}

impl Default for HealthWatchConfig {
    fn default() -> Self {
        Self {
            interval_ms: HEALTH_INTERVAL_MS,
            failures: HEALTH_FAILURES,
        }
    }
}

/// Watch one running host; reports a stopped host after `config.failures`
/// consecutive failed probes.
///
/// The watch ends when `cancelled` resolves, which the shell does when the host
/// stops intentionally, so an intentional stop never looks like a crash.
pub async fn watch_health(
    addr: SocketAddr,
    config: HealthWatchConfig,
    report: impl FnOnce() + Send,
    cancelled: impl std::future::Future<Output = ()>,
) {
    let mut failures = 0u32;
    tokio::pin!(cancelled);
    loop {
        tokio::select! {
            () = &mut cancelled => return,
            () = tokio::time::sleep(Duration::from_millis(config.interval_ms)) => {}
        }
        if probe_health(addr).await {
            failures = 0;
            continue;
        }
        failures += 1;
        if failures >= config.failures {
            report();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::StateSink;
    use std::sync::atomic::AtomicUsize;

    fn static_dir() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temp dir");
        std::fs::write(directory.path().join("index.html"), "<!doctype html>").expect("index");
        directory
    }

    fn publish() -> StateSink {
        Arc::new(|_state: &BackendState| {})
    }

    #[tokio::test]
    async fn serves_the_vendored_client_and_hands_off_the_entry_url() {
        let directory = static_dir();
        let config = WebHostConfig::loopback(directory.path(), "token-value");
        let host = WebHost::new(config, Box::new(|_| {}), HostAddress::default());
        host.start().await.expect("start");
        let entry = host.entry_url().expect("entry url");
        assert!(entry.starts_with("http://127.0.0.1:"));
        assert!(entry.contains("?token=token-value"), "{entry}");
        assert_eq!(
            host.origin().expect("origin"),
            format!("http://{}", host.addr().expect("address"))
        );
        let addr = host.addr().expect("address");
        assert!(probe_health(addr).await, "the host answers /api/health");
        host.stop().await.expect("stop");
        assert!(host.entry_url().is_none());
    }

    #[tokio::test]
    async fn refuses_to_start_without_the_vendored_client() {
        let directory = tempfile::tempdir().expect("temp dir");
        let config = WebHostConfig::loopback(directory.path(), "token");
        let host = WebHost::new(config, Box::new(|_| {}), HostAddress::default());
        let error = host.start().await.expect_err("missing frontend");
        assert!(error.starts_with("dsh desktop: vendored frontend missing at "));
        assert!(error.ends_with("(run the wave 0 vendoring step)"));
    }

    #[tokio::test]
    async fn stops_an_idle_host_without_error() {
        let directory = static_dir();
        let host = WebHost::new(
            WebHostConfig::loopback(directory.path(), "token"),
            Box::new(|_| {}),
            HostAddress::default(),
        );
        host.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn the_watch_reports_a_host_that_stopped_answering() {
        // A port nothing listens on fails every probe.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        drop(listener);
        let reported = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&reported);
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            watch_health(
                addr,
                HealthWatchConfig {
                    interval_ms: 10,
                    failures: 2,
                },
                move || {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                },
                async {
                    let _ = cancel_rx.await;
                },
            )
            .await;
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while reported.load(std::sync::atomic::Ordering::SeqCst) == 0
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(reported.load(std::sync::atomic::Ordering::SeqCst), 1);
        drop(cancel_tx);
    }

    #[test]
    fn a_supervisor_exposes_the_host_and_controller() {
        let directory = static_dir();
        let supervisor = WebHostSupervisor::new(
            WebHostConfig::loopback(directory.path(), "token"),
            publish(),
            |_| {},
        );
        assert_eq!(supervisor.state(), BackendState::Starting);
        assert!(supervisor.entry_url().is_none());
        assert!(Arc::strong_count(supervisor.controller()) >= 1);
        // Reporting a stopped host before an attempt exists reaches nobody and
        // changes nothing.
        supervisor.report_stopped();
        assert_eq!(supervisor.state(), BackendState::Starting);
    }

    #[tokio::test]
    async fn a_stopped_host_is_reported_through_the_failure_sink() {
        let directory = static_dir();
        let reported = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&reported);
        let supervisor = WebHostSupervisor::new(
            WebHostConfig::loopback(directory.path(), "token"),
            publish(),
            move |message| sink.lock().unwrap().push(message),
        );
        let controller = Arc::clone(supervisor.controller());
        let started = tokio::spawn(async move { controller.start(async { Ok(()) }).await });
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while supervisor.entry_url().is_none() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        started.await.expect("join").expect("start");
        assert_eq!(supervisor.state(), BackendState::Ready);
        supervisor.report_stopped();
        assert_eq!(
            supervisor.state(),
            BackendState::Error {
                message: "dsh desktop host stopped".to_owned()
            }
        );
        assert_eq!(
            reported.lock().unwrap().as_slice(),
            ["dsh desktop host stopped"]
        );
        let _ = supervisor.controller().close().await;
    }
}
