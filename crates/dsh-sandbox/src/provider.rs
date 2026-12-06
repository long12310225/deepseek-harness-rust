//! The local sandbox provider: config validation, chain caching, and `confine`.
//!
//! Ports `packages/sandbox/sandbox-local/src/index.ts` minus the Windows ACL
//! rung. The provider treats the policy as fully specified, caches the chain
//! verdict for its lifetime, and never returns the caller's argv unconfined.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::mode::{ConfinedSandboxMode, SandboxEnforcement, SandboxPolicy};
use crate::plan::{
    ConfinedWrap, Runner, RunnerFailureRule, RunnerProbe, RunnerPrograms, SandboxError,
    SandboxPlatform, SandboxUnavailableError, SelectedRunner, build_confined_wrap, select_runner,
};
use crate::profiles::bwrap_profile_args;

/// The argv to spawn in place of the caller's own, plus the facts a consumer
/// needs to classify the settled run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfinedArgv {
    /// The wrapped argv: runner, profile, `--`, then the caller's argv.
    pub argv: Vec<String>,
    /// How completely the selected backend enforces the policy's file effects.
    pub enforcement: SandboxEnforcement,
    /// The selected backend's denial dialect (case-insensitive stderr
    /// substrings). A consumer matches exactly these, never a cross-backend
    /// union.
    pub denial_signatures: Vec<String>,
    /// Structured runner-failure evidence rules. A consumer requires a matching
    /// fatal stderr line before checking denial signatures: runner failure means
    /// the command never ran, while denial means confinement worked and blocked
    /// it.
    pub runner_failure_rules: Vec<RunnerFailureRule>,
}

/// The process-confinement seam.
///
/// `confine` must return enforcing argv or fail closed at wrap or
/// runner-execution time; silent unconfined passthrough is forbidden.
pub trait SandboxProvider: Send + Sync {
    /// Wrap `argv` so it executes confined under `policy` on this host.
    ///
    /// # Errors
    ///
    /// [`SandboxError`] when no backend is usable or a granted root cannot be
    /// enforced; the caller's argv is then not runnable.
    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError>;
}

/// Provider configuration (the oracle's `Config`).
///
/// Every field is explicit; no environment variable decides which binary
/// confines a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxLocalConfig {
    /// Override the runner argv; bwrap-compatible profile arguments are appended.
    /// A non-empty override asserts full enforcement and skips built-in
    /// selection and probing.
    pub runner_command: Vec<String>,
    /// Case-insensitive stderr substrings emitted when a configured
    /// [`runner_command`](Self::runner_command) refuses its profile before
    /// executing the wrapped command.
    pub runner_failure_signatures: Vec<String>,
    /// Positive timeout in milliseconds for each functional probe.
    pub probe_timeout_ms: u64,
    /// Absolute path of the `landlock-run` launcher. Required for the Landlock
    /// rung: this port bundles no launcher, and a bare name would let the
    /// ambient `PATH` decide which binary confines a process.
    pub landlock_launcher: Option<PathBuf>,
    /// Absolute path of the `windows-acl-run` runner. When omitted the runner
    /// beside the running executable is used, which keeps the same property:
    /// only this installation decides which binary confines a process. A
    /// resolved path that does not exist fails closed at wrap time.
    pub windows_acl_runner: Option<PathBuf>,
}

impl Default for SandboxLocalConfig {
    fn default() -> Self {
        Self {
            runner_command: Vec::new(),
            runner_failure_signatures: Vec::new(),
            probe_timeout_ms: 5_000,
            landlock_launcher: None,
            windows_acl_runner: None,
        }
    }
}

impl SandboxLocalConfig {
    /// Validate the configuration the way the oracle's constructor does.
    ///
    /// # Errors
    ///
    /// Returns the oracle's exact diagnostic for a malformed pairing, a
    /// non-single-line signature, a zero probe bound, or a relative launcher.
    pub fn validate(&self) -> Result<(), String> {
        let runner = &self.runner_command;
        let signatures = &self.runner_failure_signatures;
        if runner.is_empty() && !signatures.is_empty() {
            return Err("sandbox-local: runnerFailureSignatures requires runnerCommand".to_owned());
        }
        if !runner.is_empty() && signatures.is_empty() {
            return Err(
                "sandbox-local: runnerCommand requires at least one runnerFailureSignatures entry"
                    .to_owned(),
            );
        }
        if signatures
            .iter()
            .any(|signature| signature.trim().is_empty() || signature.contains(['\r', '\n']))
        {
            return Err(
                "sandbox-local: runnerFailureSignatures entries must be non-empty single-line strings"
                    .to_owned(),
            );
        }
        // Zero would mean "unbounded" to a bounded probe, the opposite of what
        // the field promises.
        if self.probe_timeout_ms == 0 {
            return Err(
                "sandbox-local: probeTimeoutMs must be a positive finite number".to_owned(),
            );
        }
        match &self.landlock_launcher {
            Some(launcher) if !launcher.is_absolute() => Err(format!(
                "sandbox-local: landlockLauncher must be an absolute path, got {}",
                launcher.display()
            )),
            _ => match &self.windows_acl_runner {
                Some(runner) if !runner.is_absolute() => Err(format!(
                    "sandbox-local: windowsAclRunner must be an absolute path, got {}",
                    runner.display()
                )),
                _ => Ok(()),
            },
        }
    }
}

/// The denial dialect a configured `runnerCommand` is assumed to speak.
const RUNNER_COMMAND_DENIAL_SIGNATURES: [&str; 2] = ["read-only file system", "permission denied"];

/// Local process-sandbox provider.
///
/// Caches the chain verdict for its lifetime, so the functional probes spawn at
/// most once per candidate. Construct it with [`LocalSandboxProvider::for_host`]
/// for real use, or [`LocalSandboxProvider::new`] to inject a platform and a
/// probe verdict (tests, and exercising another platform's chain from any host).
pub struct LocalSandboxProvider {
    config: SandboxLocalConfig,
    platform: SandboxPlatform,
    probes: Box<dyn RunnerProbe>,
    /// The runner programs the selected rungs need, resolved once.
    programs: RunnerPrograms,
    /// The Windows ACL rung's provider-lifetime grants (owner of the standing
    /// workspace ACEs and the revocable temp ACEs).
    #[cfg(windows)]
    windows_acl: crate::windows::WindowsAclRung,
    /// Cached chain verdict; `None` until the first confined wrap needs it.
    selection: Mutex<Option<Option<SelectedRunner>>>,
}

impl LocalSandboxProvider {
    /// Build a provider over an explicit platform and probe.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxLocalConfig::validate`]'s diagnostic.
    pub fn new(
        config: SandboxLocalConfig,
        platform: SandboxPlatform,
        probes: Box<dyn RunnerProbe>,
    ) -> Result<Self, String> {
        config.validate()?;
        let programs = RunnerPrograms {
            landlock: config.landlock_launcher.clone(),
            windows_acl: config
                .windows_acl_runner
                .clone()
                .or_else(crate::plan::default_windows_acl_runner),
        };
        Ok(Self {
            config,
            platform,
            probes,
            programs,
            #[cfg(windows)]
            windows_acl: crate::windows::WindowsAclRung::new(),
            selection: Mutex::new(None),
        })
    }

    /// Build a provider for this host with the real functional probes.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxLocalConfig::validate`]'s diagnostic.
    pub fn for_host(config: SandboxLocalConfig) -> Result<Self, String> {
        let probe_timeout_ms = config.probe_timeout_ms;
        Self::new(
            config,
            SandboxPlatform::host(),
            Box::new(HostRunnerProbe::new(probe_timeout_ms)),
        )
    }

    /// This provider's configuration.
    #[must_use]
    pub fn config(&self) -> &SandboxLocalConfig {
        &self.config
    }

    /// The platform whose chain this provider walks.
    #[must_use]
    pub fn platform(&self) -> SandboxPlatform {
        self.platform
    }

    /// The selected runner for `mode`, resolving (and caching) the chain verdict
    /// once.
    ///
    /// # Errors
    ///
    /// [`SandboxUnavailableError`] when the platform has no chain or no
    /// candidate passes.
    pub fn selected(
        &self,
        mode: ConfinedSandboxMode,
    ) -> Result<SelectedRunner, SandboxUnavailableError> {
        let mut cached = self
            .selection
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if cached.is_none() {
            *cached = Some(select_runner(
                self.platform,
                self.probes.as_ref(),
                self.config.landlock_launcher.as_deref(),
            ));
        }
        match *cached {
            Some(Some(selected)) => Ok(selected),
            _ => Err(SandboxUnavailableError::new(mode, None)),
        }
    }

    /// Build the wrap for one confined policy, through the configured runner or
    /// the cached chain selection.
    ///
    /// # Errors
    ///
    /// [`SandboxError`] when the chain is unavailable, a granted root cannot be
    /// enforced, or the Windows rung cannot prepare its host state
    /// (`SANDBOX_PREPARATION_FAILED` / `SANDBOX_INVALID_TEMP_ROOT`).
    pub fn wrap_policy(&self, policy: &SandboxPolicy) -> Result<ConfinedWrap, SandboxError> {
        if !self.config.runner_command.is_empty() {
            let mut prefix = self.config.runner_command.clone();
            let policy = policy.clone().with_canonical_workspace_root();
            prefix.extend(bwrap_profile_args(&policy)?);
            return Ok(ConfinedWrap {
                runner: Runner::Bwrap,
                prefix,
                enforcement: SandboxEnforcement::Full,
                denial_signatures: RUNNER_COMMAND_DENIAL_SIGNATURES
                    .iter()
                    .map(|signature| (*signature).to_owned())
                    .collect(),
                runner_failure_rules: vec![RunnerFailureRule::new(
                    self.config.runner_failure_signatures.clone(),
                )],
            });
        }
        let selected = self.selected(policy.mode)?;
        #[cfg(windows)]
        if selected.runner == Runner::WindowsAcl {
            let policy = policy.clone().with_canonical_workspace_root();
            let runner = self.programs.windows_acl.clone().ok_or_else(|| {
                SandboxUnavailableError::new(
                    policy.mode,
                    Some(
                        "the windows-acl-run runner was not found beside the executable; install \
                         it next to dsh or configure an explicit runner path",
                    ),
                )
            })?;
            return self
                .windows_acl
                .wrap(&policy, &runner)
                .map_err(SandboxError::from);
        }
        build_confined_wrap(selected, policy, &self.programs)
    }
}

impl SandboxProvider for LocalSandboxProvider {
    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        let wrap = self.wrap_policy(policy)?;
        Ok(ConfinedArgv {
            argv: wrap.wrap(argv),
            enforcement: wrap.enforcement,
            denial_signatures: wrap.denial_signatures,
            runner_failure_rules: wrap.runner_failure_rules,
        })
    }
}

/// Provider teardown revokes the Windows rung's revocable (private-temp) grants;
/// the standing workspace ACEs stay by design (the cross-session reuse cache).
#[cfg(windows)]
impl Drop for LocalSandboxProvider {
    fn drop(&mut self) {
        // Cleanup failures are reported, not thrown: teardown must not abort.
        for failure in self.windows_acl.revoke_all() {
            eprintln!("dsh-sandbox: windows-acl grant cleanup: {failure}");
        }
    }
}

/// The host's real functional probes.
///
/// Each probe actually applies the backend's `read-only` profile around `true`
/// (or asks the launcher for its `--probe` verdict): a presence or version check
/// would miss a binary that starts but cannot confine.
#[derive(Clone, Copy, Debug)]
pub struct HostRunnerProbe {
    probe_timeout_ms: u64,
}

impl HostRunnerProbe {
    /// Build the host probe with its per-candidate timeout.
    #[must_use]
    pub fn new(probe_timeout_ms: u64) -> Self {
        Self { probe_timeout_ms }
    }
}

#[cfg(unix)]
impl RunnerProbe for HostRunnerProbe {
    fn bwrap(&self) -> bool {
        let policy = SandboxPolicy::new(ConfinedSandboxMode::ReadOnly, "/");
        let Ok(mut args) = bwrap_profile_args(&policy) else {
            return false;
        };
        // The profile is options only; bwrap needs a command or it prints usage
        // and exits nonzero, which used to look like an unusable backend.
        args.push("/bin/true".to_owned());
        run_probe("bwrap", &args, self.probe_timeout_ms).is_some_and(|probe| probe.status.success())
    }

    fn landlock(&self, launcher: &std::path::Path) -> Option<SandboxEnforcement> {
        let program = launcher.to_string_lossy();
        let probe = run_probe(&program, &["--probe".to_owned()], self.probe_timeout_ms)?;
        if !probe.status.success() {
            return None;
        }
        // The launcher's one report line is part of its CLI contract:
        // "landlock: partially enforced (older ABI)" vs "landlock: fully
        // enforced".
        Some(if probe.stdout.contains("partially enforced") {
            SandboxEnforcement::Partial
        } else {
            SandboxEnforcement::Full
        })
    }

    fn seatbelt(&self) -> bool {
        let policy = SandboxPolicy::new(ConfinedSandboxMode::ReadOnly, "/");
        let Ok(args) = crate::profiles::seatbelt_profile_args(&policy) else {
            return false;
        };
        run_probe("sandbox-exec", &args, self.probe_timeout_ms)
            .is_some_and(|probe| probe.status.success())
    }
}

/// No POSIX backend exists on this host, so every POSIX probe answers
/// "unusable"; the Windows ACL rung is a sole chain candidate and is therefore
/// selected without a probe.
#[cfg(not(any(unix, windows)))]
impl RunnerProbe for HostRunnerProbe {
    fn bwrap(&self) -> bool {
        let _ = self.probe_timeout_ms;
        false
    }

    fn landlock(&self, launcher: &std::path::Path) -> Option<SandboxEnforcement> {
        let _ = (launcher, self.probe_timeout_ms);
        None
    }

    fn seatbelt(&self) -> bool {
        let _ = self.probe_timeout_ms;
        false
    }
}

/// The Windows host's functional probe: run the real runner in read-only mode
/// (zero grants, no ACL mutation) around `cmd /c exit 0`, which exits 0 only when
/// the runner created the restricted token and spawned the child under it.
///
/// The win32 chain is a sole candidate, so the product never probes; the probe
/// exists for injected chains and mirrors the other rungs' shape.
#[cfg(windows)]
impl RunnerProbe for HostRunnerProbe {
    fn bwrap(&self) -> bool {
        false
    }

    fn landlock(&self, launcher: &std::path::Path) -> Option<SandboxEnforcement> {
        let _ = launcher;
        None
    }

    fn seatbelt(&self) -> bool {
        false
    }

    fn windows_acl(&self) -> bool {
        let Some(runner) = crate::plan::default_windows_acl_runner() else {
            return false;
        };
        let temp = std::env::temp_dir();
        let args = vec![
            "--workspace".to_owned(),
            temp.to_string_lossy().into_owned(),
            "--temp".to_owned(),
            temp.to_string_lossy().into_owned(),
            "--mode".to_owned(),
            "read-only".to_owned(),
            "--".to_owned(),
            "cmd".to_owned(),
            "/c".to_owned(),
            "exit".to_owned(),
            "0".to_owned(),
        ];
        run_probe(&runner.to_string_lossy(), &args, self.probe_timeout_ms)
            .is_some_and(|probe| probe.status.success())
    }
}

/// One probe's outcome.
#[cfg(any(unix, windows))]
struct ProbeOutput {
    status: std::process::ExitStatus,
    /// The probe's stdout; read only by the Landlock probe.
    #[cfg_attr(windows, allow(dead_code))]
    stdout: String,
}

/// Run one bounded probe: `None` when the program cannot start or the bound
/// expires (the child is killed first).
#[cfg(any(unix, windows))]
fn run_probe(program: &str, args: &[String], timeout_ms: u64) -> Option<ProbeOutput> {
    use std::io::Read;
    use std::time::{Duration, Instant};

    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                return None;
            }
        }
    };
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    Some(ProbeOutput { status, stdout })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingProbe {
        bwrap: bool,
        landlock: Option<SandboxEnforcement>,
        seatbelt: bool,
        calls: Arc<AtomicUsize>,
    }

    impl CountingProbe {
        fn new(
            bwrap: bool,
            landlock: Option<SandboxEnforcement>,
            seatbelt: bool,
        ) -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    bwrap,
                    landlock,
                    seatbelt,
                    calls: Arc::clone(&calls),
                },
                calls,
            )
        }
    }

    impl RunnerProbe for CountingProbe {
        fn bwrap(&self) -> bool {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.bwrap
        }

        fn landlock(&self, _launcher: &Path) -> Option<SandboxEnforcement> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.landlock
        }

        fn seatbelt(&self) -> bool {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seatbelt
        }
    }

    fn provider(
        config: SandboxLocalConfig,
        probe: CountingProbe,
    ) -> (LocalSandboxProvider, Arc<AtomicUsize>) {
        let calls = Arc::clone(&probe.calls);
        (
            LocalSandboxProvider::new(config, SandboxPlatform::Linux, Box::new(probe))
                .expect("provider"),
            calls,
        )
    }

    /// An absolute launcher path on the host running the test (`C:\…` on
    /// Windows, `/…` elsewhere), because the provider validates absoluteness the
    /// way the host's path rules define it.
    fn launcher() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\opt\landlock-run")
        } else {
            PathBuf::from("/opt/landlock-run")
        }
    }

    fn launcher_config() -> SandboxLocalConfig {
        SandboxLocalConfig {
            landlock_launcher: Some(launcher()),
            ..SandboxLocalConfig::default()
        }
    }

    #[test]
    fn a_confined_wrap_appends_the_separator_and_the_caller_argv() {
        let (provider, _calls) =
            provider(launcher_config(), CountingProbe::new(true, None, false).0);
        let policy = SandboxPolicy::new(ConfinedSandboxMode::WorkspaceWrite, "/ws");
        let confined = provider
            .confine(
                &["bash".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
                &policy,
            )
            .expect("confine");
        assert_eq!(confined.argv[0], "bwrap");
        assert_eq!(confined.argv[confined.argv.len() - 4], "--");
        assert_eq!(
            &confined.argv[confined.argv.len() - 3..],
            ["bash", "-c", "echo hi"]
        );
        assert_eq!(confined.enforcement, SandboxEnforcement::Full);
        assert_eq!(
            confined.denial_signatures,
            vec!["read-only file system".to_owned()]
        );
        assert_eq!(
            confined.runner_failure_rules[0].fatal_signatures,
            vec!["bwrap: ".to_owned()]
        );
    }

    #[test]
    fn the_chain_verdict_is_cached_after_the_first_wrap() {
        let (probe, calls) = CountingProbe::new(false, Some(SandboxEnforcement::Full), false);
        let (provider, _) = provider(launcher_config(), probe);
        let policy = SandboxPolicy::new(ConfinedSandboxMode::ReadOnly, "/ws");
        let first = provider
            .confine(&["true".to_owned()], &policy)
            .expect("first");
        assert_eq!(first.argv[0], launcher().to_string_lossy().into_owned());
        let second = provider
            .confine(&["true".to_owned()], &policy)
            .expect("second");
        assert_eq!(first, second);
        assert_eq!(
            provider
                .selected(ConfinedSandboxMode::ReadOnly)
                .expect("selected"),
            SelectedRunner {
                runner: Runner::Landlock,
                enforcement: SandboxEnforcement::Full,
            }
        );
        // bwrap and landlock are probed once each, never again.
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_configured_runner_command_skips_selection_and_asserts_full() {
        let (probe, calls) = CountingProbe::new(false, None, false);
        let (provider, _) = provider(
            SandboxLocalConfig {
                runner_command: vec!["fake-runner".to_owned(), "--flag".to_owned()],
                runner_failure_signatures: vec!["fake-runner: ".to_owned()],
                ..SandboxLocalConfig::default()
            },
            probe,
        );
        let policy = SandboxPolicy::new(ConfinedSandboxMode::WorkspaceWrite, "/ws");
        let confined = provider
            .confine(
                &["bash".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
                &policy,
            )
            .expect("confine");
        assert_eq!(
            confined.argv,
            vec![
                "fake-runner",
                "--flag",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--unshare-pid",
                "--proc",
                "/proc",
                "--die-with-parent",
                "--tmpfs",
                "/tmp",
                "--bind",
                "/ws",
                "/ws",
                "--",
                "bash",
                "-c",
                "echo hi",
            ]
        );
        assert_eq!(confined.enforcement, SandboxEnforcement::Full);
        assert_eq!(
            confined.denial_signatures,
            vec!["read-only file system", "permission denied"]
        );
        assert_eq!(
            confined.runner_failure_rules,
            vec![RunnerFailureRule::new(vec!["fake-runner: ".to_owned()])]
        );
        // The configured runner is the operator's assertion: no probe runs.
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_unavailable_chain_refuses_instead_of_running_unconfined() {
        let (provider, _calls) =
            provider(launcher_config(), CountingProbe::new(false, None, false).0);
        let policy = SandboxPolicy::new(ConfinedSandboxMode::WorkspaceWrite, "/ws");
        let error = provider
            .confine(&["bash".to_owned()], &policy)
            .expect_err("unavailable");
        assert_eq!(error.code(), crate::plan::SANDBOX_UNAVAILABLE);
        assert!(error.message().starts_with(
            "sandbox mode \"workspace-write\" is requested but no sandbox backend is usable"
        ));
    }

    #[test]
    fn config_validation_matches_the_oracle_diagnostics() {
        assert_eq!(SandboxLocalConfig::default().validate(), Ok(()));
        assert_eq!(
            SandboxLocalConfig {
                runner_failure_signatures: vec!["x".to_owned()],
                ..SandboxLocalConfig::default()
            }
            .validate()
            .expect_err("signatures without runner"),
            "sandbox-local: runnerFailureSignatures requires runnerCommand"
        );
        assert_eq!(
            SandboxLocalConfig {
                runner_command: vec!["fake".to_owned()],
                ..SandboxLocalConfig::default()
            }
            .validate()
            .expect_err("runner without signatures"),
            "sandbox-local: runnerCommand requires at least one runnerFailureSignatures entry"
        );
        for signature in ["", "   ", "a\nb"] {
            assert_eq!(
                SandboxLocalConfig {
                    runner_command: vec!["fake".to_owned()],
                    runner_failure_signatures: vec![signature.to_owned()],
                    ..SandboxLocalConfig::default()
                }
                .validate()
                .expect_err("bad signature"),
                "sandbox-local: runnerFailureSignatures entries must be non-empty single-line strings"
            );
        }
        assert_eq!(
            SandboxLocalConfig {
                probe_timeout_ms: 0,
                ..SandboxLocalConfig::default()
            }
            .validate()
            .expect_err("zero timeout"),
            "sandbox-local: probeTimeoutMs must be a positive finite number"
        );
        assert_eq!(
            SandboxLocalConfig {
                landlock_launcher: Some(PathBuf::from("landlock-run")),
                ..SandboxLocalConfig::default()
            }
            .validate()
            .expect_err("relative launcher"),
            "sandbox-local: landlockLauncher must be an absolute path, got landlock-run"
        );
    }

    #[test]
    fn the_host_probe_is_constructible_and_bounded() {
        // Detection is not asserted here: the host may have no sandbox at all.
        let probe = HostRunnerProbe::new(250);
        assert_eq!(probe.probe_timeout_ms, 250);
    }

    #[test]
    fn the_host_probe_detects_a_working_bwrap() {
        if std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        // The probe must append a command after the profile; a profile with no
        // command makes bwrap print usage and exit nonzero.
        assert!(HostRunnerProbe::new(5_000).bwrap());
    }
}
