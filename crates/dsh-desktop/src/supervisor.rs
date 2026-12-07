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
use dsh_web::{EventHub, WebAuth, WebServerConfig, WebServerHandle};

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

/// The Harness version the product host reports and the sidecar preflight checks.
const PRODUCT_VERSION: &str = dsh_host::profile::PRODUCT_VERSION;

/// The default sidecar and web-profile bootstrap the desktop owns.
///
/// `DSH_SIDECAR_ENTRY`/`DSH_PROFILE_DIR` still override this (a developer
/// escape hatch); otherwise the desktop creates/upgrades
/// `$DSH_HOME/profiles/web`, installs missing bundles when `install` is set, and
/// starts the bridge from `entry`.
#[derive(Clone, Debug)]
pub struct DesktopSidecar {
    /// Absolute sidecar entry (`sidecar/plugin-host/dist/index.js`).
    pub entry: PathBuf,
    /// Node executable; omission uses `SidecarConfig`'s `DSH_NODE`/`node`.
    pub node: Option<PathBuf>,
    /// Package manager used to install missing bundles.
    pub pnpm: Option<PathBuf>,
    /// Harness home whose `profiles/web` the desktop owns.
    pub home: PathBuf,
    /// Install missing bundles before starting the bridge.
    pub install: bool,
    /// Harness product version the bundles and preflight use.
    pub version: String,
}

impl DesktopSidecar {
    /// Build the bootstrap for one entry and home.
    #[must_use]
    pub fn new(entry: impl Into<PathBuf>, home: impl Into<PathBuf>) -> Self {
        Self {
            entry: entry.into(),
            node: std::env::var_os("DSH_SIDECAR_NODE").map(PathBuf::from),
            pnpm: std::env::var_os("DSH_PNPM").map(PathBuf::from),
            home: home.into(),
            install: std::env::var("DSH_BOOTSTRAP_INSTALL").is_ok_and(|value| value == "1"),
            version: PRODUCT_VERSION.to_owned(),
        }
    }

    /// Use the Harness-installed Node/pnpm runtime when the environment did
    /// not name one.
    ///
    /// The official installer drops a portable Node and pnpm under
    /// `$DSH_HOME/dsh-runtimes`; a PATH `node` may be absent or a version-manager
    /// shim, so the desktop prefers the runtime for the sidecar and for the
    /// profile bootstrap.
    #[must_use]
    pub fn with_harness_runtime(mut self) -> Self {
        if let Some(runtime) = harness_runtime(&self.home) {
            if self.node.is_none() {
                self.node = Some(runtime.node);
            }
            if self.pnpm.is_none() {
                self.pnpm = Some(runtime.pnpm);
            }
        }
        self
    }

    /// Ensure the owned web profile carries the product bundles before the host
    /// starts.
    ///
    /// Failures are logged and leave the profile as-is; the host's normal
    /// `missing packages` degradation still applies, so a network failure never
    /// replaces the shell with the recovery page.
    pub fn provision(&self) {
        if std::env::var_os(dsh_plugin_bridge::startup::SIDECAR_ENTRY_ENV).is_some()
            || std::env::var_os(dsh_plugin_bridge::startup::PROFILE_DIR_ENV).is_some()
        {
            return;
        }
        let Some(runtime) = harness_runtime(&self.home) else {
            return;
        };
        let profile = match dsh_host::profile::ensure_profile(
            &self.home,
            dsh_host::profile::WEB_PROFILE_NAME,
            dsh_host::profile::WEB_PROFILE_BUNDLES,
        ) {
            Ok(profile) => profile,
            Err(error) => {
                eprintln!("dsh desktop: web profile bootstrap failed: {error}");
                return;
            }
        };
        let missing = dsh_host::profile::missing_packages(
            &profile,
            &dsh_host::profile::web_profile_prerequisites(),
        );
        let peers = dsh_host::profile::missing_peers(&profile);
        if missing.is_empty() && peers.is_empty() {
            return;
        }
        let pnpm = self.pnpm.as_deref().unwrap_or(&runtime.pnpm);
        let node_bin = self
            .node
            .as_deref()
            .and_then(Path::parent)
            .map_or_else(|| runtime.node_bin.clone(), Path::to_path_buf);
        if !peers.is_empty() {
            // A lock written with `autoInstallPeers: false` keeps the peer
            // closure out; drop it so the install re-resolves against the
            // upgraded workspace.
            let _ = std::fs::remove_file(profile.join("pnpm-lock.yaml"));
        }
        let result = if missing.is_empty() {
            eprintln!(
                "dsh desktop: reconciling web profile peers {}",
                peers.join(", ")
            );
            dsh_host::profile::install_profile(&profile, pnpm, Some(&node_bin))
        } else {
            eprintln!(
                "dsh desktop: installing web profile packages {}",
                missing.join(", ")
            );
            let specs: Vec<String> = dsh_host::profile::WEB_PROFILE_INSTALL
                .iter()
                .map(|package| (*package).to_owned())
                .collect();
            dsh_host::profile::install_bundles(
                &profile,
                &specs,
                &self.version,
                pnpm,
                Some(&node_bin),
            )
        };
        if let Err(error) = result {
            eprintln!("dsh desktop: web profile install failed: {error}");
        }
    }

    /// Write a `pnpm` launcher that runs the Harness runtime's package manager.
    ///
    /// The profile's own plugin-manager package (and pnpm's build scripts) call
    /// a bare `pnpm`; on Windows that name often resolves to a version-manager
    /// shim or nothing at all. This directory is prepended to the sidecar's
    /// `PATH`, so the same runtime Node and pnpm entry script serve every
    /// install. Returns the directory to add to `PATH`.
    #[must_use]
    pub fn ensure_pnpm_wrapper(&self) -> Option<PathBuf> {
        let node = self.node.as_deref()?;
        let pnpm = self.pnpm.as_deref()?;
        let script = pnpm
            .extension()
            .is_some_and(|extension| extension == "cjs" || extension == "mjs" || extension == "js");
        if !script {
            return None;
        }
        let bin = self.home.join(".dsh-desktop").join("bin");
        std::fs::create_dir_all(&bin).ok()?;
        let path = bin.join(if cfg!(windows) { "pnpm.cmd" } else { "pnpm" });
        let content = if cfg!(windows) {
            format!(
                "@echo off\r\n\"{}\" \"{}\" %*\r\n",
                node.display(),
                pnpm.display()
            )
        } else {
            format!(
                "#!/bin/sh\nexec \"{}\" \"{}\" \"$@\"\n",
                node.display(),
                pnpm.display()
            )
        };
        if std::fs::read_to_string(&path).ok().as_deref() != Some(content.as_str()) {
            std::fs::write(&path, content).ok()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
        }
        Some(bin)
    }
}

/// The portable Node/pnpm runtime the Harness installer drops under a home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessRuntime {
    /// Node executable.
    pub node: PathBuf,
    /// Directory containing the Node executable.
    pub node_bin: PathBuf,
    /// pnpm's Node entry script (`pnpm.cjs`).
    pub pnpm: PathBuf,
}

/// Find the Harness-installed runtime under `$DSH_HOME/dsh-runtimes`.
#[must_use]
pub fn harness_runtime(home: &Path) -> Option<HarnessRuntime> {
    let mut runtimes: Vec<PathBuf> = std::fs::read_dir(home.join("dsh-runtimes"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    runtimes.sort();
    runtimes.into_iter().find_map(|runtime| {
        let deps = runtime.join("dependencies");
        let node_bin = deps.join("node").join("bin");
        let node = node_bin.join(if cfg!(windows) { "node.exe" } else { "node" });
        let pnpm = deps.join("pnpm").join("bin").join("pnpm.cjs");
        (node.is_file() && pnpm.is_file()).then_some(HarnessRuntime {
            node,
            node_bin,
            pnpm,
        })
    })
}

fn bootstrap_is_fatal(message: &str) -> bool {
    !message.contains("missing packages")
}

/// Start the sidecar from the environment override or the desktop bootstrap.
async fn start_bridge(
    sidecar: Option<&DesktopSidecar>,
) -> Result<Option<Arc<dsh_plugin_bridge::PluginBridge>>, String> {
    if std::env::var_os(dsh_plugin_bridge::startup::SIDECAR_ENTRY_ENV).is_some() {
        return dsh_plugin_bridge::start_from_env(PRODUCT_VERSION).await;
    }
    let Some(sidecar) = sidecar else {
        return Ok(None);
    };
    let owned = sidecar.clone();
    let profile = tokio::task::spawn_blocking(move || {
        let node_bin = owned
            .node
            .as_deref()
            .and_then(|node| node.parent())
            .map(std::path::Path::to_path_buf);
        dsh_host::profile::bootstrap_web_profile(
            &owned.home,
            &owned.version,
            owned.pnpm.as_deref(),
            node_bin.as_deref(),
            owned.install,
        )
    })
    .await
    .map_err(|error| format!("profile bootstrap task failed: {error}"))??;
    let mut config = dsh_plugin_bridge::SidecarConfig::new(&sidecar.entry);
    if let Some(node) = &sidecar.node {
        config.node = node.clone();
    }
    config.harness_version = sidecar.version.clone();
    config = config.with_home(sidecar.home.clone());
    prepend_profile_bin(&mut config, &profile.dir);
    if let Some(pnpm) = &sidecar.pnpm {
        config
            .env
            .push(("DSH_PNPM".to_owned(), pnpm.to_string_lossy().into_owned()));
    }
    if let Some(node) = &sidecar.node
        && let Some(bin) = node.parent()
    {
        prepend_env_path(&mut config, bin);
    }
    if let Some(bin) = sidecar.ensure_pnpm_wrapper() {
        prepend_env_path(&mut config, &bin);
    }
    let reference = dsh_plugin_bridge::ProfileRef {
        name: dsh_host::profile::WEB_PROFILE_NAME.to_owned(),
        home: Some(sidecar.home.to_string_lossy().into_owned()),
        dir: Some(profile.dir.to_string_lossy().into_owned()),
        overlays: Vec::new(),
    };
    dsh_plugin_bridge::PluginBridge::start(&config, reference)
        .await
        .map(|bridge| Some(Arc::new(bridge)))
        .map_err(|error| format!("plugins: {error}"))
}

/// The wrapped DeepSeek base URL the billion-context proxy advertises.
///
/// billion-context starts a compression proxy and points `bili dsh` at
/// `${origin}/bili/https://api.deepseek.com`. Applying the same base to the
/// product runner keeps context compaction and the Context panel in sync.
fn billion_context_base(rows: &[dsh_plugin_bridge::IndexInjectionRow]) -> Option<String> {
    let origin = rows.iter().find_map(|row| match row {
        dsh_plugin_bridge::IndexInjectionRow::Global { name, value } if name == "__BILI__" => value
            .get("origin")
            .and_then(serde_json::Value::as_str)
            .filter(|origin| !origin.is_empty()),
        _ => None,
    })?;
    let upstream = dsh_llm_deepseek::DEFAULT_BASE_URL.trim_end_matches('/');
    Some(format!("{origin}/bili/{upstream}"))
}

/// Convert the sidecar's index rows into the web host's injection type.
fn web_index_injections(bridge: &dsh_plugin_bridge::PluginBridge) -> Vec<dsh_web::IndexInjection> {
    dsh_host::index_injections(bridge.index_injections())
}

/// Put the web profile's local bins ahead of the inherited PATH.
///
/// Profile plugins re-invoke the CLI (`dsh plugin ...`) during an install; on
/// the desktop the sidecar's PATH is the launcher's PATH, which has no `dsh`
/// binary. The profile installs the CLI as `node_modules/.bin/dsh`, so leading
/// with that directory makes the market's install child resolve it.
fn prepend_profile_bin(
    config: &mut dsh_plugin_bridge::SidecarConfig,
    profile_dir: &std::path::Path,
) {
    let bin_dir = profile_dir.join("node_modules").join(".bin");
    let has_cli = ["dsh", "dsh.cmd", "dsh.ps1", "dsh.exe"]
        .iter()
        .any(|name| bin_dir.join(name).is_file());
    if has_cli {
        prepend_env_path(config, &bin_dir);
    }
}

/// Prepend `dir` to the sidecar's `PATH`, keeping an entry already set here.
fn prepend_env_path(config: &mut dsh_plugin_bridge::SidecarConfig, dir: &std::path::Path) {
    let mut paths = vec![dir.to_path_buf()];
    if let Some((_, existing)) = config.env.iter().find(|(key, _)| key == "PATH") {
        paths.extend(std::env::split_paths(existing));
    } else if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    if let Ok(path) = std::env::join_paths(paths) {
        config.env.retain(|(key, _)| key != "PATH");
        config
            .env
            .push(("PATH".to_owned(), path.to_string_lossy().into_owned()));
    }
}

/// The per-user Harness home (`$DSH_HOME`, else `~/.dsh`).
#[must_use]
pub fn default_host_home() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DSH_HOME") {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".dsh"))
}

/// Whether the per-user Harness home has a DeepSeek model API key.
///
/// The desktop onboarding's `dshOnboarding.hasApiKey` reads this fact so an
/// API-key login completes the introduction without the account sign-in.
#[must_use]
pub fn onboarding_has_api_key() -> bool {
    default_host_home().is_some_and(|home| {
        dsh_host::resolve_credential(&home, dsh_account::DEEPSEEK_API_KEY_REF).is_some()
    })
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
    /// The Harness home whose settings, credentials, and plugins the host
    /// serves; omission starts the static/auth-only shell.
    pub host_home: Option<PathBuf>,
    /// The desktop-owned sidecar/web-profile bootstrap; omission (without the
    /// environment override) serves the vendor client modules only.
    pub sidecar: Option<DesktopSidecar>,
}

impl WebHostConfig {
    /// A loopback configuration serving `static_dir` under one launch token.
    #[must_use]
    pub fn loopback(static_dir: impl Into<PathBuf>, launch_token: impl Into<String>) -> Self {
        Self {
            static_dir: static_dir.into(),
            launch_token: launch_token.into(),
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            host_home: None,
            sidecar: None,
        }
    }

    /// Compose the product services over one Harness home.
    #[must_use]
    pub fn with_host_home(mut self, home: Option<PathBuf>) -> Self {
        self.host_home = home;
        self
    }

    /// Start the sidecar from the desktop-owned web-profile bootstrap.
    #[must_use]
    pub fn with_sidecar(mut self, sidecar: Option<DesktopSidecar>) -> Self {
        self.sidecar = sidecar;
        self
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

/// Adapter that reports the Models page's request-time `MISSING_CREDENTIAL`
/// failure, so a Session can exist (and the automation surface can load)
/// before an API key is stored. The oracle raises the same refusal at request
/// time rather than refusing to create the Session.
struct MissingCredentialAdapter {
    provider: String,
    failure: dsh_types::LlmFailure,
}

#[async_trait]
impl dsh_llm::LlmAdapter for MissingCredentialAdapter {
    fn provider(&self) -> &str {
        &self.provider
    }

    async fn stream(
        &self,
        _options: dsh_llm::GenerateOptions,
    ) -> Result<
        dsh_llm::BoxStream<Result<dsh_llm::StreamChunk, dsh_types::LlmFailure>>,
        dsh_types::LlmFailure,
    > {
        Err(self.failure.clone())
    }
}

/// One in-process host lifetime.
/// A live turn runner for the desktop chat surface.
struct ProductTurnRunner {
    home: PathBuf,
    reference: String,
    provider: String,
    model: String,
    system: String,
    /// Model base URL, when a plugin such as billion-context rewrote it.
    base_url: Option<String>,
    bridge: Option<Arc<dsh_plugin_bridge::PluginBridge>>,
    questions: Arc<dsh_host::BrowserQuestionChannel>,
    hub: std::sync::OnceLock<Arc<EventHub>>,
    cancellations: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, tokio_util::sync::CancellationToken>>,
    >,
    active: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

struct ActiveTurnGuard {
    active: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    cancellations: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, tokio_util::sync::CancellationToken>>,
    >,
    session: String,
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.session);
        self.cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.session);
    }
}

fn selected_model(handle: &dsh_session::SessionHandle) -> Option<(String, String)> {
    handle
        .snapshot()
        .events
        .iter()
        .rev()
        .find(|event| event.event_type == "model/selection")
        .and_then(|event| {
            let provider = event.data.get("provider")?.as_str()?.to_owned();
            let model = event.data.get("model")?.as_str()?.to_owned();
            (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
        })
}

/// The model the Models page saved for new Sessions.
///
/// A fresh Session has no `model/selection` event; the first turn has to use
/// the same default the selector displayed, or its `request/header` records a
/// route the catalog does not offer and the selector appears cleared.
fn stored_default_model(home: &std::path::Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(home.join("storages/model-default.json")).ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    let provider = value.get("provider")?.as_str()?.to_owned();
    let model = value.get("model")?.as_str()?.to_owned();
    (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
}

/// The Tencent Meeting plugin's managed CLI and downloaded guide, when installed.
///
/// The plugin normally teaches the model these paths through its sidecar
/// `cliAccounts` section. The Rust agent does not compose that section, so a
/// Session otherwise asks for API keys or tries to log in again even though the
/// CLI is already signed in.
fn tencent_meeting_context(home: &std::path::Path) -> Option<String> {
    let profile = home.join("profiles/web");
    if !profile
        .join("node_modules/@deepseek-ai/dsh-tencent-meeting")
        .is_dir()
    {
        return None;
    }
    let executable = tencent_meeting_executable(&profile)?;
    let guide = tencent_meeting_guide(home)?;
    Some(format!(
        "\n\n## Tencent Meeting plugin\nThe Tencent Meeting plugin is installed. Run its CLI by absolute path `{}`; never install another `tmeet`. Before the first business command, read `{}`. The CLI sign-in is shared with the user's terminal; do not request API keys, AppID, or AppSecret.\n",
        executable.display(),
        guide.display()
    ))
}

fn tencent_meeting_executable_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("tmeet-macOS-AppleSilicon"),
        ("macos", "x86_64") => Some("tmeet-macOS-Intel"),
        ("linux", "aarch64") => Some("tmeet-Linux-ARM64"),
        ("linux", "x86_64") => Some("tmeet-Linux-x86_64"),
        ("windows", "x86_64") => Some("tmeet-Windows-x86_64.exe"),
        _ => None,
    }
}

fn tencent_meeting_executable(profile: &std::path::Path) -> Option<std::path::PathBuf> {
    let name = tencent_meeting_executable_name()?;
    let path = profile
        .join("node_modules/@tencentcloud/tmeet/dist")
        .join(name);
    path.is_file().then_some(path)
}

fn tencent_meeting_guide(home: &std::path::Path) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(home.join("cache/tencent-meeting")).ok()?;
    for entry in entries.flatten() {
        let path = entry.path().join("skills/tmeet-skill/SKILL.md");
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

impl ProductTurnRunner {
    fn spawn_inner(
        &self,
        handle: dsh_session::SessionHandle,
        cursor: u64,
        prompt: Option<(Vec<serde_json::Value>, serde_json::Value)>,
    ) {
        let session_key = handle.header().id.to_string();
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.contains(&session_key) {
                drop(active);
                if let Some((input, source)) = prompt {
                    let id = source
                        .get("rpcId")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("queued")
                        .to_owned();
                    let message = serde_json::json!({
                        "role": "user",
                        "id": id,
                        "content": input,
                        "source": source,
                    });
                    if let Ok(mut inbox) = dsh_host::Inbox::from_handle(handle)
                        && let Err(error) = inbox.append(dsh_host::InboxTarget::NextTurn, message)
                    {
                        eprintln!("[host] inbox: {error}");
                    }
                }
                return;
            }
            active.insert(session_key.clone());
        }
        let home = self.home.clone();
        let reference = self.reference.clone();
        // The Session header owns the chosen workspace; the process cwd is only
        // a fallback for a Session created without one (CLI cases).
        let cwd = handle
            .header()
            .cwd
            .as_deref()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let (provider, model, mut seed) =
            match selected_model(&handle).or_else(|| stored_default_model(&self.home)) {
                Some((provider, model)) => {
                    let seed = dsh_system_prompt::SystemPromptBuilder::new()
                        .persona(&model)
                        .environment(&cwd.to_string_lossy())
                        .render();
                    (provider, model, seed)
                }
                None => (
                    self.provider.clone(),
                    self.model.clone(),
                    self.system.clone(),
                ),
            };
        if let Some(section) = tencent_meeting_context(&self.home) {
            seed.push_str(&section);
        }
        let bridge = self.bridge.clone();
        let base_url = self.base_url.clone();
        let questions = Arc::clone(&self.questions);
        let hub = self.hub.get().cloned();
        let session_id = handle.header().id.to_string();
        let cancel = tokio_util::sync::CancellationToken::new();
        self.cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.clone(), cancel.clone());
        let cancellations = std::sync::Arc::clone(&self.cancellations);
        let active = std::sync::Arc::clone(&self.active);
        tokio::spawn(async move {
            let _guard = ActiveTurnGuard {
                active,
                cancellations: std::sync::Arc::clone(&cancellations),
                session: session_id.clone(),
            };
            // Resolve the key per turn: the Models page can store a credential
            // after the host started, and the oracle uses it without a restart.
            let adapter: Arc<dyn dsh_llm::LlmAdapter> = match runner_adapter(
                &home,
                &reference,
                &provider,
                base_url.as_deref(),
                Some(&session_id),
                &model,
            ) {
                Ok(adapter) => adapter,
                Err(failure) => Arc::new(MissingCredentialAdapter {
                    provider: provider.clone(),
                    failure,
                }),
            };
            let permission = handle
                .latest_event_data("permission/preset")
                .and_then(|data| {
                    data.get("preset")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                });
            let permissions =
                match dsh_cli::permission::PermissionSetup::resolve(permission.as_deref(), None) {
                    Ok(permissions) => permissions,
                    Err(error) => {
                        eprintln!("[host] permissions: {error}");
                        return;
                    }
                };
            // Pin the first turn's selection so the picker's projection exists
            // before the user opens it.
            if permission.is_none()
                && let Err(error) = permissions.record(&handle)
            {
                eprintln!("[host] permissions: {error}");
            }
            let sandbox = match permissions.sandbox(&cwd, &[]) {
                Ok(sandbox) => sandbox,
                Err(error) => {
                    eprintln!("[host] sandbox: {error}");
                    return;
                }
            };
            let fs = match sandbox.filesystem(&cwd, &[]) {
                Ok(fs) => fs,
                Err(error) => {
                    eprintln!("[host] filesystem: {error}");
                    return;
                }
            };
            let shell_sandbox = dsh_cli::wiring::ShellSandbox::from_setup(
                &sandbox,
                Arc::clone(&permissions.approval),
            );
            let mut pipeline = permissions.pipeline;
            if let Err(error) = dsh_cli::spill::mount_from_env(&mut pipeline) {
                eprintln!("[host] spill: {error}");
            }
            let pipeline = Arc::new(pipeline);
            let skills_root = cwd.join(".kilo/skills");
            let selection = match dsh_cli::wiring::SurfaceSelection::from_env() {
                Ok(selection) => selection,
                Err(error) => {
                    eprintln!("[host] surface selection: {error}");
                    return;
                }
            };
            let surface = match dsh_cli::wiring::compose_selected(
                dsh_cli::wiring::SurfaceRequest {
                    adapter: Arc::clone(&adapter),
                    bridge,
                    bridge_owned: false,
                    pipeline: Arc::clone(&pipeline),
                    fs,
                    shell_sandbox,
                    jobs: Arc::new(dsh_jobs::JobRegistry::new()),
                    skills_root: &skills_root,
                    cwd: &cwd,
                    provider: &provider,
                    model: &model,
                    session: handle.clone(),
                    root_agent_id: format!("agent-{}", handle.header().id),
                    system: seed,
                },
                selection,
            )
            .await
            {
                Ok(surface) => surface,
                Err(error) => {
                    eprintln!("[host] tools: {error}");
                    return;
                }
            };
            surface
                .registry
                .remove(dsh_interaction::ASK_USER_QUESTION_TOOL);
            let question_channel: Arc<dyn dsh_interaction::QuestionChannel> = questions.clone();
            if let Err(error) = dsh_interaction::register_tools_with(
                surface.registry.as_ref(),
                Arc::new(dsh_interaction::QuestionService::with_channel(
                    question_channel,
                )),
                dsh_interaction::AskUserConfig {
                    mode: dsh_interaction::AskUserMode::Timed,
                    timeout: -1,
                },
            ) {
                eprintln!("[host] ask tool: {error}");
                return;
            }
            let is_prompt = prompt.is_some();
            let (input, source) = match prompt {
                Some((input, source)) => (input, source),
                None => (Vec::new(), serde_json::Value::Null),
            };
            let handle_for_turns = handle.clone();
            let mut first = true;
            loop {
                let context = dsh_host::runner::TurnContext {
                    adapter: Arc::clone(&adapter),
                    provider: provider.clone(),
                    model: model.clone(),
                    system: Some(surface.system.clone()),
                    registry: Arc::clone(&surface.registry),
                    pipeline: Arc::clone(&surface.pipeline),
                    working_dir: cwd.clone(),
                    handle: handle_for_turns.clone(),
                    cursor: if first {
                        cursor
                    } else {
                        dsh_host::cursor_of(&handle_for_turns)
                    },
                    input: if first { input.clone() } else { Vec::new() },
                    source: if first {
                        source.clone()
                    } else {
                        serde_json::Value::Null
                    },
                    cancel: cancel.clone(),
                    hub: hub.clone(),
                    manager: Some(Arc::clone(&surface.manager)),
                };
                if first && is_prompt {
                    dsh_host::run_turn(context).await;
                } else {
                    dsh_host::run_continuation(context).await;
                }
                first = false;
                let pending = dsh_host::Inbox::from_handle(handle_for_turns.clone())
                    .map(|inbox| inbox.has_pending())
                    .unwrap_or(false);
                if !pending {
                    break;
                }
            }
            surface.dispose().await;
        });
    }
}

impl dsh_host::TurnRunner for ProductTurnRunner {
    fn attach(&self, hub: Arc<EventHub>) {
        let _ = self.hub.set(hub);
    }

    fn cancel(&self, session_id: &str) {
        if let Some(cancel) = self
            .cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
        {
            cancel.cancel();
        }
    }

    fn spawn(
        &self,
        handle: dsh_session::SessionHandle,
        cursor: u64,
        input: Vec<serde_json::Value>,
        source: serde_json::Value,
    ) {
        self.spawn_inner(handle, cursor, Some((input, source)));
    }

    fn spawn_continuation(&self, handle: dsh_session::SessionHandle, cursor: u64) {
        self.spawn_inner(handle, cursor, None);
    }
}

fn runner_route(described: &serde_json::Value) -> (String, String, String) {
    let namespace = described["namespaces"].as_array().and_then(|namespaces| {
        namespaces
            .iter()
            .find(|namespace| namespace["ns"] == "llm-deepseek")
            .or_else(|| {
                namespaces.iter().find(|namespace| {
                    namespace["ns"]
                        .as_str()
                        .is_some_and(|ns| ns.starts_with("llm-"))
                })
            })
    });
    let provider = namespace
        .and_then(|namespace| namespace["ns"].as_str())
        .and_then(|ns| ns.strip_prefix("llm-"))
        .map(str::to_owned)
        .or_else(|| std::env::var("DEEPSEEK_PROVIDER").ok())
        .unwrap_or_else(|| "deepseek".to_owned());
    let model = namespace
        .and_then(|namespace| namespace["value"]["models"][0].as_str())
        .map(str::to_owned)
        .or_else(|| std::env::var("DEEPSEEK_MODEL").ok())
        .unwrap_or_else(|| "deepseek-chat".to_owned());
    let reference = namespace
        .and_then(|namespace| namespace["value"]["apiKeyEnv"].as_str())
        .map(str::to_owned)
        .or_else(|| std::env::var("DEEPSEEK_API_KEY_REF").ok())
        .unwrap_or_else(|| "DEEPSEEK_API_KEY".to_owned());
    (provider, model, reference)
}

/// Headers billion-context needs to bind a model request to a DSH session.
fn bili_plugin_headers(
    plugin_base_url: Option<&str>,
    conversation: Option<&str>,
    model: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut headers = std::collections::BTreeMap::new();
    if let Some(conversation) = conversation
        && plugin_base_url.is_some()
    {
        headers.insert("x-bili-plugin".to_owned(), "dsh".to_owned());
        headers.insert(
            "x-bili-plugin-conversation".to_owned(),
            conversation.to_owned(),
        );
        headers.insert("x-bili-plugin-model".to_owned(), model.to_owned());
    }
    headers
}

/// Build the request-time adapter for one turn from the current credential
/// store, falling back to the launch environment. Omission is the oracle's
/// request-time `MISSING_CREDENTIAL` refusal, not a host-startup refusal.
///
/// The DeepSeek account route (or a machine with only a stored account sign-in)
/// authenticates with `x-dsh-auth-token`; the API-key route keeps the bearer
/// key. The key/grant is re-read per turn so either sign-in method works without
/// restarting the host.
fn runner_adapter(
    home: &std::path::Path,
    reference: &str,
    provider: &str,
    plugin_base_url: Option<&str>,
    conversation: Option<&str>,
    model: &str,
) -> Result<Arc<dyn dsh_llm::LlmAdapter>, dsh_types::LlmFailure> {
    let stored_key = dsh_host::resolve_credential(home, reference);
    let env_key = std::env::var("DEEPSEEK_API_KEY").ok();
    let account_token = dsh_host::resolve_account_token(home);
    let account_route = provider == "deepseek-account";
    let base_url = || {
        plugin_base_url
            .map(ToOwned::to_owned)
            .or_else(|| std::env::var("DEEPSEEK_BASE_URL").ok())
            .unwrap_or_else(|| dsh_llm_deepseek::DEFAULT_BASE_URL.to_owned())
    };
    let plugin_headers = || bili_plugin_headers(plugin_base_url, conversation, model);
    if let Some(token) = account_token
        && (account_route || (stored_key.is_none() && env_key.is_none()))
    {
        let config = dsh_llm_deepseek::DeepSeekConfig {
            base_url: base_url(),
            api_key: String::new(),
            max_tokens: 256_000,
            thinking: true,
            effort: None,
            product: "deepseek-harness-rust/0.1.0".to_owned(),
            user_id: None,
            extensions: dsh_llm_deepseek::DshExtensions::default(),
        };
        let mut headers = plugin_headers();
        headers.insert(dsh_account::ACCOUNT_TOKEN_HEADER.to_owned(), token);
        return Ok(Arc::new(
            dsh_llm_deepseek::DeepSeekAdapter::with_auth_headers(config, provider, headers),
        ));
    }
    let Some(api_key) = stored_key.or(env_key) else {
        let failure = dsh_web::missing_credential(reference);
        return Err(dsh_types::LlmFailure {
            message: failure.message,
            code: failure.code,
            status: None,
            provider_retry_after_ms: None,
            request_id: None,
            offload_images: None,
        });
    };
    let config = dsh_llm_deepseek::DeepSeekConfig {
        base_url: base_url(),
        api_key,
        max_tokens: 256_000,
        thinking: true,
        effort: None,
        product: "deepseek-harness-rust/0.1.0".to_owned(),
        user_id: None,
        extensions: dsh_llm_deepseek::DshExtensions::default(),
    };
    let mut headers = plugin_headers();
    if headers.is_empty() {
        return Ok(Arc::new(dsh_llm_deepseek::DeepSeekAdapter::new(config)));
    }
    headers.insert(
        "authorization".to_owned(),
        format!("Bearer {}", config.api_key),
    );
    headers.insert("x-api-key".to_owned(), config.api_key.clone());
    Ok(Arc::new(
        dsh_llm_deepseek::DeepSeekAdapter::with_auth_headers(config, provider, headers),
    ))
}

/// Build the desktop runner from the profile route and credential store. It is
/// always mounted so Sessions, automation, and the rest of the live surface
/// exist before a key is added; the missing key becomes a request-time error.
fn product_runner(
    home: &std::path::Path,
    settings: &dsh_web::SettingsView,
    bridge: Option<&Arc<dsh_plugin_bridge::PluginBridge>>,
    base_url: Option<String>,
    questions: Arc<dsh_host::BrowserQuestionChannel>,
) -> Arc<ProductTurnRunner> {
    let (provider, model, reference) = runner_route(&settings.describe());
    let cwd = std::env::current_dir().unwrap_or_default();
    let system = dsh_system_prompt::SystemPromptBuilder::new()
        .persona(&model)
        .environment(&cwd.to_string_lossy())
        .render();
    Arc::new(ProductTurnRunner {
        home: home.to_path_buf(),
        reference,
        provider,
        model,
        system,
        base_url,
        bridge: bridge.cloned(),
        questions,
        hub: std::sync::OnceLock::new(),
        cancellations: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        active: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
    })
}

pub struct WebHost {
    config: WebHostConfig,
    handle: Mutex<Option<WebServerHandle>>,
    bridge: Mutex<Option<Arc<dsh_plugin_bridge::PluginBridge>>>,
    schedule_loop: Mutex<Option<tokio::task::JoinHandle<()>>>,
    account: Mutex<Option<dsh_web::AccountApi>>,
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
            bridge: Mutex::new(None),
            schedule_loop: Mutex::new(None),
            account: Mutex::new(None),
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
        // The desktop serves the native chooser and the in-app browse
        // primitives together: the client's Choose Workspace calls
        // `directoryPicker/pick`, while a fixture or remote client can browse
        // without the native surface (D-106 records the deviation from the
        // oracle's single resolved backend).
        let platform = dsh_directory_picker::process_platform();
        config = config.with_directory_picker(
            dsh_web::DirectoryPickerApi::unavailable()
                .with_native(Arc::new(dsh_directory_picker::NativePicker::new(platform)))
                .with_browse(Arc::new(dsh_directory_picker::Browser::new(platform))),
        );
        let mut bridge_handle = None;
        let mut live_sessions: Option<Arc<dsh_host::LiveSessions>> = None;
        let mut schedule_service = None;
        if let Some(home) = &self.config.host_home {
            dsh_host::repair_sidecar_workspace_bootstrap(home);
            dsh_host::repair_session_store(&home.join("sessions"));
            let bridge = match start_bridge(self.config.sidecar.as_ref()).await {
                Ok(bridge) => bridge,
                Err(message) => {
                    eprintln!("[host] {message}");
                    if bootstrap_is_fatal(&message) {
                        config = config.with_recovery(dsh_web::RecoveryPage {
                            title: "DeepSeek Harness could not start".to_owned(),
                            message: message.clone(),
                            command: Some("dsh-status --ensure-web-profile --install".to_owned()),
                        });
                    }
                    None
                }
            };
            if let Some(bridge) = &bridge {
                config = config.with_index_injections(web_index_injections(bridge));
            }
            let settings = match &bridge {
                Some(bridge) => {
                    let descriptors = bridge
                        .describe_settings()
                        .await
                        .map_err(|error| format!("settings: {error}"))?;
                    dsh_host::settings_with_bridge(home, &descriptors, Some(bridge))?
                }
                None => dsh_host::settings_at(home)?,
            };
            let base_url = bridge.as_ref().and_then(|bridge| {
                billion_context_base(bridge.index_injections())
                    .filter(|_| std::env::var_os("DEEPSEEK_BASE_URL").is_none())
            });
            let questions = Arc::new(dsh_host::BrowserQuestionChannel::new());
            let runner: Arc<dyn dsh_host::TurnRunner> = product_runner(
                home,
                &settings,
                bridge.as_ref(),
                base_url,
                Arc::clone(&questions),
            );
            let sessions = match dsh_host::LiveSessions::persistent(
                Some(Arc::clone(&runner)),
                None,
                home.join("sessions"),
            ) {
                Ok(sessions) => Ok(sessions),
                Err(error) => {
                    // A malformed log must not disable chatting entirely.
                    eprintln!("[host] persisted sessions: {error}");
                    dsh_host::LiveSessions::new(Some(runner), None)
                }
            };
            match sessions {
                Ok(sessions) => live_sessions = Some(Arc::new(sessions)),
                Err(error) => eprintln!("[host] sessions: {error}"),
            }
            let market = match &bridge {
                Some(bridge) => dsh_host::market_with_profile(
                    settings.clone(),
                    Arc::new(dsh_host::LiveBridgeProfile::new(Arc::clone(bridge))),
                )?,
                None => dsh_host::market(settings.clone())?,
            };
            let attachments = dsh_host::attachment_store(home)?;
            let workspace = dsh_host::workspace_store(home)?;
            if let Some(sessions) = &live_sessions {
                let attached =
                    dsh_host::attach_sessions_to_workspaces(sessions.as_ref(), workspace.as_ref());
                if attached > 0 {
                    eprintln!("[host] attached {attached} persisted session(s) to workspaces");
                }
            }
            config = config
                .with_settings(settings)
                .with_default_model_path(home.join("storages/model-default.json"))
                .with_account_probe(Arc::new({
                    let home = home.clone();
                    move || dsh_host::resolve_account_token(&home).is_some()
                }))
                .with_credentials(dsh_host::credentials_at(home)?)
                .with_market(market)
                .with_plugin_manager(dsh_host::plugin_manager(bridge.as_ref()))
                .with_plugin_inventory(dsh_web::PluginInventoryApi::new(Arc::new(
                    dsh_host::BridgePluginInventory::new(bridge.as_ref()),
                )))
                .with_plugin_registry_probe(dsh_web::PluginRegistryProbeApi::live())
                .with_commands(dsh_web::CommandsApi::new(Arc::new(
                    dsh_host::BridgeCommands::new(bridge.as_ref()),
                )))
                .with_workspace(dsh_web::WorkspaceApi::new(
                    workspace as Arc<dyn dsh_web::WorkspaceSource>,
                ))
                .with_file_uploads(dsh_web::FileUploadsApi::new(Arc::new(
                    dsh_host::LiveFileUploads::new(Arc::clone(&attachments)),
                )))
                .with_uploads(Arc::new(dsh_host::LiveUploadRoute::new(attachments)));
            if let Some(bridge) = &bridge {
                let mut version = bridge
                    .profile()
                    .installed
                    .iter()
                    .find(|package| package.name == "@deepseek-ai/dsh-web-app")
                    .and_then(|package| package.version.clone());
                if let Ok(release) = bridge.client_release().await {
                    if let Some(value) = release.get("version").and_then(serde_json::Value::as_str)
                    {
                        version = Some(value.to_owned());
                    }
                    if let Some(commit) = release.get("commit").and_then(serde_json::Value::as_str)
                    {
                        config = config.with_release_commit(commit);
                    }
                }
                if let Some(version) = version {
                    config = config.with_release(version);
                }
            }
            if let Some(bridge) = &bridge {
                let fallback: Arc<dyn dsh_web::RemoteFallback> = match live_sessions.as_ref() {
                    Some(sessions) => Arc::new(dsh_host::CompositeRemoteFallback::new(
                        dsh_host::ForgePanelRemotes::new(Arc::clone(sessions)),
                        dsh_host::BridgeRemotes::new(Arc::clone(bridge)),
                        Arc::clone(&questions),
                    )),
                    None => Arc::new(dsh_host::BridgeRemotes::new(Arc::clone(bridge))),
                };
                config = config
                    .with_remote_fallback(fallback)
                    .with_client_assets(Arc::new(dsh_host::BridgeClientAssets::new(Arc::clone(
                        bridge,
                    ))))
                    .with_index_injection_source(Arc::new(dsh_host::BridgeIndexInjections::new(
                        Arc::clone(bridge),
                    )))
                    .with_boot_revision_source(Arc::new(dsh_host::BridgeBootRevision::new(
                        Arc::clone(bridge),
                    )));
            }
            match (live_sessions.as_ref(), &bridge) {
                (Some(sessions), Some(bridge)) => {
                    config = config.with_remote_streams(Arc::new(
                        dsh_host::CompositeRemoteStreams::new(
                            dsh_host::ForgePanelStreams::new(Arc::clone(sessions)),
                            dsh_host::BridgeRemoteStreams::new(Arc::clone(bridge)),
                        ),
                    ));
                }
                (Some(sessions), None) => {
                    config = config.with_remote_streams(Arc::new(
                        dsh_host::ForgePanelStreams::new(Arc::clone(sessions)),
                    ));
                }
                (None, Some(bridge)) => {
                    config = config.with_remote_streams(Arc::new(
                        dsh_host::BridgeRemoteStreams::new(Arc::clone(bridge)),
                    ));
                }
                (None, None) => {}
            }
            let account = match dsh_host::compose_account(home) {
                Ok(account) => account,
                Err(error) => {
                    eprintln!("[host] account: {error}");
                    dsh_web::AccountApi::unavailable()
                }
            };
            *self
                .account
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(account.clone());
            config = config.with_account(account);
            let vendor_manifest = dsh_web::ManifestClientModules::new(
                self.config.static_dir.join(dsh_web::CLIENT_MODULE_MANIFEST),
            );
            if let Some(modules) =
                dsh_host::merged_client_modules(bridge.as_ref(), Arc::new(vendor_manifest))
            {
                config = config.with_client_modules(dsh_host::product_surfaces(
                    modules,
                    &home.join("profiles/web/node_modules"),
                ));
            }
            if let Some(port) = bridge.as_ref().and_then(|bridge| bridge.web_port()) {
                config = config.with_plugin_http_port(port);
            }
            if let Some(sessions) = &live_sessions {
                let session_source = Arc::clone(sessions) as Arc<dyn dsh_web::SessionSource>;
                config = config
                    .with_sessions(Arc::clone(&session_source))
                    .with_workspace_files(dsh_web::WorkspaceFilesApi::new(Arc::new(
                        dsh_host::LiveWorkspaceFiles::new(Arc::clone(&session_source)),
                    )))
                    .with_file_references(dsh_web::FileReferencesApi::new(Arc::new(
                        dsh_host::LiveFileReferences::new(Arc::clone(&session_source)),
                    )))
                    .with_skills(dsh_web::SkillsApi::new(dsh_host::live_skills(
                        Arc::clone(&session_source),
                        home,
                    )))
                    .with_schedule({
                        let runtime = dsh_host::schedule_runtime(home, Arc::clone(sessions))?;
                        *self
                            .schedule_loop
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(dsh_host::spawn_schedule_loop(Arc::clone(&runtime)));
                        schedule_service = Some(Arc::clone(runtime.service()));
                        dsh_web::ScheduleApi::new(Arc::clone(runtime.service()))
                            .with_runtime(runtime)
                    })
                    .with_terminal(
                        dsh_web::TerminalApi::new().with_sessions(Arc::clone(&session_source)),
                    );
                match dsh_host::read_aloud_at(
                    home,
                    Arc::clone(sessions) as Arc<dyn dsh_web::SessionSource>,
                ) {
                    Ok(api) => config = config.with_read_aloud(api),
                    Err(error) => eprintln!("[host] read-aloud: {error}"),
                }
            }
            bridge_handle = bridge;
        }
        let handle = dsh_web::start_server(config).await?;
        if let Some(schedule) = &schedule_service {
            let remote_events = handle.remote_events();
            schedule.set_on_changed(Arc::new(move || {
                remote_events.emit("schedule/changed", Vec::new());
            }));
        }
        if let Some(sessions) = &live_sessions {
            sessions.attach(handle.events());
        }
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
        *self
            .bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = bridge_handle;
        self.address.publish(addr, entry_url, origin);
        Ok(())
    }

    async fn stop(&self) -> Result<(), String> {
        let account = self
            .account
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(account) = account {
            account.close().await;
        }
        if let Some(loop_handle) = self
            .schedule_loop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            loop_handle.abort();
        }
        let handle = self
            .handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let bridge = self
            .bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.address.clear();
        if let Some(bridge) = bridge
            && let Err(error) = bridge.shutdown().await
        {
            eprintln!("[host] plugin sidecar shutdown: {error}");
        }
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

    #[test]
    fn reads_the_saved_default_model() {
        let home = tempfile::tempdir().expect("home");
        std::fs::create_dir_all(home.path().join("storages")).expect("storages");
        std::fs::write(
            home.path().join("storages/model-default.json"),
            r#"{"provider":"deepseek-account","model":"deepseek-flash"}"#,
        )
        .expect("default");
        assert_eq!(
            stored_default_model(home.path()),
            Some(("deepseek-account".to_owned(), "deepseek-flash".to_owned()))
        );
    }

    #[test]
    fn describes_the_tencent_meeting_cli_and_guide() {
        let Some(name) = tencent_meeting_executable_name() else {
            return;
        };
        let home = tempfile::tempdir().expect("home");
        let profile = home.path().join("profiles/web");
        std::fs::create_dir_all(profile.join("node_modules/@deepseek-ai/dsh-tencent-meeting"))
            .expect("plugin");
        let dist = profile.join("node_modules/@tencentcloud/tmeet/dist");
        std::fs::create_dir_all(&dist).expect("dist");
        std::fs::write(dist.join(name), "").expect("cli");
        let guide = home
            .path()
            .join("cache/tencent-meeting/skills-abc/skills/tmeet-skill/SKILL.md");
        std::fs::create_dir_all(guide.parent().expect("guide parent")).expect("guide dir");
        std::fs::write(&guide, "# guide\n").expect("guide");
        let section = tencent_meeting_context(home.path()).expect("context");
        assert!(section.contains("tmeet"));
        assert!(section.contains(name));
        assert!(section.contains("tmeet-skill/SKILL.md"));
        assert!(section.contains("do not request API keys"));
    }

    #[test]
    fn finds_the_harness_portable_runtime() {
        let home = tempfile::tempdir().expect("home");
        let runtime = home
            .path()
            .join("dsh-runtimes/dsh-primary-runtime/dependencies");
        let node_bin = runtime.join("node/bin");
        std::fs::create_dir_all(&node_bin).expect("node dir");
        std::fs::write(
            node_bin.join(if cfg!(windows) { "node.exe" } else { "node" }),
            "",
        )
        .expect("node");
        let pnpm = runtime.join("pnpm/bin/pnpm.cjs");
        std::fs::create_dir_all(pnpm.parent().expect("pnpm parent")).expect("pnpm dir");
        std::fs::write(&pnpm, "").expect("pnpm");
        let found = harness_runtime(home.path()).expect("runtime");
        assert!(found.node.is_file());
        assert_eq!(found.node_bin, node_bin);
        assert_eq!(found.pnpm, pnpm);
        let sidecar = DesktopSidecar {
            entry: PathBuf::from("entry.js"),
            node: None,
            pnpm: None,
            home: home.path().to_path_buf(),
            install: false,
            version: "0.0.0".to_owned(),
        }
        .with_harness_runtime();
        assert_eq!(sidecar.node.as_deref(), Some(found.node.as_path()));
        assert_eq!(sidecar.pnpm.as_deref(), Some(found.pnpm.as_path()));
        let wrapper = sidecar.ensure_pnpm_wrapper().expect("wrapper");
        let launcher = wrapper.join(if cfg!(windows) { "pnpm.cmd" } else { "pnpm" });
        let text = std::fs::read_to_string(&launcher).expect("launcher");
        assert!(text.contains(&found.node.to_string_lossy().into_owned()));
        assert!(text.contains(&found.pnpm.to_string_lossy().into_owned()));
    }

    #[test]
    fn reads_the_profile_model_route() {
        let (provider, model, reference) = runner_route(&serde_json::json!({
            "namespaces": [{
                "ns": "llm-deepseek",
                "value": {"apiKeyEnv": "MY_DEEPSEEK_KEY", "models": ["deepseek-reasoner"]}
            }]
        }));
        assert_eq!(provider, "deepseek");
        assert_eq!(model, "deepseek-reasoner");
        assert_eq!(reference, "MY_DEEPSEEK_KEY");
    }

    #[test]
    fn wraps_the_billion_context_proxy_base() {
        let rows = vec![dsh_plugin_bridge::IndexInjectionRow::Global {
            name: "__BILI__".to_owned(),
            value: serde_json::json!({"origin": "http://127.0.0.1:18788"}),
        }];
        assert_eq!(
            billion_context_base(&rows).as_deref(),
            Some("http://127.0.0.1:18788/bili/https://api.deepseek.com/anthropic")
        );
    }

    #[test]
    fn tags_model_requests_for_the_bili_proxy() {
        let headers = bili_plugin_headers(
            Some("http://127.0.0.1:18788/bili/https://api.deepseek.com/anthropic"),
            Some("session-1"),
            "deepseek-chat",
        );
        assert_eq!(
            headers.get("x-bili-plugin").map(String::as_str),
            Some("dsh")
        );
        assert_eq!(
            headers
                .get("x-bili-plugin-conversation")
                .map(String::as_str),
            Some("session-1")
        );
        assert_eq!(
            headers.get("x-bili-plugin-model").map(String::as_str),
            Some("deepseek-chat")
        );
        assert!(bili_plugin_headers(None, Some("session-1"), "deepseek-chat").is_empty());
    }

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
    #[tokio::test]
    async fn no_sidecar_means_no_bridge() {
        assert!(start_bridge(None).await.expect("none").is_none());
    }

    #[test]
    fn a_missing_key_is_a_request_time_failure() {
        let home = tempfile::tempdir().expect("home");
        let failure = match runner_adapter(
            home.path(),
            "DSH_TEST_MISSING_KEY_XYZ",
            "deepseek",
            None,
            None,
            "deepseek-chat",
        ) {
            Ok(_) => panic!("a missing credential must not build an adapter"),
            Err(failure) => failure,
        };
        assert_eq!(failure.code, dsh_web::MISSING_CREDENTIAL_CODE);
        assert!(
            failure.message.contains("no API key"),
            "{}",
            failure.message
        );
    }

    #[tokio::test]
    async fn serves_sessions_and_schedule_before_a_key_is_stored() {
        // The live surface (Sessions, automation) must exist before the user
        // stores a key, like the oracle: the missing key is reported when a
        // model request runs, not by refusing to mount the product.
        let directory = static_dir();
        let home = tempfile::tempdir().expect("home");
        let config = WebHostConfig::loopback(directory.path(), "token")
            .with_host_home(Some(home.path().to_path_buf()));
        let host = WebHost::new(config, Box::new(|_| {}), HostAddress::default());
        host.start().await.expect("start");
        let base = format!("http://{}", host.addr().expect("address"));
        let client = reqwest::Client::new();
        let call = |endpoint: &'static str, args: serde_json::Value| {
            let client = client.clone();
            let base = base.clone();
            async move {
                let body = serde_json::json!({
                    "type": "client-request",
                    "rpcId": "rpc-1",
                    "method": endpoint,
                    "payload": { "args": args },
                });
                client
                    .post(format!("{base}/api/{endpoint}"))
                    .header("authorization", "Bearer token")
                    .header("content-type", "application/json")
                    .body(body.to_string())
                    .send()
                    .await
                    .expect("send")
                    .json::<serde_json::Value>()
                    .await
                    .expect("json")
            }
        };

        let schedule = call("schedule/list", serde_json::json!({ "request": {} })).await;
        assert_eq!(schedule["result"]["ok"], true, "{schedule}");
        assert_eq!(schedule["result"]["value"]["items"], serde_json::json!([]));

        let created = call(
            "session/create",
            serde_json::json!({ "request": { "cwd": "/tmp" } }),
        )
        .await;
        assert_eq!(created["result"]["ok"], true, "{created}");
        assert!(created["result"]["value"]["sessionId"].is_string());

        host.stop().await.expect("stop");
    }

    #[tokio::test]
    async fn a_web_profile_without_bundles_reports_the_repair_path() {
        let home = tempfile::tempdir().expect("home");
        let sidecar = DesktopSidecar {
            entry: home.path().join("missing.js"),
            node: None,
            pnpm: None,
            home: home.path().to_path_buf(),
            install: false,
            version: "0.0.0".to_owned(),
        };
        let error = start_bridge(Some(&sidecar))
            .await
            .expect_err("bundles missing");
        assert!(error.contains("missing packages"), "{error}");
        assert!(home.path().join("profiles/web/package.json").is_file());
    }
    #[test]
    fn prepends_the_profile_bin_for_plugin_installs() {
        let profile = tempfile::tempdir().expect("profile");
        let bin = profile.path().join("node_modules/.bin");
        std::fs::create_dir_all(&bin).expect("bin");
        for name in ["dsh", "dsh.cmd", "dsh.ps1", "dsh.exe"] {
            std::fs::write(bin.join(name), "test").expect("cli");
        }
        let mut config = dsh_plugin_bridge::SidecarConfig::new("index.js");
        prepend_profile_bin(&mut config, profile.path());
        let (_, path) = config
            .env
            .iter()
            .find(|(key, _)| key == "PATH")
            .expect("PATH override");
        let first = std::env::split_paths(std::ffi::OsStr::new(path)).next();
        assert_eq!(first.as_deref(), Some(bin.as_path()));
    }

    #[test]
    fn leaves_a_profile_without_the_cli_alone() {
        let profile = tempfile::tempdir().expect("profile");
        let mut config = dsh_plugin_bridge::SidecarConfig::new("index.js");
        prepend_profile_bin(&mut config, profile.path());
        assert!(config.env.is_empty());
    }

    #[test]
    fn only_a_missing_package_bootstrap_is_degraded() {
        assert!(!bootstrap_is_fatal(
            "web profile /x is missing packages @deepseek-ai/dsh; run pnpm add"
        ));
        assert!(bootstrap_is_fatal("plugins: sidecar exited with status 1"));
        assert!(bootstrap_is_fatal("pnpm add failed: network"));
    }
}
