//! Desktop update check, download, and installation.
//!
//! Oracle: `apps/desktop/src/update-coordinator.ts` (the state machine, its
//! guards, and the failure it reports), `update-error.ts`
//! (`DesktopUpdatePreparationError` and `downloadFailureDetails`),
//! `update-presentation.ts` (the semantic status and the failure
//! classification the Web client renders), `update-settings.ts` (channel
//! unlock and the settings config version), `update-schedule.ts` and
//! `duration-env.ts` (polling delays), and
//! `updates/electron-updater/{channel,provider,http-executor}.ts` (channel
//! selection, the feed request headers, and the idle deadline).
//!
//! Every decision the shell makes about an update lives here, so it runs under
//! `cargo test -dsh-desktop` with no network and no Electron:
//!
//! * [`UpdateSource`] is the seam a real updater plugs into. Nothing in this
//!   module performs I/O, so a build without an updater wires
//!   [`DisabledUpdateSource`] and reports the oracle's "no packaged update
//!   source" failure instead of opening a connection.
//! * [`UpdateCoordinator`] owns one target: it checks metadata, then a
//!   user-authorized download, then a separately confirmed installation that
//!   hands off to `quitAndInstall` in the oracle. Versions and revisions are
//!   compared exactly as the oracle compares them, so a stale confirmation or
//!   a different channel cannot install the wrong release.
//! * [`UpdateState`] carries the oracle's phases and its failure facts;
//!   [`UpdateState::presentation`] reduces them to the semantic status its Web
//!   client consumes, and [`UpdateState::journal_record`] to the whitelisted
//!   JSONL evidence its qualification journal writes.
//!
//! The Tauri shell publishes these states; `desktop/src-tauri` owns no update
//! decision.

use semver::Version;

use crate::deeplink::Platform;
use crate::locale::{UpdateMessages, format_message};

/// A check with no packaged update source behind it.
pub const NO_UPDATE_SOURCE: &str = "desktop update: this application has no packaged update source";
/// The feed's version is not a semantic version.
pub const INVALID_FEED_VERSION: &str = "desktop update: feed version is invalid";
/// Download asked for before a check produced a candidate.
pub const NO_CHECKED_UPDATE: &str = "desktop update: no checked update is available";
/// Download confirmation names a version the check no longer offers.
pub const STALE_DOWNLOAD_CONFIRMATION: &str = "desktop update: download confirmation is stale";
/// The platform did not report a prepared target after a download.
pub const PREPARATION_NOT_READY: &str =
    "desktop update: platform preparation did not report readiness";
/// Installation asked for before the target was downloaded and verified.
pub const NOT_READY_TO_INSTALL: &str = "desktop update: confirmed target is not ready";
/// Channel selection is suspended, so installation must not start.
pub const CHANNEL_NOT_READY: &str = "desktop update: channel selection is not ready";
/// A channel switch was requested while an installation is under way.
pub const INSTALLATION_IN_PROGRESS: &str = "desktop update: installation is in progress";
/// The coordinator was disposed.
pub const DISPOSED: &str = "desktop update: coordinator is disposed";
/// `DSH_DESKTOP_UPDATE_CHANNEL` carries an unknown channel.
pub const INVALID_CHANNEL: &str = "desktop auto-update: invalid update channel";
/// The installed version cannot be compared against a feed.
pub const INVALID_CURRENT_VERSION: &str =
    "desktop update: the installed version is not a semantic version";
/// The updater's HTTP idle deadline is out of range.
pub const INVALID_IDLE_TIMEOUT: &str =
    "desktop update: HTTP idle timeout must be an integer from 1000 through 2147483647";
/// The updater's idle deadline fired (`DesktopUpdateHttpExecutor`).
pub const TIMEOUT_MESSAGE: &str = "Desktop update connection timed out";
/// Error code the idle deadline rejects with.
pub const TIMEOUT_CODE: &str = "ETIMEDOUT";
/// Polling jitter or backoff is out of range.
pub const INVALID_SCHEDULE: &str =
    "desktop update: check jitter must be in [0, 1] and max backoff must cover the check interval";
/// Config generation of a missing, unmigrated, or suspended settings document.
pub const SETTINGS_CONFIG_VERSION_MISSING: &str = "0";
/// Config generation of the current desktop settings document
/// (`DESKTOP_SETTINGS_VERSION`).
pub const SETTINGS_CONFIG_VERSION: &str = "1";
/// Largest delay `setTimeout` accepts without clamping, in milliseconds.
pub const MAX_TIMER_MS: u64 = 2_147_483_647;
/// Smallest delay the desktop accepts for its own timers, in milliseconds.
pub const MIN_TIMER_MS: u64 = 1_000;

/// Distribution channel an installation follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateChannel {
    /// The default, operator-published channel.
    Stable,
    /// The prerelease channel.
    Nightly,
}

impl UpdateChannel {
    /// Resolve the channel setting, defaulting to `stable`.
    ///
    /// The oracle reads `env.DSH_DESKTOP_UPDATE_CHANNEL || 'stable'`, so an
    /// absent **and an empty** value both select `stable`.
    ///
    /// # Errors
    /// Returns [`INVALID_CHANNEL`] for any other value.
    pub fn from_value(value: Option<&str>) -> Result<Self, String> {
        match value {
            None | Some("") | Some("stable") => Ok(Self::Stable),
            Some("nightly") => Ok(Self::Nightly),
            Some(_) => Err(INVALID_CHANNEL.to_owned()),
        }
    }

    /// The channel spelling used in settings, feed names, and headers.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }
}

/// Feed platform family the oracle publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedPlatform {
    /// The macOS feed (`-mac` suffix).
    Mac,
    /// The Windows feed.
    Windows,
}

impl FeedPlatform {
    /// Resolve the platform family of a launch platform.
    ///
    /// The oracle has a macOS and a Windows desktop build only; its
    /// `desktopUpdateMetadataFilename` refuses every other platform, and this
    /// port's Linux desktop publishes Tauri's `latest.json` feed instead.
    ///
    /// # Errors
    /// Returns the oracle's `unsupported metadata platform` diagnostic.
    pub fn resolve(platform: Platform) -> Result<Self, String> {
        match platform {
            Platform::MacOs => Ok(Self::Mac),
            Platform::Windows => Ok(Self::Windows),
            other => Err(format!(
                "desktop auto-update: unsupported metadata platform {}",
                other.as_str()
            )),
        }
    }
}

/// The channel feed filename for one platform.
///
/// The oracle names the feed after the channel, not after electron-builder's
/// default `latest`: `stable.yml`/`nightly.yml` on Windows and
/// `stable-mac.yml`/`nightly-mac.yml` on macOS.
///
/// # Errors
/// Returns [`FeedPlatform::resolve`]'s failure for a platform without a feed.
pub fn feed_file(channel: UpdateChannel, platform: Platform) -> Result<String, String> {
    let suffix = match FeedPlatform::resolve(platform)? {
        FeedPlatform::Mac => "-mac",
        FeedPlatform::Windows => "",
    };
    Ok(format!("{}{suffix}.yml", channel.as_str()))
}

/// Render a placeholder the way the shell copy expects it.
#[must_use]
pub fn render(template: &str, name: &str, value: &str) -> String {
    format_message(template, name, value)
}

/// Identity one feed metadata request describes.
#[derive(Clone, Copy, Debug)]
pub struct FeedIdentity<'a> {
    /// Settings config generation: [`SETTINGS_CONFIG_VERSION`] or
    /// [`SETTINGS_CONFIG_VERSION_MISSING`].
    pub config_version: &'a str,
    /// Channel the installation follows.
    pub channel: UpdateChannel,
    /// Whether the user selected the channel explicitly; an unlocked channel is
    /// reported as `explicit` and a locked default as `default`.
    pub unlocked: bool,
    /// Installed application version.
    pub client_version: &'a str,
    /// Version of the bundled `dsh` runtime.
    pub bundled_dsh_version: &'a str,
    /// Launch platform.
    pub platform: Platform,
    /// CPU architecture: `arm64` or `x64`.
    pub arch: &'a str,
    /// Persistent staging identifier (the oracle's `.updaterId`).
    pub device_id: &'a str,
}

/// Header names a feed metadata request carries, in the oracle's order.
pub const FEED_HEADERS: [&str; 8] = [
    "x-dsh-config-version",
    "x-client-update-channel",
    "x-client-channel-source",
    "x-client-version",
    "x-client-bundled-dsh-version",
    "x-client-platform",
    "x-client-arch",
    "x-client-device-id",
];

/// Build the eight non-secret source-identification headers.
///
/// The oracle attaches these to `.yml` metadata requests only; binary
/// downloads stay header-clean.
///
/// # Errors
/// Returns a diagnostic for an unsupported platform, an unsupported
/// architecture, or a config version that is not `0` or `1`.
pub fn feed_headers(identity: &FeedIdentity<'_>) -> Result<[(&'static str, String); 8], String> {
    let platform = match FeedPlatform::resolve(identity.platform)? {
        FeedPlatform::Mac => "desktop-mac",
        FeedPlatform::Windows => "desktop-win",
    };
    if identity.arch != "arm64" && identity.arch != "x64" {
        return Err(format!(
            "desktop update: unsupported feed architecture {}",
            identity.arch
        ));
    }
    if identity.config_version != SETTINGS_CONFIG_VERSION
        && identity.config_version != SETTINGS_CONFIG_VERSION_MISSING
    {
        return Err("desktop update: config version must be 0 or 1".to_owned());
    }
    let channel_source = if identity.unlocked {
        "explicit"
    } else {
        "default"
    };
    Ok([
        ("x-dsh-config-version", identity.config_version.to_owned()),
        (
            "x-client-update-channel",
            identity.channel.as_str().to_owned(),
        ),
        ("x-client-channel-source", channel_source.to_owned()),
        ("x-client-version", identity.client_version.to_owned()),
        (
            "x-client-bundled-dsh-version",
            identity.bundled_dsh_version.to_owned(),
        ),
        ("x-client-platform", platform.to_owned()),
        ("x-client-arch", identity.arch.to_owned()),
        ("x-client-device-id", identity.device_id.to_owned()),
    ])
}

/// Read one millisecond setting with the oracle's validation.
///
/// # Errors
/// Returns `"<name> must be an integer from 1000 through 2147483647"`, the
/// oracle's `resolveDurationMs` diagnostic, for an out-of-range value.
pub fn duration_ms(name: &str, value: Option<u64>, fallback: u64) -> Result<u64, String> {
    let milliseconds = value.unwrap_or(fallback);
    if !(MIN_TIMER_MS..=MAX_TIMER_MS).contains(&milliseconds) {
        return Err(format!(
            "{name} must be an integer from 1000 through 2147483647"
        ));
    }
    Ok(milliseconds)
}

/// Ordinary feed polling settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduleConfig {
    /// Delay between successful checks.
    pub interval_ms: u64,
    /// Cap on the randomized delay after failures.
    pub max_backoff_ms: u64,
    /// Fraction of the delay randomized on each side, in `[0, 1]`.
    pub jitter: f64,
}

impl ScheduleConfig {
    /// Default check interval (`DSH_DESKTOP_UPDATE_CHECK_INTERVAL_MS`).
    pub const DEFAULT_INTERVAL_MS: u64 = 600_000;
    /// Default backoff cap (`DSH_DESKTOP_UPDATE_CHECK_MAX_BACKOFF_MS`), which is
    /// `max(interval, 3_600_000)`.
    pub const DEFAULT_MAX_BACKOFF_MS: u64 = 3_600_000;
    /// Default jitter (`DSH_DESKTOP_UPDATE_CHECK_JITTER`).
    pub const DEFAULT_JITTER: f64 = 0.2;
    /// Smallest accepted delay, from the shared duration rule.
    pub const FLOOR_MS: u64 = MIN_TIMER_MS;

    /// Validate polling settings.
    ///
    /// # Errors
    /// Returns [`INVALID_SCHEDULE`] when the jitter is outside `[0, 1]` or the
    /// backoff cap does not cover the interval.
    pub fn resolve(
        interval_ms: Option<u64>,
        max_backoff_ms: Option<u64>,
        jitter: Option<f64>,
    ) -> Result<Self, String> {
        let interval_ms = duration_ms(
            "DSH_DESKTOP_UPDATE_CHECK_INTERVAL_MS",
            interval_ms,
            Self::DEFAULT_INTERVAL_MS,
        )?;
        let max_backoff_ms = duration_ms(
            "DSH_DESKTOP_UPDATE_CHECK_MAX_BACKOFF_MS",
            max_backoff_ms,
            interval_ms.max(Self::DEFAULT_MAX_BACKOFF_MS),
        )?;
        let jitter = jitter.unwrap_or(Self::DEFAULT_JITTER);
        if !jitter.is_finite() || !(0.0..=1.0).contains(&jitter) || max_backoff_ms < interval_ms {
            return Err(INVALID_SCHEDULE.to_owned());
        }
        Ok(Self {
            interval_ms,
            max_backoff_ms,
            jitter,
        })
    }

    /// The delay that follows one completed check.
    ///
    /// A failure doubles the previous delay up to [`Self::max_backoff_ms`]; a
    /// success returns to [`Self::interval_ms`]. The result is randomized
    /// around that delay by the jitter fraction, floored at
    /// [`Self::FLOOR_MS`] and capped at the backoff, with `random` sampled
    /// uniformly from `[0, 1)`.
    #[must_use]
    pub fn next_delay_ms(&self, failed: bool, previous_ms: u64, random: f64) -> u64 {
        let base = if failed {
            previous_ms.saturating_mul(2).min(self.max_backoff_ms)
        } else {
            self.interval_ms
        };
        let lower = (base as f64 * (1.0 - self.jitter)).max(Self::FLOOR_MS as f64);
        let upper = (base as f64 * (1.0 + self.jitter)).min(self.max_backoff_ms as f64);
        let random = random.clamp(0.0, 1.0);
        let delay = lower + (upper - lower) * random;
        delay.round().max(0.0) as u64
    }
}

/// Phase of one update attempt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdatePhase {
    /// No candidate is known.
    #[default]
    Idle,
    /// A channel feed is being checked.
    Checking,
    /// A newer release is available and not downloaded.
    Available,
    /// The authorized download is running.
    Downloading,
    /// The download finished and its bytes are being verified.
    Verifying,
    /// The installation was confirmed and is being prepared.
    Installing,
    /// A verified target waits for the installation confirmation.
    Ready,
    /// The last operation failed.
    Error,
}

impl UpdatePhase {
    /// The phase name the presentation and journal use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::Available => "available",
            Self::Downloading => "downloading",
            Self::Verifying => "verifying",
            Self::Installing => "installing",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }
}

/// Operation whose failure a state reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedOperation {
    /// Checking the feed.
    Check,
    /// Downloading and verifying the target.
    Download,
    /// Installing the target.
    Install,
    /// Reading or applying the shell's update settings.
    Configuration,
}

impl FailedOperation {
    /// The operation name the presentation and journal use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Download => "download",
            Self::Install => "install",
            Self::Configuration => "configuration",
        }
    }
}

/// Platform-preparation failure that stops an installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreparationFailure {
    /// Active tasks could not be stopped.
    StopFailed,
    /// Tasks started while the confirmation was open.
    TasksChanged,
    /// Task state could not be read.
    TasksUnavailable,
    /// The window did not leave fullscreen.
    FullscreenTimeout,
}

impl PreparationFailure {
    /// The failure kind the Web client selects copy for.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StopFailed => "stop-failed",
            Self::TasksChanged => "tasks-changed",
            Self::TasksUnavailable => "tasks-unavailable",
            Self::FullscreenTimeout => "fullscreen-timeout",
        }
    }
}

/// Filesystem cause of a failed download, from the failing operation's error
/// code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadFailure {
    /// `ENOSPC`: the volume is full.
    Space,
    /// `EACCES`, `EPERM`, or `EROFS`: the destination is not writable.
    Permission,
    /// `EBUSY`: a file is in use.
    Busy,
}

impl DownloadFailure {
    /// Classify an operating-system error code the way
    /// `downloadFailureDetails` classifies it.
    #[must_use]
    pub const fn from_code(code: &str) -> Option<Self> {
        match code.as_bytes() {
            b"ENOSPC" => Some(Self::Space),
            b"EACCES" | b"EPERM" | b"EROFS" => Some(Self::Permission),
            b"EBUSY" => Some(Self::Busy),
            _ => None,
        }
    }

    /// The failure kind the Web client selects copy for.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Space => "download-space",
            Self::Permission => "download-permission",
            Self::Busy => "download-busy",
        }
    }
}

/// Failure classification the shell renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateFailureKind {
    /// The shell's update settings could not be read or applied.
    Configuration,
    /// The feed check failed.
    Check,
    /// The feed check failed with a network error.
    CheckNetwork,
    /// The download failed.
    Download,
    /// The download failed with a network error.
    DownloadNetwork,
    /// The download failed for want of disk space.
    DownloadSpace,
    /// The download could not write its files.
    DownloadPermission,
    /// A file the download needs is in use.
    DownloadBusy,
    /// The installation failed.
    Install,
    /// The installation failed with a network error.
    InstallNetwork,
    /// Installation could not stop the active tasks.
    StopFailed,
    /// Tasks started while the installation confirmation was open.
    TasksChanged,
    /// Task state was unavailable.
    TasksUnavailable,
    /// The window did not leave fullscreen.
    FullscreenTimeout,
}

impl UpdateFailureKind {
    /// The presentation name, which is also the Web client's copy key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::Check => "check",
            Self::CheckNetwork => "check-network",
            Self::Download => "download",
            Self::DownloadNetwork => "download-network",
            Self::DownloadSpace => "download-space",
            Self::DownloadPermission => "download-permission",
            Self::DownloadBusy => "download-busy",
            Self::Install => "install",
            Self::InstallNetwork => "install-network",
            Self::StopFailed => "stop-failed",
            Self::TasksChanged => "tasks-changed",
            Self::TasksUnavailable => "tasks-unavailable",
            Self::FullscreenTimeout => "fullscreen-timeout",
        }
    }

    /// The localized summary for this kind.
    #[must_use]
    pub const fn message(self, messages: &UpdateMessages) -> &'static str {
        match self {
            Self::Configuration => messages.configuration_failed,
            Self::Check => messages.check_failed,
            Self::CheckNetwork => messages.check_network_failed,
            Self::Download => messages.download_failed,
            Self::DownloadNetwork => messages.download_network_failed,
            Self::DownloadSpace => messages.download_space_failed,
            Self::DownloadPermission => messages.download_permission_failed,
            Self::DownloadBusy => messages.download_busy_failed,
            Self::Install => messages.install_failed,
            Self::InstallNetwork => messages.install_network_failed,
            Self::StopFailed => messages.stop_failed,
            Self::TasksChanged => messages.tasks_changed,
            Self::TasksUnavailable => messages.tasks_unavailable,
            Self::FullscreenTimeout => messages.fullscreen_timeout,
        }
    }
}

impl From<PreparationFailure> for UpdateFailureKind {
    fn from(value: PreparationFailure) -> Self {
        match value {
            PreparationFailure::StopFailed => Self::StopFailed,
            PreparationFailure::TasksChanged => Self::TasksChanged,
            PreparationFailure::TasksUnavailable => Self::TasksUnavailable,
            PreparationFailure::FullscreenTimeout => Self::FullscreenTimeout,
        }
    }
}

impl From<DownloadFailure> for UpdateFailureKind {
    fn from(value: DownloadFailure) -> Self {
        match value {
            DownloadFailure::Space => Self::DownloadSpace,
            DownloadFailure::Permission => Self::DownloadPermission,
            DownloadFailure::Busy => Self::DownloadBusy,
        }
    }
}

/// One update state the shell publishes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateState {
    /// Current phase.
    pub phase: UpdatePhase,
    /// Target version, when one is known.
    pub version: Option<String>,
    /// Main-owned diagnostic message.
    pub message: Option<String>,
    /// Diagnostics safe to show under "technical details": no subprocess
    /// output and no credentials.
    pub technical_details: Option<String>,
    /// Download progress in percent.
    pub percent: Option<f64>,
    /// Operation whose failure this error reports.
    pub failed_operation: Option<FailedOperation>,
    /// Main-owned preparation cause; the UI selects the wording by locale.
    pub preparation_failure: Option<PreparationFailure>,
    /// Filesystem cause of a failed download.
    pub download_failure: Option<DownloadFailure>,
}

impl UpdateState {
    /// No candidate is known.
    #[must_use]
    pub fn idle() -> Self {
        Self::default()
    }

    /// A channel feed is being checked.
    #[must_use]
    pub fn checking() -> Self {
        Self {
            phase: UpdatePhase::Checking,
            ..Self::default()
        }
    }

    /// A newer release is available.
    #[must_use]
    pub fn available(version: &str) -> Self {
        Self {
            phase: UpdatePhase::Available,
            version: Some(version.to_owned()),
            ..Self::default()
        }
    }

    /// One download progress sample; the transfer is verifying once complete.
    #[must_use]
    pub fn progress(version: &str, percent: f64) -> Self {
        let percent = percent.clamp(0.0, 100.0);
        Self {
            phase: if percent >= 100.0 {
                UpdatePhase::Verifying
            } else {
                UpdatePhase::Downloading
            },
            version: Some(version.to_owned()),
            percent: Some(percent),
            ..Self::default()
        }
    }

    /// The download was verified and waits for installation.
    #[must_use]
    pub fn ready(version: &str) -> Self {
        Self {
            phase: UpdatePhase::Ready,
            version: Some(version.to_owned()),
            ..Self::default()
        }
    }

    /// The installation was confirmed and is being prepared.
    #[must_use]
    pub fn installing(version: &str) -> Self {
        Self {
            phase: UpdatePhase::Installing,
            version: Some(version.to_owned()),
            ..Self::default()
        }
    }

    /// Whether this state reports a failure.
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.phase == UpdatePhase::Error
    }

    /// The failure classification the Web client selects copy for.
    ///
    /// Mirrors `desktopUpdateFailureKind`: a configuration failure stands
    /// alone, an installation with a preparation cause reports that cause, a
    /// download with a filesystem cause reports that cause, and everything
    /// else is the operation, upgraded to its network variant when the message
    /// carries one of the recognized network error codes.
    #[must_use]
    pub fn failure_kind(&self) -> Option<UpdateFailureKind> {
        let operation = self.failed_operation?;
        if operation == FailedOperation::Configuration {
            return Some(UpdateFailureKind::Configuration);
        }
        if operation == FailedOperation::Install
            && let Some(preparation) = self.preparation_failure
        {
            return Some(preparation.into());
        }
        if operation == FailedOperation::Download
            && let Some(download) = self.download_failure
        {
            return Some(download.into());
        }
        let network = self.message.as_deref().is_some_and(is_network_failure);
        Some(match (operation, network) {
            (FailedOperation::Check, true) => UpdateFailureKind::CheckNetwork,
            (FailedOperation::Download, true) => UpdateFailureKind::DownloadNetwork,
            (FailedOperation::Install, true) => UpdateFailureKind::InstallNetwork,
            (FailedOperation::Check, false) => UpdateFailureKind::Check,
            (FailedOperation::Download, false) => UpdateFailureKind::Download,
            (FailedOperation::Install, false) => UpdateFailureKind::Install,
            (FailedOperation::Configuration, _) => UpdateFailureKind::Configuration,
        })
    }

    /// The localized summary for this failure, or `None` when there is none.
    #[must_use]
    pub fn error_summary(&self, messages: &UpdateMessages) -> Option<&'static str> {
        self.failure_kind().map(|kind| kind.message(messages))
    }

    /// The semantic status the Web client renders.
    #[must_use]
    pub fn presentation(&self) -> UpdatePresentation {
        UpdatePresentation {
            phase: self.phase,
            version: self.version.clone(),
            percent: self.percent.map(|percent| percent.floor() as u32),
            failure: if self.is_error() {
                self.failure_kind()
            } else {
                None
            },
        }
    }

    /// The status line for this state.
    ///
    /// An idle state after a check reports the up-to-date copy; an error state
    /// reports its classified summary.
    #[must_use]
    pub fn status_text(&self, messages: &UpdateMessages) -> String {
        match self.phase {
            UpdatePhase::Idle => messages.current.to_owned(),
            UpdatePhase::Checking => messages.checking.to_owned(),
            UpdatePhase::Available => format_message(
                messages.available,
                "version",
                self.version.as_deref().unwrap_or_default(),
            ),
            UpdatePhase::Downloading => format_message(
                messages.downloading,
                "percent",
                &self.percent.unwrap_or(0.0).floor().to_string(),
            ),
            UpdatePhase::Verifying => messages.verifying.to_owned(),
            UpdatePhase::Installing => messages.installing.to_owned(),
            UpdatePhase::Ready => format_message(
                messages.downloaded_title,
                "version",
                self.version.as_deref().unwrap_or_default(),
            ),
            UpdatePhase::Error => self
                .error_summary(messages)
                .map_or_else(|| messages.failed_title.to_owned(), str::to_owned),
        }
    }

    /// The whitelisted record the qualification journal writes.
    ///
    /// Neither error text nor unexpected fields survive: only the phase, the
    /// target version, an integer percent while downloading, the failed
    /// operation, and one fixed error classification.
    #[must_use]
    pub fn journal_record(&self) -> UpdateJournalRecord {
        UpdateJournalRecord {
            phase: self.phase,
            target_version: self.version.clone(),
            percent: if self.phase == UpdatePhase::Downloading {
                self.percent.map(|percent| percent.floor() as u32)
            } else {
                None
            },
            failed_operation: if self.is_error() {
                self.failed_operation
            } else {
                None
            },
            error_code: if self.is_error() {
                Some(journal_error_code(self.message.as_deref()))
            } else {
                None
            },
        }
    }
}

/// Error codes the qualification journal classifies by substring.
pub const JOURNAL_ERROR_CODES: [&str; 8] = [
    "ETIMEDOUT",
    "ENOSPC",
    "ERR_INTERNET_DISCONNECTED",
    "ERR_CONNECTION_RESET",
    "ERR_CONNECTION_CLOSED",
    "ERR_NAME_NOT_RESOLVED",
    "ERR_UPDATER_INVALID_SIGNATURE",
    "ERR_UPDATER_CHECKSUM_MISMATCH",
];

/// Journal classification of an error message.
fn journal_error_code(message: Option<&str>) -> &'static str {
    let message = message.unwrap_or_default();
    JOURNAL_ERROR_CODES
        .into_iter()
        .find(|code| message.contains(*code))
        .unwrap_or("UNCLASSIFIED")
}

/// Semantic status content, with no localized copy and no diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePresentation {
    /// Current phase.
    pub phase: UpdatePhase,
    /// Target version, when one is known.
    pub version: Option<String>,
    /// Integer download percent.
    pub percent: Option<u32>,
    /// Failure classification for an error state.
    pub failure: Option<UpdateFailureKind>,
}

/// One whitelisted update journal record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateJournalRecord {
    /// Current phase.
    pub phase: UpdatePhase,
    /// Target version, when one is known.
    pub target_version: Option<String>,
    /// Integer download percent, only while downloading.
    pub percent: Option<u32>,
    /// Failed operation, only while in error.
    pub failed_operation: Option<FailedOperation>,
    /// Fixed error classification, only while in error.
    pub error_code: Option<&'static str>,
}

/// One failed update operation with the facts the shell may present.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateError {
    /// Diagnostic message.
    pub message: String,
    /// Filesystem cause, when the failing operation reported an error code.
    pub download_failure: Option<DownloadFailure>,
    /// Preparation cause, when the platform refused to prepare the update.
    pub preparation_failure: Option<PreparationFailure>,
    /// Safe diagnostics for the technical-details view.
    pub technical_details: Option<String>,
}

impl UpdateError {
    /// A plain failure with no classified cause.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            download_failure: None,
            preparation_failure: None,
            technical_details: None,
        }
    }

    /// A platform-preparation failure (`DesktopUpdatePreparationError`).
    #[must_use]
    pub fn preparation(
        kind: PreparationFailure,
        message: impl Into<String>,
        details: Option<String>,
    ) -> Self {
        Self {
            message: message.into(),
            download_failure: None,
            preparation_failure: Some(kind),
            technical_details: details,
        }
    }

    /// A filesystem failure, classified the way `downloadFailureDetails`
    /// classifies it; the technical details join the code, message, source
    /// path, and destination path, skipping the ones the error lacks.
    #[must_use]
    pub fn filesystem(
        code: &str,
        message: &str,
        path: Option<&str>,
        destination: Option<&str>,
    ) -> Self {
        let details = [Some(code), Some(message), path, destination]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            message: message.to_owned(),
            download_failure: DownloadFailure::from_code(code),
            preparation_failure: None,
            technical_details: Some(details),
        }
    }
}

/// Whether a message carries one of the oracle's network error codes as a
/// whole word.
fn is_network_failure(message: &str) -> bool {
    const NETWORK: [&str; 5] = [
        "ERR_CONNECTION_CLOSED",
        "ERR_CONNECTION_RESET",
        "ERR_INTERNET_DISCONNECTED",
        "ERR_NAME_NOT_RESOLVED",
        "ETIMEDOUT",
    ];
    message
        .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .any(|token| NETWORK.contains(&token))
}

/// The updater a packaged build provides.
///
/// Each method is one operation the oracle delegates to electron-updater. The
/// port implements none of them yet: a build without an update source wires
/// [`DisabledUpdateSource`], and [`UpdateCoordinator`] reports the oracle's
/// "no packaged update source" failure instead of opening a connection.
pub trait UpdateSource {
    /// Check the feed.
    ///
    /// `Ok(None)` means the feed offers no newer release. An error carries the
    /// facts the shell presents.
    ///
    /// # Errors
    /// Returns the failure to report as `failedOperation = check`.
    fn check(&mut self) -> Result<Option<String>, UpdateError>;

    /// Download and verify one version, reporting progress in percent.
    ///
    /// `Ok(true)` means the platform reported a prepared target; `Ok(false)`
    /// means it finished without reporting one, which the oracle treats as a
    /// failure (`platform preparation did not report readiness`).
    ///
    /// # Errors
    /// Returns the failure to report as `failedOperation = download`.
    fn download(
        &mut self,
        version: &str,
        progress: &mut dyn FnMut(f64),
    ) -> Result<bool, UpdateError>;

    /// Hand the prepared target to the platform installer.
    ///
    /// # Errors
    /// Returns the failure to report as `failedOperation = install`.
    fn install(&mut self, version: &str) -> Result<(), UpdateError>;
}

/// A build with no packaged update source.
#[derive(Clone, Copy, Debug, Default)]
pub struct DisabledUpdateSource;

impl UpdateSource for DisabledUpdateSource {
    fn check(&mut self) -> Result<Option<String>, UpdateError> {
        Err(UpdateError::new(NO_UPDATE_SOURCE))
    }

    fn download(
        &mut self,
        _version: &str,
        _progress: &mut dyn FnMut(f64),
    ) -> Result<bool, UpdateError> {
        Err(UpdateError::new(NO_UPDATE_SOURCE))
    }

    fn install(&mut self, _version: &str) -> Result<(), UpdateError> {
        Err(UpdateError::new(NO_UPDATE_SOURCE))
    }
}

/// Why ordinary updates are suspended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigurationFailure {
    /// The settings document could not be read at startup.
    Startup,
    /// The previous update target could not be retired.
    Cleanup,
}

/// The target the coordinator currently knows about.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Release {
    /// No candidate.
    None,
    /// Checked and newer than the installed version, not downloaded.
    Checked(String),
    /// Downloaded and verified, waiting for the installation confirmation.
    Downloaded(String),
    /// The installation was confirmed and handed to the platform.
    HandedOff(String),
}

impl Release {
    fn version(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Checked(version) | Self::Downloaded(version) | Self::HandedOff(version) => {
                Some(version)
            }
        }
    }

    fn is_downloaded(&self) -> bool {
        matches!(self, Self::Downloaded(_) | Self::HandedOff(_))
    }
}

/// Receives every published state.
pub type StateSink = Box<dyn FnMut(&UpdateState)>;

/// One updater target: check, download, and installation.
pub struct UpdateCoordinator<S: UpdateSource> {
    source: S,
    runtime: Runtime,
}

struct Runtime {
    current_version: Version,
    channel: UpdateChannel,
    enabled: bool,
    generation: u64,
    release: Release,
    configuration: Option<ConfigurationFailure>,
    state: UpdateState,
    disposed: bool,
    listener: Option<StateSink>,
}

impl Runtime {
    fn set_state(&mut self, state: UpdateState) {
        self.state = state;
        if let Some(listener) = self.listener.as_mut() {
            listener(&self.state);
        }
    }

    fn failure(&self, error: &UpdateError, operation: FailedOperation) -> UpdateState {
        UpdateState {
            phase: UpdatePhase::Error,
            version: self.release.version().map(str::to_owned),
            message: Some(error.message.clone()),
            technical_details: if operation == FailedOperation::Download
                || error.preparation_failure.is_some()
            {
                error.technical_details.clone()
            } else {
                None
            },
            percent: None,
            failed_operation: Some(operation),
            preparation_failure: error.preparation_failure,
            download_failure: if operation == FailedOperation::Download {
                error.download_failure
            } else {
                None
            },
        }
    }

    fn progress(&mut self, version: &str, percent: f64) {
        self.set_state(UpdateState::progress(version, percent));
    }
}

impl<S: UpdateSource> UpdateCoordinator<S> {
    /// Create a coordinator for one installed version.
    ///
    /// `enabled` is the oracle's `app.isPackaged && existsSync(app-update.yml)`:
    /// a build without a packaged update source reports
    /// [`NO_UPDATE_SOURCE`] instead of checking.
    ///
    /// # Errors
    /// Returns [`INVALID_CURRENT_VERSION`] when the installed version is not a
    /// semantic version, since no feed version could be compared against it.
    pub fn new(
        source: S,
        current_version: &str,
        channel: UpdateChannel,
        enabled: bool,
    ) -> Result<Self, String> {
        let version =
            Version::parse(current_version).map_err(|_| INVALID_CURRENT_VERSION.to_owned())?;
        Ok(Self {
            source,
            runtime: Runtime {
                current_version: version,
                channel,
                enabled,
                generation: 0,
                release: Release::None,
                configuration: None,
                state: UpdateState::idle(),
                disposed: false,
                listener: None,
            },
        })
    }

    /// Receive every state this coordinator publishes.
    pub fn subscribe(&mut self, listener: StateSink) {
        self.runtime.listener = Some(listener);
    }

    /// The latest published state.
    #[must_use]
    pub fn state(&self) -> &UpdateState {
        &self.runtime.state
    }

    /// The channel this coordinator follows.
    #[must_use]
    pub fn channel(&self) -> UpdateChannel {
        self.runtime.channel
    }

    /// The revision a confirmation must capture; a channel switch invalidates
    /// every older confirmation.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.runtime.generation
    }

    /// Why ordinary updates are suspended, independently of the last
    /// operation's result.
    #[must_use]
    pub fn configuration_failure(&self) -> Option<ConfigurationFailure> {
        self.runtime.configuration
    }

    /// Whether [`Self::dispose`] ran.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.runtime.disposed
    }

    /// Suspend ordinary updates when the settings document or the previous
    /// target is invalid.
    pub fn suspend_configuration(&mut self, detail: &str, reason: ConfigurationFailure) {
        let runtime = &mut self.runtime;
        if runtime.disposed {
            return;
        }
        runtime.configuration = Some(reason);
        runtime.set_state(UpdateState {
            phase: UpdatePhase::Error,
            message: Some(detail.to_owned()),
            failed_operation: Some(FailedOperation::Configuration),
            ..UpdateState::default()
        });
    }

    /// Persist a channel choice and drop the previous target.
    ///
    /// This is the coordinator half of the oracle's `switchChannel`: the
    /// caller persists the choice first (its `persist` step), and the next
    /// [`Self::check`] checks the new feed. The oracle also retires the
    /// previous library target here; with no library there is nothing to
    /// retire, only the recorded candidate.
    ///
    /// # Errors
    /// Returns [`DISPOSED`], or [`INSTALLATION_IN_PROGRESS`] while an
    /// installation is being prepared or was handed off.
    pub fn switch_channel(&mut self, channel: UpdateChannel) -> Result<(), String> {
        let runtime = &mut self.runtime;
        if runtime.disposed {
            return Err(DISPOSED.to_owned());
        }
        if runtime.state.phase == UpdatePhase::Installing
            || matches!(runtime.release, Release::HandedOff(_))
        {
            return Err(INSTALLATION_IN_PROGRESS.to_owned());
        }
        if channel == runtime.channel && runtime.configuration.is_none() {
            return Ok(());
        }
        runtime.generation += 1;
        runtime.release = Release::None;
        runtime.configuration = None;
        runtime.channel = channel;
        runtime.set_state(UpdateState::checking());
        Ok(())
    }

    /// Check metadata without downloading.
    ///
    /// An automatic check's failure is returned but not published, so a
    /// transient network error does not replace the visible status; a manual
    /// check publishes its failure.
    ///
    /// # Errors
    /// Returns [`DISPOSED`] after [`Self::dispose`].
    pub fn check(&mut self, manual: bool) -> Result<UpdateState, String> {
        let Self { source, runtime } = self;
        if runtime.disposed {
            return Err(DISPOSED.to_owned());
        }
        if runtime.configuration.is_some()
            || runtime.release.is_downloaded()
            || runtime.state.phase == UpdatePhase::Installing
        {
            return Ok(runtime.state.clone());
        }
        if !manual
            && runtime.state.phase == UpdatePhase::Error
            && runtime.state.failed_operation == Some(FailedOperation::Download)
        {
            return Ok(runtime.state.clone());
        }
        let result = if runtime.enabled {
            match source.check() {
                Err(error) => runtime.failure(&error, FailedOperation::Check),
                Ok(None) => {
                    runtime.release = Release::None;
                    UpdateState::idle()
                }
                Ok(Some(feed_version)) => match Version::parse(&feed_version) {
                    Err(_) => runtime.failure(
                        &UpdateError::new(INVALID_FEED_VERSION),
                        FailedOperation::Check,
                    ),
                    Ok(version) => {
                        if version > runtime.current_version {
                            runtime.release = Release::Checked(feed_version.clone());
                            UpdateState::available(&feed_version)
                        } else {
                            runtime.release = Release::None;
                            UpdateState::idle()
                        }
                    }
                },
            }
        } else {
            runtime.failure(&UpdateError::new(NO_UPDATE_SOURCE), FailedOperation::Check)
        };
        if manual || !result.is_error() {
            runtime.set_state(result.clone());
        }
        Ok(result)
    }

    /// Download one checked version, reporting progress as it runs.
    ///
    /// A stale revision or a suspended configuration returns the current state
    /// unchanged; a missing candidate and a mismatched version are refused.
    ///
    /// # Errors
    /// Returns [`NO_CHECKED_UPDATE`], [`STALE_DOWNLOAD_CONFIRMATION`], or
    /// [`DISPOSED`]. A download failure is reported as a state.
    pub fn download(&mut self, version: &str, revision: u64) -> Result<UpdateState, String> {
        let Self { source, runtime } = self;
        if runtime.disposed {
            return Err(DISPOSED.to_owned());
        }
        if revision != runtime.generation || runtime.configuration.is_some() {
            return Ok(runtime.state.clone());
        }
        if runtime.release.is_downloaded() || runtime.state.phase == UpdatePhase::Installing {
            return Ok(runtime.state.clone());
        }
        let Some(candidate) = runtime.release.version().map(str::to_owned) else {
            return Err(NO_CHECKED_UPDATE.to_owned());
        };
        if version != candidate {
            return Err(STALE_DOWNLOAD_CONFIRMATION.to_owned());
        }
        runtime.set_state(UpdateState::progress(version, 0.0));
        let mut progress = |percent: f64| runtime.progress(version, percent);
        match source.download(version, &mut progress) {
            Ok(true) => {
                runtime.release = Release::Downloaded(candidate);
                runtime.set_state(UpdateState::ready(version));
            }
            Ok(false) => {
                runtime.release = Release::Checked(candidate);
                let state = runtime.failure(
                    &UpdateError::new(PREPARATION_NOT_READY),
                    FailedOperation::Download,
                );
                runtime.set_state(state);
            }
            Err(error) => {
                runtime.release = Release::Checked(candidate);
                let state = runtime.failure(&error, FailedOperation::Download);
                runtime.set_state(state);
            }
        }
        Ok(runtime.state.clone())
    }

    /// Install a prepared target after a separate confirmation.
    ///
    /// `before_restart` completes task authorization, admission locking, and
    /// owned-process shutdown; returning `Ok(false)` keeps the target ready
    /// and does not install.
    ///
    /// # Errors
    /// Returns [`DISPOSED`], [`CHANNEL_NOT_READY`], or [`NOT_READY_TO_INSTALL`].
    /// A preparation or installation failure is reported as a state.
    pub fn install(
        &mut self,
        version: &str,
        revision: u64,
        before_restart: &mut dyn FnMut() -> Result<bool, String>,
    ) -> Result<UpdateState, String> {
        let Self { source, runtime } = self;
        if runtime.disposed {
            return Err(DISPOSED.to_owned());
        }
        if revision != runtime.generation {
            return Ok(runtime.state.clone());
        }
        if runtime.configuration.is_some() {
            return Err(CHANNEL_NOT_READY.to_owned());
        }
        let Some(candidate) = runtime.release.version().map(str::to_owned) else {
            return Err(NOT_READY_TO_INSTALL.to_owned());
        };
        if !runtime.release.is_downloaded() || version != candidate {
            return Err(NOT_READY_TO_INSTALL.to_owned());
        }
        runtime.set_state(UpdateState::installing(version));
        match before_restart() {
            Ok(true) => {}
            Ok(false) => {
                runtime.set_state(UpdateState::ready(version));
                return Ok(runtime.state.clone());
            }
            Err(message) => {
                let state = runtime.failure(&UpdateError::new(message), FailedOperation::Install);
                runtime.set_state(state);
                return Ok(runtime.state.clone());
            }
        }
        runtime.release = Release::HandedOff(candidate);
        if let Err(error) = source.install(version)
            && !(runtime.state.phase == UpdatePhase::Error
                && runtime.state.failed_operation == Some(FailedOperation::Install))
        {
            let state = runtime.failure(&error, FailedOperation::Install);
            runtime.set_state(state);
        }
        Ok(runtime.state.clone())
    }

    /// Drop the listener and refuse further work.
    ///
    /// The oracle also awaits pending library operations before removing its
    /// error listener; with no library there is nothing to await.
    pub fn dispose(&mut self) {
        self.runtime.disposed = true;
        self.runtime.listener = None;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::locale::{EN, ZH_CN};

    /// An update source whose three operations the tests script.
    #[derive(Default)]
    struct ScriptedSource {
        checked: Option<Result<Option<String>, UpdateError>>,
        downloaded: Option<Result<bool, UpdateError>>,
        installed: Option<Result<(), UpdateError>>,
        progress: Vec<f64>,
        handed_off: Vec<String>,
    }

    impl ScriptedSource {
        fn answering(check: Result<Option<String>, UpdateError>) -> Self {
            Self {
                checked: Some(check),
                ..Self::default()
            }
        }
    }

    impl UpdateSource for ScriptedSource {
        fn check(&mut self) -> Result<Option<String>, UpdateError> {
            self.checked.take().unwrap_or(Ok(None))
        }

        fn download(
            &mut self,
            _version: &str,
            progress: &mut dyn FnMut(f64),
        ) -> Result<bool, UpdateError> {
            for percent in self.progress.clone() {
                progress(percent);
            }
            self.downloaded.take().unwrap_or(Ok(true))
        }

        fn install(&mut self, version: &str) -> Result<(), UpdateError> {
            self.handed_off.push(version.to_owned());
            self.installed.take().unwrap_or(Ok(()))
        }
    }

    fn coordinator(source: ScriptedSource, current: &str) -> UpdateCoordinator<ScriptedSource> {
        UpdateCoordinator::new(source, current, UpdateChannel::Stable, true)
            .expect("the test version parses")
    }

    fn available_source(feed: &str) -> ScriptedSource {
        ScriptedSource::answering(Ok(Some(feed.to_owned())))
    }

    #[test]
    fn names_the_feed_after_the_channel() {
        assert_eq!(
            feed_file(UpdateChannel::Stable, Platform::MacOs).as_deref(),
            Ok("stable-mac.yml")
        );
        assert_eq!(
            feed_file(UpdateChannel::Nightly, Platform::MacOs).as_deref(),
            Ok("nightly-mac.yml")
        );
        assert_eq!(
            feed_file(UpdateChannel::Stable, Platform::Windows).as_deref(),
            Ok("stable.yml")
        );
        assert_eq!(
            feed_file(UpdateChannel::Nightly, Platform::Windows).as_deref(),
            Ok("nightly.yml")
        );
        assert_eq!(
            feed_file(UpdateChannel::Stable, Platform::Linux),
            Err("desktop auto-update: unsupported metadata platform linux".to_owned())
        );
    }

    #[test]
    fn resolves_the_channel_setting() {
        assert_eq!(UpdateChannel::from_value(None), Ok(UpdateChannel::Stable));
        assert_eq!(
            UpdateChannel::from_value(Some("")),
            Ok(UpdateChannel::Stable)
        );
        assert_eq!(
            UpdateChannel::from_value(Some("nightly")),
            Ok(UpdateChannel::Nightly)
        );
        assert_eq!(
            UpdateChannel::from_value(Some("beta")),
            Err(INVALID_CHANNEL.to_owned())
        );
    }

    #[test]
    fn builds_the_feed_request_headers() {
        let identity = FeedIdentity {
            config_version: SETTINGS_CONFIG_VERSION,
            channel: UpdateChannel::Nightly,
            unlocked: true,
            client_version: "0.1.0",
            bundled_dsh_version: "0.2.3",
            platform: Platform::Windows,
            arch: "x64",
            device_id: "device-1",
        };
        let headers = feed_headers(&identity).expect("the identity is supported");
        assert_eq!(
            headers.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            FEED_HEADERS.to_vec()
        );
        assert_eq!(headers[0].1, "1");
        assert_eq!(headers[1].1, "nightly");
        assert_eq!(headers[2].1, "explicit");
        assert_eq!(headers[3].1, "0.1.0");
        assert_eq!(headers[4].1, "0.2.3");
        assert_eq!(headers[5].1, "desktop-win");
        assert_eq!(headers[6].1, "x64");
        assert_eq!(headers[7].1, "device-1");

        let locked = FeedIdentity {
            unlocked: false,
            platform: Platform::MacOs,
            config_version: SETTINGS_CONFIG_VERSION_MISSING,
            ..identity
        };
        let headers = feed_headers(&locked).expect("the identity is supported");
        assert_eq!(headers[0].1, "0");
        assert_eq!(headers[2].1, "default");
        assert_eq!(headers[5].1, "desktop-mac");

        let arm = FeedIdentity {
            arch: "arm64",
            ..identity
        };
        assert_eq!(
            feed_headers(&arm).expect("arm64 is a feed architecture")[6].1,
            "arm64"
        );
        let bad_arch = FeedIdentity {
            arch: "ia32",
            ..identity
        };
        assert_eq!(
            feed_headers(&bad_arch),
            Err("desktop update: unsupported feed architecture ia32".to_owned())
        );
        let bad_platform = FeedIdentity {
            platform: Platform::Linux,
            ..identity
        };
        assert_eq!(
            feed_headers(&bad_platform),
            Err("desktop auto-update: unsupported metadata platform linux".to_owned())
        );
        let bad_version = FeedIdentity {
            config_version: "2",
            ..identity
        };
        assert_eq!(
            feed_headers(&bad_version),
            Err("desktop update: config version must be 0 or 1".to_owned())
        );
    }

    #[test]
    fn validates_timer_inputs() {
        assert_eq!(
            duration_ms("DSH_DESKTOP_UPDATE_HTTP_IDLE_TIMEOUT_MS", Some(999), 60_000),
            Err("DSH_DESKTOP_UPDATE_HTTP_IDLE_TIMEOUT_MS must be an integer from 1000 through 2147483647"
                .to_owned())
        );
        assert_eq!(duration_ms("X", None, 1_000), Ok(1_000));
        assert_eq!(
            duration_ms("X", Some(MAX_TIMER_MS), 1_000),
            Ok(MAX_TIMER_MS)
        );
        assert_eq!(MAX_TIMER_MS, 2_147_483_647);
    }

    #[test]
    fn validates_the_polling_schedule() {
        let defaults = ScheduleConfig::resolve(None, None, None).expect("the defaults are valid");
        assert_eq!(defaults.interval_ms, 600_000);
        assert_eq!(defaults.max_backoff_ms, 3_600_000);
        assert_eq!(defaults.jitter, 0.2);

        assert_eq!(
            ScheduleConfig::resolve(Some(60_000), Some(30_000), Some(0.1)),
            Err(INVALID_SCHEDULE.to_owned())
        );
        assert_eq!(
            ScheduleConfig::resolve(Some(60_000), Some(120_000), Some(1.5)),
            Err(INVALID_SCHEDULE.to_owned())
        );

        let exact = ScheduleConfig {
            interval_ms: 60_000,
            max_backoff_ms: 120_000,
            jitter: 0.0,
        };
        assert_eq!(exact.next_delay_ms(false, 120_000, 0.5), 60_000);
        assert_eq!(exact.next_delay_ms(true, 60_000, 0.5), 120_000);
        assert_eq!(exact.next_delay_ms(true, 120_000, 0.5), 120_000);

        // Jitter widens the delay around the base and never leaves the bounds.
        let jittered = ScheduleConfig {
            interval_ms: 60_000,
            max_backoff_ms: 120_000,
            jitter: 0.2,
        };
        assert_eq!(jittered.next_delay_ms(false, 0, 0.0), 48_000);
        assert_eq!(jittered.next_delay_ms(false, 0, 1.0), 72_000);
        assert_eq!(jittered.next_delay_ms(true, 60_000, 0.0), 96_000);
        assert_eq!(jittered.next_delay_ms(true, 60_000, 1.0), 120_000);
    }

    #[test]
    fn a_build_without_an_update_source_reports_it() {
        let mut updates = UpdateCoordinator::new(
            ScriptedSource::default(),
            "0.1.0",
            UpdateChannel::Stable,
            false,
        )
        .expect("the version parses");
        let silent = updates.check(false).expect("an automatic check returns");
        assert_eq!(silent.phase, UpdatePhase::Error);
        assert_eq!(silent.message.as_deref(), Some(NO_UPDATE_SOURCE));
        // An automatic failure is returned but not published.
        assert_eq!(updates.state().phase, UpdatePhase::Idle);

        let manual = updates.check(true).expect("a manual check returns");
        assert_eq!(manual.phase, UpdatePhase::Error);
        assert_eq!(manual.failed_operation, Some(FailedOperation::Check));
        assert_eq!(updates.state(), &manual);
        assert_eq!(
            manual.error_summary(&EN.update),
            Some(EN.update.check_failed)
        );
    }

    #[test]
    fn a_newer_feed_version_is_available() {
        let mut updates = coordinator(available_source("0.2.0"), "0.1.0");
        let state = updates.check(true).expect("the check runs");
        assert_eq!(state.phase, UpdatePhase::Available);
        assert_eq!(state.version.as_deref(), Some("0.2.0"));
        assert_eq!(updates.state(), &state);
    }

    #[test]
    fn an_equal_or_older_feed_version_stays_idle() {
        for feed in ["0.1.0", "0.0.9"] {
            let mut updates = coordinator(available_source(feed), "0.1.0");
            let state = updates.check(true).expect("the check runs");
            assert_eq!(state.phase, UpdatePhase::Idle, "{feed}");
            assert_eq!(state.version, None, "{feed}");
        }
    }

    #[test]
    fn an_invalid_feed_version_fails_the_check() {
        let mut updates = coordinator(available_source("1.0"), "0.1.0");
        let state = updates.check(true).expect("the check returns");
        assert_eq!(state.phase, UpdatePhase::Error);
        assert_eq!(state.message.as_deref(), Some(INVALID_FEED_VERSION));
        assert_eq!(state.failed_operation, Some(FailedOperation::Check));
    }

    #[test]
    fn download_reports_progress_and_verifies_at_the_end() {
        let source = ScriptedSource {
            progress: vec![0.0, 42.5, 100.0],
            ..available_source("0.2.0")
        };
        let mut updates = coordinator(source, "0.1.0");
        updates.check(true).expect("the check runs");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&observed);
        updates.subscribe(Box::new(move |state: &UpdateState| {
            sink.borrow_mut().push((state.phase, state.percent));
        }));
        let state = updates
            .download("0.2.0", updates.revision())
            .expect("the download runs");
        assert_eq!(state.phase, UpdatePhase::Ready);
        assert_eq!(state.version.as_deref(), Some("0.2.0"));
        assert_eq!(state.presentation().percent, None);
        assert_eq!(
            *observed.borrow(),
            vec![
                (UpdatePhase::Downloading, Some(0.0)),
                (UpdatePhase::Downloading, Some(0.0)),
                (UpdatePhase::Downloading, Some(42.5)),
                (UpdatePhase::Verifying, Some(100.0)),
                (UpdatePhase::Ready, None),
            ]
        );
    }

    #[test]
    fn a_download_that_reports_no_prepared_target_fails() {
        let source = ScriptedSource {
            downloaded: Some(Ok(false)),
            ..available_source("0.2.0")
        };
        let mut updates = coordinator(source, "0.1.0");
        updates.check(true).expect("the check runs");
        let state = updates
            .download("0.2.0", updates.revision())
            .expect("a silent platform reports a state");
        assert_eq!(state.phase, UpdatePhase::Error);
        assert_eq!(state.message.as_deref(), Some(PREPARATION_NOT_READY));
        assert_eq!(state.failed_operation, Some(FailedOperation::Download));
    }

    #[test]
    fn download_refuses_a_missing_or_stale_candidate() {
        let mut updates = coordinator(ScriptedSource::default(), "0.1.0");
        assert_eq!(
            updates.download("0.2.0", updates.revision()),
            Err(NO_CHECKED_UPDATE.to_owned())
        );

        let mut updates = coordinator(available_source("0.2.0"), "0.1.0");
        updates.check(true).expect("the check runs");
        assert_eq!(
            updates.download("0.3.0", updates.revision()),
            Err(STALE_DOWNLOAD_CONFIRMATION.to_owned())
        );
    }

    #[test]
    fn a_channel_switch_invalidates_an_older_confirmation() {
        let mut updates = coordinator(available_source("0.2.0"), "0.1.0");
        updates.check(true).expect("the check runs");
        let revision = updates.revision();
        updates
            .switch_channel(UpdateChannel::Nightly)
            .expect("the switch applies");
        assert_eq!(updates.revision(), revision + 1);
        assert_eq!(updates.state().phase, UpdatePhase::Checking);
        assert_eq!(updates.channel(), UpdateChannel::Nightly);
        // A stale confirmation returns the current state instead of an error.
        assert_eq!(
            updates
                .download("0.2.0", revision)
                .expect("the stale download is silent"),
            *updates.state()
        );
        assert_eq!(
            updates.install("0.2.0", revision, &mut || Ok(true)),
            Ok(updates.state().clone())
        );
        // Repeating the same healthy choice changes nothing.
        assert_eq!(updates.switch_channel(UpdateChannel::Nightly), Ok(()));
    }

    #[test]
    fn a_download_failure_carries_its_filesystem_cause() {
        let source = ScriptedSource {
            downloaded: Some(Err(UpdateError::filesystem(
                "ENOSPC",
                "no space left on device",
                Some("/var/updates"),
                Some("/var/updates/update.pkg"),
            ))),
            ..available_source("0.2.0")
        };
        let mut updates = coordinator(source, "0.1.0");
        updates.check(true).expect("the check runs");
        let state = updates
            .download("0.2.0", updates.revision())
            .expect("a failed download reports a state");
        assert_eq!(state.phase, UpdatePhase::Error);
        assert_eq!(state.failed_operation, Some(FailedOperation::Download));
        assert_eq!(state.version.as_deref(), Some("0.2.0"));
        assert_eq!(state.download_failure, Some(DownloadFailure::Space));
        assert_eq!(state.failure_kind(), Some(UpdateFailureKind::DownloadSpace));
        assert_eq!(
            state.error_summary(&EN.update),
            Some(EN.update.download_space_failed)
        );
        assert_eq!(
            state.technical_details.as_deref(),
            Some("ENOSPC\nno space left on device\n/var/updates\n/var/updates/update.pkg")
        );

        for (code, kind) in [
            ("EACCES", DownloadFailure::Permission),
            ("EPERM", DownloadFailure::Permission),
            ("EROFS", DownloadFailure::Permission),
            ("EBUSY", DownloadFailure::Busy),
        ] {
            assert_eq!(DownloadFailure::from_code(code), Some(kind), "{code}");
        }
        assert_eq!(DownloadFailure::from_code("EIO"), None);
        assert_eq!(DownloadFailure::Space.as_str(), "download-space");
    }

    #[test]
    fn a_network_failure_upgrades_the_operation() {
        let mut updates = coordinator(
            ScriptedSource::answering(Err(UpdateError::new(
                "net::ERR_CONNECTION_RESET while fetching the feed",
            ))),
            "0.1.0",
        );
        let state = updates.check(true).expect("the check returns");
        assert_eq!(state.failure_kind(), Some(UpdateFailureKind::CheckNetwork));
        assert_eq!(
            state.error_summary(&EN.update),
            Some(EN.update.check_network_failed)
        );

        // Only a whole token counts: a sentence about a timeout is not a code.
        let plain = UpdateState {
            phase: UpdatePhase::Error,
            failed_operation: Some(FailedOperation::Install),
            message: Some("timed out waiting for the installer".to_owned()),
            ..UpdateState::default()
        };
        assert_eq!(plain.failure_kind(), Some(UpdateFailureKind::Install));
        let reset = UpdateState {
            message: Some("ETIMEDOUT after 60s".to_owned()),
            ..plain
        };
        assert_eq!(
            reset.failure_kind(),
            Some(UpdateFailureKind::InstallNetwork)
        );
    }

    #[test]
    fn a_preparation_failure_reports_its_own_kind() {
        let prepared = UpdateState {
            phase: UpdatePhase::Error,
            failed_operation: Some(FailedOperation::Install),
            preparation_failure: Some(PreparationFailure::TasksUnavailable),
            ..UpdateState::default()
        };
        assert_eq!(
            prepared.failure_kind(),
            Some(UpdateFailureKind::TasksUnavailable)
        );
        assert_eq!(
            prepared.error_summary(&ZH_CN.update),
            Some(ZH_CN.update.tasks_unavailable)
        );
        assert_eq!(
            prepared.presentation().failure,
            Some(UpdateFailureKind::TasksUnavailable)
        );
        assert_eq!(UpdateFailureKind::StopFailed.as_str(), "stop-failed");

        // A preparation error carries its cause and safe details even when the
        // failing operation is not the download.
        let error = UpdateError::preparation(
            PreparationFailure::FullscreenTimeout,
            "could not exit fullscreen",
            Some("window state: fullscreen".to_owned()),
        );
        let mut runtime_state = prepared;
        runtime_state.preparation_failure = error.preparation_failure;
        runtime_state.technical_details = error.technical_details.clone();
        assert_eq!(
            runtime_state.failure_kind(),
            Some(UpdateFailureKind::FullscreenTimeout)
        );
        assert_eq!(
            runtime_state.technical_details.as_deref(),
            Some("window state: fullscreen")
        );
    }

    #[test]
    fn install_requires_a_prepared_target_and_can_decline() {
        let mut updates = coordinator(available_source("0.2.0"), "0.1.0");
        updates.check(true).expect("the check runs");
        assert_eq!(
            updates.install("0.2.0", updates.revision(), &mut || Ok(true)),
            Err(NOT_READY_TO_INSTALL.to_owned())
        );
        updates
            .download("0.2.0", updates.revision())
            .expect("the download runs");
        let declined = updates
            .install("0.2.0", updates.revision(), &mut || Ok(false))
            .expect("a declined confirmation reports a state");
        assert_eq!(declined.phase, UpdatePhase::Ready);
        assert_eq!(declined.version.as_deref(), Some("0.2.0"));
    }

    #[test]
    fn install_hands_off_after_the_restart_check() {
        let source = available_source("0.2.0");
        let mut updates = coordinator(source, "0.1.0");
        updates.check(true).expect("the check runs");
        updates
            .download("0.2.0", updates.revision())
            .expect("the download runs");
        let state = updates
            .install("0.2.0", updates.revision(), &mut || Ok(true))
            .expect("the handoff runs");
        assert_eq!(state.phase, UpdatePhase::Installing);
        assert_eq!(state.version.as_deref(), Some("0.2.0"));
        // A handed-off target refuses another channel switch.
        assert_eq!(
            updates.switch_channel(UpdateChannel::Nightly),
            Err(INSTALLATION_IN_PROGRESS.to_owned())
        );
    }

    #[test]
    fn a_suspended_configuration_stops_checks_until_a_switch() {
        let mut updates = coordinator(ScriptedSource::default(), "0.1.0");
        updates.suspend_configuration(
            "Settings file error; updates are paused",
            ConfigurationFailure::Startup,
        );
        assert_eq!(
            updates.configuration_failure(),
            Some(ConfigurationFailure::Startup)
        );
        let state = updates.state().clone();
        assert_eq!(state.phase, UpdatePhase::Error);
        assert_eq!(state.failed_operation, Some(FailedOperation::Configuration));
        assert_eq!(state.failure_kind(), Some(UpdateFailureKind::Configuration));
        assert_eq!(
            state.error_summary(&EN.update),
            Some(EN.update.configuration_failed)
        );
        // A check returns the suspended state without consulting the source.
        assert_eq!(updates.check(true).expect("the check returns"), state);
        assert_eq!(
            updates.download("0.2.0", updates.revision()),
            Ok(state.clone())
        );
        // Switching clears the suspension.
        updates
            .switch_channel(UpdateChannel::Nightly)
            .expect("the switch applies");
        assert_eq!(updates.configuration_failure(), None);
        assert_eq!(updates.state().phase, UpdatePhase::Checking);
    }

    #[test]
    fn the_journal_keeps_only_whitelisted_fields() {
        let state = UpdateState {
            phase: UpdatePhase::Error,
            version: Some("0.2.0".to_owned()),
            message: Some("net::ERR_UPDATER_CHECKSUM_MISMATCH at https://example.test".to_owned()),
            technical_details: Some("do not persist".to_owned()),
            percent: Some(12.9),
            failed_operation: Some(FailedOperation::Download),
            ..UpdateState::default()
        };
        let record = state.journal_record();
        assert_eq!(record.phase, UpdatePhase::Error);
        assert_eq!(record.target_version.as_deref(), Some("0.2.0"));
        assert_eq!(record.percent, None);
        assert_eq!(record.failed_operation, Some(FailedOperation::Download));
        assert_eq!(record.error_code, Some("ERR_UPDATER_CHECKSUM_MISMATCH"));

        let downloading = UpdateState::progress("0.2.0", 12.9);
        let record = downloading.journal_record();
        assert_eq!(record.percent, Some(12));
        assert_eq!(record.error_code, None);

        let unclassified = UpdateState {
            message: Some("something else".to_owned()),
            ..state
        };
        assert_eq!(
            unclassified.journal_record().error_code,
            Some("UNCLASSIFIED")
        );
    }

    #[test]
    fn a_disposed_coordinator_refuses_work() {
        let mut updates = coordinator(ScriptedSource::default(), "0.1.0");
        updates.dispose();
        assert!(updates.is_disposed());
        assert_eq!(updates.check(true), Err(DISPOSED.to_owned()));
        assert_eq!(
            updates.download("0.2.0", updates.revision()),
            Err(DISPOSED.to_owned())
        );
        assert_eq!(
            updates.install("0.2.0", updates.revision(), &mut || Ok(true)),
            Err(DISPOSED.to_owned())
        );
        assert_eq!(
            updates.switch_channel(UpdateChannel::Nightly),
            Err(DISPOSED.to_owned())
        );
    }

    #[test]
    fn renders_the_status_lines() {
        assert_eq!(
            UpdateState::idle().status_text(&EN.update),
            "You’re up to date!"
        );
        assert_eq!(
            UpdateState::checking().status_text(&EN.update),
            "Checking for updates…"
        );
        assert_eq!(
            UpdateState::available("0.2.0").status_text(&EN.update),
            "New version available: 0.2.0"
        );
        assert_eq!(
            UpdateState::progress("0.2.0", 41.9).status_text(&EN.update),
            "Downloading 41%…"
        );
        assert_eq!(
            UpdateState::progress("0.2.0", 100.0).status_text(&EN.update),
            "Verifying update files…"
        );
        assert_eq!(
            UpdateState::ready("0.2.0").status_text(&EN.update),
            "Version 0.2.0 is ready to install"
        );
        assert_eq!(
            UpdateState::installing("0.2.0").status_text(&ZH_CN.update),
            "正在准备重启…"
        );
        let error = UpdateState {
            phase: UpdatePhase::Error,
            failed_operation: Some(FailedOperation::Check),
            ..UpdateState::default()
        };
        assert_eq!(error.status_text(&EN.update), EN.update.check_failed);
        assert_eq!(
            render(EN.update.current_detail, "version", "0.1.0"),
            "Current version: 0.1.0"
        );
    }

    #[test]
    fn rejects_an_uncomparable_installed_version() {
        assert_eq!(
            UpdateCoordinator::new(
                ScriptedSource::default(),
                "dev",
                UpdateChannel::Stable,
                true
            )
            .err(),
            Some(INVALID_CURRENT_VERSION.to_owned())
        );
    }
}
