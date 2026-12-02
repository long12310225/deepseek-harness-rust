//! Runner chains, functional probes, and mode -> confinement-plan resolution.
//!
//! Ports the selection half of `packages/sandbox/sandbox-local/src/index.ts`:
//! the per-platform runner chain, the functional probe verdicts, the denial and
//! runner-failure tables, and the wrap a selected runner produces. Selection is
//! by platform first, probes second: a platform's chain is probed in preference
//! order only when it has more than one candidate, so probing arbitrates and
//! never re-validates a choice that has no alternative.

use std::path::Path;

use crate::mode::{ConfinedSandboxMode, SandboxEnforcement, SandboxExecutionPolicy, SandboxPolicy};
use crate::profiles::{bwrap_profile_args, landlock_profile_args, seatbelt_profile_args};
use crate::roots::SandboxInvalidRootError;

/// Error code for a requested confined mode with no usable backend.
pub const SANDBOX_UNAVAILABLE: &str = "SANDBOX_UNAVAILABLE";

/// Thrown when confinement cannot be enforced for a requested mode.
///
/// The provider fails closed: the caller's argv is never returned unconfined, so
/// the command does not run. `HarnessError`-style code travels with the message
/// so callers can distinguish missing confinement from command failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct SandboxUnavailableError {
    /// Stable machine code (`SANDBOX_UNAVAILABLE`).
    pub code: &'static str,
    /// Model-facing explanation and the safe next step.
    pub message: String,
}

impl SandboxUnavailableError {
    /// Build the fail-closed refusal for one requested mode.
    ///
    /// `detail` carries the runner's matched fatal stderr line when a runner
    /// started but refused its profile; it is appended verbatim.
    #[must_use]
    pub fn new(mode: ConfinedSandboxMode, detail: Option<&str>) -> Self {
        let mut message = format!(
            "sandbox mode \"{}\" is requested but no sandbox backend is usable on this host; \
             refusing to run the command unconfined. Install bubblewrap or run a \
             Landlock-enforcing kernel (Linux), ensure sandbox-exec is usable (macOS), or ensure \
             the ACL restricted-token runner can start (Windows) — otherwise switch the consumer \
             to danger-full-access.",
            mode.as_str()
        );
        if let Some(detail) = detail {
            message.push_str(" Runner failure: ");
            message.push_str(detail);
        }
        Self {
            code: SANDBOX_UNAVAILABLE,
            message,
        }
    }

    /// Stable machine code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// Model-facing message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Every way confinement resolution can refuse before a command starts.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SandboxError {
    /// No usable backend on this host.
    #[error("{0}")]
    Unavailable(#[from] SandboxUnavailableError),
    /// A granted root cannot be enforced as spelled.
    #[error("{0}")]
    InvalidRoot(#[from] SandboxInvalidRootError),
    /// Host preparation for an enforceable mode failed; the command did not run.
    #[error("{0}")]
    Preparation(#[from] SandboxPreparationError),
}

impl SandboxError {
    /// Stable machine code of the refusal.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Unavailable(error) => error.code,
            Self::InvalidRoot(error) => error.code,
            Self::Preparation(error) => error.code,
        }
    }

    /// Model-facing message of the refusal.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Unavailable(error) => &error.message,
            Self::InvalidRoot(error) => &error.message,
            Self::Preparation(error) => &error.message,
        }
    }
}

/// `SandboxPreparationError` code: host preparation failed.
pub const SANDBOX_PREPARATION_FAILED: &str = "SANDBOX_PREPARATION_FAILED";

/// `SandboxPreparationError` code: the host temp root lies inside the workspace.
pub const SANDBOX_INVALID_TEMP_ROOT: &str = "SANDBOX_INVALID_TEMP_ROOT";

/// Thrown when host preparation for an enforceable mode fails.
///
/// The provider rolls back what it prepared before reporting this, and the
/// command never runs. The Windows ACL rung is its only producer in this port: a
/// capability-SID grant, a private temp directory, or the restricted-token
/// runner's own startup can fail even though the rung is selected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct SandboxPreparationError {
    /// Stable machine code ([`SANDBOX_PREPARATION_FAILED`] or
    /// [`SANDBOX_INVALID_TEMP_ROOT`]).
    pub code: &'static str,
    /// Names the preparation step and the safe next step.
    pub message: String,
}

impl SandboxPreparationError {
    /// One failed preparation step.
    ///
    /// `step` is the step name the message leads with; `cause` is the platform
    /// failure (`Win32Error` text or an aggregate of it and its cleanup).
    #[must_use]
    pub fn failed(step: &str, cause: &str) -> Self {
        Self {
            code: SANDBOX_PREPARATION_FAILED,
            message: format!(
                "sandbox-local: windows-acl {step} failed: {cause}. The command did not run; \
                 check that the current user can change permissions on the workspace and temp \
                 directories, or run with danger-full-access."
            ),
        }
    }

    /// One failed preparation step whose rollback also failed.
    #[must_use]
    pub fn failed_with_cleanup(step: &str, cause: &str) -> Self {
        Self {
            code: SANDBOX_PREPARATION_FAILED,
            message: format!(
                "sandbox-local: windows-acl {step} failed and its cleanup also failed: {cause}. \
                 The command did not run; check that the current user can change permissions on \
                 the workspace and temp directories, or run with danger-full-access."
            ),
        }
    }

    /// The host temp root lies inside the workspace, so a private temp directory
    /// under it would inherit the standing workspace grant.
    #[must_use]
    pub fn invalid_temp_root(workspace_root: &Path, temp_root: &Path) -> Self {
        Self {
            code: SANDBOX_INVALID_TEMP_ROOT,
            message: format!(
                "sandbox-local: windows-acl temp root must be outside the workspace: \
                 workspace={}; temp={}. A private temp directory there would inherit the \
                 workspace grant, so the command did not run. Set TEMP and TMP to a directory \
                 outside the workspace, or open a workspace that does not contain the temp \
                 directory.",
                workspace_root.display(),
                temp_root.display()
            ),
        }
    }

    /// Stable machine code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// Model-facing message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// One confinement backend a chain can select.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Runner {
    /// Linux `bwrap`.
    Bwrap,
    /// The `landlock-run` launcher.
    Landlock,
    /// macOS `sandbox-exec`.
    Seatbelt,
    /// The Windows ACL restricted-token runner (`windows-acl-run`).
    WindowsAcl,
}

impl Runner {
    /// Stable name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bwrap => "bubblewrap",
            Self::Landlock => "landlock",
            Self::Seatbelt => "seatbelt",
            Self::WindowsAcl => "windows-acl",
        }
    }

    /// The denial dialect this runner's kernel speaks.
    ///
    /// These are the case-insensitive stderr substrings a denied file effect
    /// produces under it — EROFS text under bwrap's read-only binds, EACCES under
    /// Landlock, EPERM under Seatbelt, and the ACL/dotnet/cmd wording under the
    /// Windows restricted token.
    #[must_use]
    pub fn denial_signatures(self) -> Vec<String> {
        match self {
            Self::Bwrap => vec!["read-only file system".to_owned()],
            Self::Landlock => vec!["permission denied".to_owned()],
            Self::Seatbelt => vec!["operation not permitted".to_owned()],
            Self::WindowsAcl => WINDOWS_ACL_DENIAL_SIGNATURES
                .iter()
                .map(|signature| (*signature).to_owned())
                .collect(),
        }
    }

    /// The structured runner-failure evidence rules for this runner.
    ///
    /// Landlock has a versioned exit-125 plus fatal-line launcher contract and
    /// the Windows ACL runner prints `windows-acl-run: <detail>` and exits 127.
    /// Bubblewrap's fatal paths exit 1, but its public contract does not reserve
    /// that status and `sandbox-exec` publishes no launcher-failure status, so
    /// those backends stay signature-only.
    #[must_use]
    pub fn runner_failure_rules(self) -> Vec<RunnerFailureRule> {
        match self {
            Self::Bwrap => vec![RunnerFailureRule::new(vec!["bwrap: ".to_owned()])],
            Self::Landlock => vec![RunnerFailureRule {
                allowed_exit_codes: vec![LANDLOCK_FAILURE_EXIT],
                fatal_signatures: vec![LANDLOCK_LAUNCHER_BIN.to_owned() + ": "],
                informational_lines: vec![
                    LANDLOCK_LAUNCHER_BIN.to_owned() + ": partial enforcement (older Landlock ABI)",
                ],
            }],
            Self::Seatbelt => vec![RunnerFailureRule::new(vec!["sandbox-exec: ".to_owned()])],
            // Exit-gated on 127 so a confined command that merely PRINTS the
            // signature is never misclassified as "the command did not run".
            Self::WindowsAcl => vec![RunnerFailureRule {
                allowed_exit_codes: vec![WINDOWS_ACL_RUNNER_FAILURE_EXIT],
                fatal_signatures: vec![WINDOWS_ACL_RUNNER_SIGNATURE.to_owned() + ": "],
                informational_lines: Vec::new(),
            }],
        }
    }
}

/// The launcher binary name inside the native Landlock package.
pub const LANDLOCK_LAUNCHER_BIN: &str = "landlock-run";

/// The launcher's exit code for every launcher-level failure.
pub const LANDLOCK_FAILURE_EXIT: i32 = 125;

/// The Windows ACL runner's documented failure exit (its own contract, distinct
/// from Landlock's 125).
pub const WINDOWS_ACL_RUNNER_FAILURE_EXIT: i32 = 127;

/// The Windows ACL runner's fatal-diagnostic signature prefix.
pub const WINDOWS_ACL_RUNNER_SIGNATURE: &str = "windows-acl-run";

/// The denial dialect a confined write produces on Windows.
///
/// pwsh/.NET: "Access to the path '...' is denied."; cmd: "Access is denied.";
/// Node EACCES: "permission denied"; EPERM: "operation not permitted".
pub const WINDOWS_ACL_DENIAL_SIGNATURES: [&str; 4] = [
    "access is denied",
    "access to the path",
    "permission denied",
    "operation not permitted",
];

/// Evidence that identifies a sandbox runner failing before it executes the
/// wrapped command.
///
/// A consumer first applies [`allowed_exit_codes`](Self::allowed_exit_codes)
/// when non-empty, removes [`informational_lines`](Self::informational_lines) by
/// case-insensitive exact line equality, then matches
/// [`fatal_signatures`](Self::fatal_signatures) case-insensitively within each
/// remaining stderr line. Exit status alone never proves runner failure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunnerFailureRule {
    /// Nonzero process exit codes on which this rule may match; empty permits
    /// any nonzero exit.
    pub allowed_exit_codes: Vec<i32>,
    /// Non-empty substrings identifying a fatal runner diagnostic on one stderr
    /// line.
    pub fatal_signatures: Vec<String>,
    /// Benign stderr lines excluded by exact full-line equality before fatal
    /// matching.
    pub informational_lines: Vec<String>,
}

impl RunnerFailureRule {
    /// A signature-only rule that matches any nonzero exit.
    #[must_use]
    pub fn new(fatal_signatures: Vec<String>) -> Self {
        Self {
            allowed_exit_codes: Vec::new(),
            fatal_signatures,
            informational_lines: Vec::new(),
        }
    }
}

/// A platform whose runner chain confines a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxPlatform {
    /// Linux: `bwrap` then the Landlock launcher.
    Linux,
    /// macOS: Seatbelt.
    MacOs,
    /// Windows: the ACL restricted-token runner.
    Windows,
    /// Anything else: no chain, so a confined call fails closed.
    Other,
}

impl SandboxPlatform {
    /// The platform this process runs on.
    #[must_use]
    pub fn host() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Other
        }
    }

    /// This platform's runner chain, in preference order.
    ///
    /// Linux prefers `bwrap` (its mount profile is closest to the mode
    /// vocabulary) over the Landlock launcher; macOS and Windows each have
    /// exactly one candidate, selected without a probe.
    ///
    /// The Windows rung is the ACL restricted-token runner: it creates a
    /// `WRITE_RESTRICTED` token carrying the workspace's capability SID and runs
    /// the command under it, so a confined preset is enforced instead of the
    /// pre-rung degradation. Its own failure to start still fails closed through
    /// its `windows-acl-run:` signature and exit 127, or through
    /// `SANDBOX_PREPARATION_FAILED` when a grant cannot be materialized.
    #[must_use]
    pub fn chain(self) -> &'static [Runner] {
        match self {
            Self::Linux => &[Runner::Bwrap, Runner::Landlock],
            Self::MacOs => &[Runner::Seatbelt],
            Self::Windows => &[Runner::WindowsAcl],
            Self::Other => &[],
        }
    }
}

/// Cheap presence detection for the three POSIX mechanisms.
///
/// Presence is diagnostic only: selection uses the functional probe, because a
/// present binary can still be unusable (no user namespaces, an unenforcing
/// kernel, a refused profile).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandboxCapabilities {
    /// A `bwrap` executable is on `PATH`.
    pub bwrap: bool,
    /// The kernel exposes the Landlock security directory.
    pub landlock: bool,
    /// A `sandbox-exec` executable is on `PATH`.
    pub seatbelt: bool,
}

impl SandboxCapabilities {
    /// Detect presence on this host.
    #[must_use]
    pub fn detect() -> Self {
        Self {
            bwrap: which("bwrap"),
            landlock: Path::new("/sys/kernel/security/landlock").exists(),
            seatbelt: which("sandbox-exec"),
        }
    }

    /// The best backend this host appears to have.
    #[must_use]
    pub fn backend(self) -> &'static str {
        if self.bwrap {
            "bubblewrap"
        } else if self.landlock {
            "landlock"
        } else if self.seatbelt {
            "seatbelt"
        } else {
            "none"
        }
    }
}

fn which(binary: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|directory| directory.join(binary).is_file())
}

/// The functional probe verdicts runner selection needs.
///
/// Implementors run the real backend (the provider's host probe) or answer from
/// fixtures (tests), exactly like the oracle's injectable `internals`.
pub trait RunnerProbe: Send + Sync {
    /// Whether `bwrap` can create its profile and run a command under it.
    fn bwrap(&self) -> bool;

    /// The Landlock launcher's probe verdict, or `None` when the launcher cannot
    /// confine anything on this host.
    fn landlock(&self, launcher: &Path) -> Option<SandboxEnforcement>;

    /// Whether `sandbox-exec` accepts and enforces its profile.
    fn seatbelt(&self) -> bool;

    /// Whether the Windows ACL runner creates its restricted token and spawns a
    /// child under it on this host.
    ///
    /// The win32 chain is a sole candidate, so the product never probes it; this
    /// answers for injected chains only, and the default keeps every other
    /// platform's chain walk unchanged.
    fn windows_acl(&self) -> bool {
        false
    }
}

/// The chain walk's verdict: which runner confines, and how completely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedRunner {
    /// The selected backend.
    pub runner: Runner,
    /// The enforcement completeness it achieves.
    pub enforcement: SandboxEnforcement,
}

/// Enforcement completeness a rung claims when selected WITHOUT a probe.
///
/// `bwrap` and Seatbelt govern every promised file effect by construction, so the
/// claim is a profile fact; Landlock is only ever selected through its probe,
/// whose report is what distinguishes full from per-ABI-partial; the Windows ACL
/// rung is always partial for its documented hard-link, unconfined-read, and
/// AppContainer-ACL boundaries.
#[must_use]
pub fn static_enforcement(runner: Runner) -> SandboxEnforcement {
    match runner {
        Runner::Bwrap | Runner::Landlock | Runner::Seatbelt => SandboxEnforcement::Full,
        Runner::WindowsAcl => SandboxEnforcement::Partial,
    }
}

/// Walk `platform`'s chain and return the first usable runner.
///
/// A sole candidate needs no arbitration; its execution-time refusal still fails
/// closed. Returns `None` when the platform has no chain or no candidate passes.
#[must_use]
pub fn select_runner(
    platform: SandboxPlatform,
    probe: &dyn RunnerProbe,
    landlock_launcher: Option<&Path>,
) -> Option<SelectedRunner> {
    let chain = platform.chain();
    let first = *chain.first()?;
    if chain.len() == 1 {
        return Some(SelectedRunner {
            runner: first,
            enforcement: static_enforcement(first),
        });
    }
    for runner in chain {
        if let Some(enforcement) = probe_runner(*runner, probe, landlock_launcher) {
            return Some(SelectedRunner {
                runner: *runner,
                enforcement,
            });
        }
    }
    None
}

/// One rung's functional probe.
fn probe_runner(
    runner: Runner,
    probe: &dyn RunnerProbe,
    landlock_launcher: Option<&Path>,
) -> Option<SandboxEnforcement> {
    match runner {
        Runner::Bwrap => probe.bwrap().then_some(SandboxEnforcement::Full),
        Runner::Landlock => probe.landlock(landlock_launcher?),
        Runner::Seatbelt => probe.seatbelt().then_some(SandboxEnforcement::Full),
        Runner::WindowsAcl => probe.windows_acl().then_some(SandboxEnforcement::Partial),
    }
}

/// The runner programs a chain's installed rungs need, resolved once.
///
/// The Landlock launcher and the Windows ACL runner are separate native units
/// this port does not bundle inside the library; both must be absolute so the
/// ambient `PATH` can never decide which binary confines a process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunnerPrograms {
    /// Absolute path of the `landlock-run` launcher.
    pub landlock: Option<std::path::PathBuf>,
    /// Absolute path of the `windows-acl-run` runner.
    pub windows_acl: Option<std::path::PathBuf>,
}

impl RunnerPrograms {
    /// Resolve the programs for this host: an explicit Landlock launcher plus the
    /// Windows runner sitting beside the running executable.
    ///
    /// A host without the Windows runner resolves `None` here and fails closed at
    /// `build_confined_wrap` instead of silently running unconfined.
    #[must_use]
    pub fn for_host(landlock: Option<std::path::PathBuf>) -> Self {
        Self {
            landlock,
            windows_acl: default_windows_acl_runner(),
        }
    }
}

/// The installed `windows-acl-run` runner on a Windows host, if any.
#[must_use]
pub fn default_windows_acl_runner() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        crate::windows::default_runner_path()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The Windows ACL runner invocation for one policy.
///
/// The shape is the oracle's stable argv contract:
/// `[runner, '--workspace', <dir>, '--temp', <dir>, '--mode', <mode>,
/// ['--write-sid', <sid>, '--temp-write-sid', <sid>]]`. A caller that already
/// materialized the capability grants passes both SIDs (the runner then neither
/// grants nor revokes); a caller without them passes the ambient temp ROOT and
/// the runner creates and removes a private child directory for that one
/// invocation.
#[must_use]
pub fn windows_acl_prefix(
    runner: &Path,
    policy: &SandboxPolicy,
    temp: &Path,
    write_sid: Option<&str>,
    temp_write_sid: Option<&str>,
) -> Vec<String> {
    let mut prefix = vec![
        runner.to_string_lossy().into_owned(),
        "--workspace".to_owned(),
        policy.workspace_root.to_string_lossy().into_owned(),
        "--temp".to_owned(),
        temp.to_string_lossy().into_owned(),
        "--mode".to_owned(),
        policy.mode.as_str().to_owned(),
    ];
    if let (Some(write_sid), Some(temp_write_sid)) = (write_sid, temp_write_sid) {
        prefix.push("--write-sid".to_owned());
        prefix.push(write_sid.to_owned());
        prefix.push("--temp-write-sid".to_owned());
        prefix.push(temp_write_sid.to_owned());
    }
    prefix
}

/// One selected runner's invocation for one policy — the wrap without a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfinedWrap {
    /// The selected backend.
    pub runner: Runner,
    /// Runner program plus profile arguments, before the `--` separator.
    pub prefix: Vec<String>,
    /// How completely this backend enforces the policy for this wrap.
    pub enforcement: SandboxEnforcement,
    /// The backend's denial dialect.
    pub denial_signatures: Vec<String>,
    /// The backend's structured runner-failure rules.
    pub runner_failure_rules: Vec<RunnerFailureRule>,
}

impl ConfinedWrap {
    /// Wrap one exact caller argv: `prefix`, `--`, then the argv unchanged.
    #[must_use]
    pub fn wrap(&self, argv: &[String]) -> Vec<String> {
        let mut wrapped = self.prefix.clone();
        wrapped.push("--".to_owned());
        wrapped.extend(argv.iter().cloned());
        wrapped
    }
}

/// Build the wrap for one selected runner and policy.
///
/// The policy's workspace root is canonicalized first: the enforcement layers
/// compare resolved paths, so an as-spelled root would grant nothing.
///
/// A caller that has NOT materialized the Windows capability grants (the pure
/// `resolve_plan` path) receives the runner's standalone shape: the ambient temp
/// ROOT, from which the runner creates and removes a private child directory for
/// that one invocation.
///
/// # Errors
///
/// [`SandboxError::InvalidRoot`] for an extra root the policy cannot grant, and
/// [`SandboxError::Unavailable`] for the impossible Landlock-or-Windows-runner
/// case (which selection already excludes on a host that has them).
pub fn build_confined_wrap(
    selected: SelectedRunner,
    policy: &SandboxPolicy,
    programs: &RunnerPrograms,
) -> Result<ConfinedWrap, SandboxError> {
    let policy = policy.clone().with_canonical_workspace_root();
    let profile = match selected.runner {
        Runner::Bwrap => {
            let mut prefix = vec!["bwrap".to_owned()];
            prefix.extend(bwrap_profile_args(&policy)?);
            prefix
        }
        Runner::Landlock => {
            let launcher = programs
                .landlock
                .as_deref()
                .ok_or_else(|| SandboxUnavailableError::new(policy.mode, None))?;
            let mut prefix = vec![launcher.to_string_lossy().into_owned()];
            prefix.extend(landlock_profile_args(&policy)?);
            prefix
        }
        Runner::Seatbelt => {
            let mut prefix = vec!["sandbox-exec".to_owned()];
            prefix.extend(seatbelt_profile_args(&policy)?);
            prefix
        }
        Runner::WindowsAcl => {
            let runner = programs.windows_acl.as_deref().ok_or_else(|| {
                SandboxUnavailableError::new(
                    policy.mode,
                    Some(
                        "the windows-acl-run runner was not found beside the executable; install \
                         it next to dsh or configure an explicit runner path",
                    ),
                )
            })?;
            let temp = std::env::temp_dir();
            windows_acl_prefix(runner, &policy, &temp, None, None)
        }
    };
    Ok(ConfinedWrap {
        runner: selected.runner,
        prefix: profile,
        enforcement: selected.enforcement,
        denial_signatures: selected.runner.denial_signatures(),
        runner_failure_rules: selected.runner.runner_failure_rules(),
    })
}

/// The confinement decision for one resolved execution policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfinementPlan {
    /// `danger-full-access`: the caller's argv runs as-is.
    Unconfined,
    /// A runner must wrap the caller's argv.
    Confined(ConfinedWrap),
}

impl ConfinementPlan {
    /// Whether this plan requires a runner.
    #[must_use]
    pub fn is_confined(&self) -> bool {
        matches!(self, Self::Confined(_))
    }

    /// The argv to spawn: the caller's unchanged, or the runner's wrap.
    #[must_use]
    pub fn wrap(&self, argv: &[String]) -> Vec<String> {
        match self {
            Self::Unconfined => argv.to_vec(),
            Self::Confined(confined) => confined.wrap(argv),
        }
    }
}

/// Resolve one execution policy into a confinement plan on `platform`.
///
/// `danger-full-access` resolves to [`ConfinementPlan::Unconfined`] without
/// consulting any backend. Every confined mode either produces a wrap or fails
/// closed.
///
/// # Errors
///
/// [`SandboxError::Unavailable`] when the chain has no usable runner, and
/// [`SandboxError::InvalidRoot`] when an extra grant cannot be enforced.
pub fn resolve_plan(
    policy: &SandboxExecutionPolicy,
    platform: SandboxPlatform,
    probe: &dyn RunnerProbe,
    landlock_launcher: Option<&Path>,
) -> Result<ConfinementPlan, SandboxError> {
    let Some(mode) = policy.mode.confined() else {
        return Ok(ConfinementPlan::Unconfined);
    };
    let selected = select_runner(platform, probe, landlock_launcher)
        .ok_or_else(|| SandboxUnavailableError::new(mode, None))?;
    let confined = policy
        .confined()
        .expect("a confined mode yields a confined policy");
    let programs = RunnerPrograms::for_host(landlock_launcher.map(Path::to_path_buf));
    Ok(ConfinementPlan::Confined(build_confined_wrap(
        selected, &confined, &programs,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mode::{SandboxExecutionPolicy, SandboxMode};
    use std::path::PathBuf;

    /// A probe whose verdicts the test decides.
    struct FakeProbe {
        bwrap: bool,
        landlock: Option<SandboxEnforcement>,
        seatbelt: bool,
        calls: std::sync::Mutex<Vec<&'static str>>,
    }

    impl FakeProbe {
        fn new(bwrap: bool, landlock: Option<SandboxEnforcement>, seatbelt: bool) -> Self {
            Self {
                bwrap,
                landlock,
                seatbelt,
                calls: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().expect("calls").clone()
        }
    }

    impl RunnerProbe for FakeProbe {
        fn bwrap(&self) -> bool {
            self.calls.lock().expect("calls").push("bwrap");
            self.bwrap
        }

        fn landlock(&self, _launcher: &Path) -> Option<SandboxEnforcement> {
            self.calls.lock().expect("calls").push("landlock");
            self.landlock
        }

        fn seatbelt(&self) -> bool {
            self.calls.lock().expect("calls").push("seatbelt");
            self.seatbelt
        }
    }

    fn execution(mode: SandboxMode) -> SandboxExecutionPolicy {
        SandboxExecutionPolicy::new(mode, "/ws")
    }

    fn launcher() -> PathBuf {
        PathBuf::from("/opt/landlock-run")
    }

    #[test]
    fn danger_full_access_resolves_unconfined_without_consulting_a_runner() {
        let probe = FakeProbe::new(false, None, false);
        let plan = resolve_plan(
            &execution(SandboxMode::DangerFullAccess),
            SandboxPlatform::Linux,
            &probe,
            Some(&launcher()),
        )
        .expect("plan");
        assert_eq!(plan, ConfinementPlan::Unconfined);
        assert_eq!(plan.wrap(&["bash".to_owned()]), vec!["bash".to_owned()]);
        assert!(probe.calls().is_empty());
    }

    #[test]
    fn linux_probes_bwrap_first_and_wraps_with_its_dialect() {
        let probe = FakeProbe::new(true, Some(SandboxEnforcement::Partial), false);
        let plan = resolve_plan(
            &execution(SandboxMode::ReadOnly),
            SandboxPlatform::Linux,
            &probe,
            Some(&launcher()),
        )
        .expect("plan");
        let ConfinementPlan::Confined(confined) = plan else {
            panic!("expected confinement");
        };
        assert_eq!(confined.runner, Runner::Bwrap);
        assert_eq!(confined.enforcement, SandboxEnforcement::Full);
        assert_eq!(
            confined.denial_signatures,
            vec!["read-only file system".to_owned()]
        );
        assert_eq!(
            confined.runner_failure_rules[0].fatal_signatures,
            vec!["bwrap: ".to_owned()]
        );
        // The launcher probe is never consulted once bwrap answers.
        assert_eq!(probe.calls(), vec!["bwrap"]);
        assert_eq!(
            confined.wrap(&["bash".to_owned(), "-c".to_owned(), "true".to_owned()]),
            vec![
                "bwrap",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--unshare-pid",
                "--proc",
                "/proc",
                "--die-with-parent",
                "--",
                "bash",
                "-c",
                "true",
            ]
        );
    }

    #[test]
    fn linux_falls_back_to_the_landlock_launcher_when_bwrap_is_unusable() {
        let probe = FakeProbe::new(false, Some(SandboxEnforcement::Partial), false);
        let plan = resolve_plan(
            &execution(SandboxMode::WorkspaceWrite),
            SandboxPlatform::Linux,
            &probe,
            Some(&launcher()),
        )
        .expect("plan");
        let ConfinementPlan::Confined(confined) = plan else {
            panic!("expected confinement");
        };
        assert_eq!(confined.runner, Runner::Landlock);
        // The probed verdict is carried, not a static full claim.
        assert_eq!(confined.enforcement, SandboxEnforcement::Partial);
        assert_eq!(
            confined.denial_signatures,
            vec!["permission denied".to_owned()]
        );
        assert_eq!(
            confined.prefix,
            vec![
                "/opt/landlock-run",
                "--ro",
                "/",
                "--rw",
                "/dev/null",
                "--rw",
                "/tmp",
                "--rw",
                "/ws",
            ]
        );
        let rule = &confined.runner_failure_rules[0];
        assert_eq!(rule.allowed_exit_codes, vec![LANDLOCK_FAILURE_EXIT]);
        assert_eq!(rule.fatal_signatures, vec!["landlock-run: ".to_owned()]);
        assert_eq!(
            rule.informational_lines,
            vec!["landlock-run: partial enforcement (older Landlock ABI)".to_owned()]
        );
        assert_eq!(probe.calls(), vec!["bwrap", "landlock"]);
    }

    #[test]
    fn landlock_is_unusable_without_a_configured_launcher() {
        let probe = FakeProbe::new(false, Some(SandboxEnforcement::Full), false);
        let error = resolve_plan(
            &execution(SandboxMode::ReadOnly),
            SandboxPlatform::Linux,
            &probe,
            None,
        )
        .expect_err("no launcher");
        assert_eq!(error.code(), SANDBOX_UNAVAILABLE);
        assert_eq!(probe.calls(), vec!["bwrap"]);
    }

    #[test]
    fn a_linux_chain_with_no_usable_rung_fails_closed() {
        let probe = FakeProbe::new(false, None, false);
        let error = resolve_plan(
            &execution(SandboxMode::WorkspaceWrite),
            SandboxPlatform::Linux,
            &probe,
            Some(&launcher()),
        )
        .expect_err("unavailable");
        assert_eq!(
            error,
            SandboxError::Unavailable(SandboxUnavailableError::new(
                ConfinedSandboxMode::WorkspaceWrite,
                None
            ))
        );
        assert!(error.message().contains("no sandbox backend is usable"));
    }

    #[test]
    fn macos_selects_seatbelt_without_probing() {
        let probe = FakeProbe::new(false, None, false);
        let plan = resolve_plan(
            &execution(SandboxMode::ReadOnly),
            SandboxPlatform::MacOs,
            &probe,
            None,
        )
        .expect("plan");
        let ConfinementPlan::Confined(confined) = plan else {
            panic!("expected confinement");
        };
        assert_eq!(confined.runner, Runner::Seatbelt);
        assert_eq!(confined.enforcement, SandboxEnforcement::Full);
        assert_eq!(
            confined.denial_signatures,
            vec!["operation not permitted".to_owned()]
        );
        assert_eq!(
            confined.runner_failure_rules[0].fatal_signatures,
            vec!["sandbox-exec: ".to_owned()]
        );
        assert_eq!(confined.prefix[0], "sandbox-exec");
        assert_eq!(confined.prefix[1], "-p");
        // A sole candidate is selected without any probe.
        assert!(probe.calls().is_empty());
    }

    #[test]
    fn windows_chains_to_the_acl_rung_with_partial_enforcement() {
        assert_eq!(SandboxPlatform::Windows.chain(), &[Runner::WindowsAcl]);
        assert_eq!(
            static_enforcement(Runner::WindowsAcl),
            SandboxEnforcement::Partial
        );
        assert_eq!(
            Runner::WindowsAcl.denial_signatures(),
            vec![
                "access is denied",
                "access to the path",
                "permission denied",
                "operation not permitted",
            ]
        );
        let rule = &Runner::WindowsAcl.runner_failure_rules()[0];
        assert_eq!(
            rule.allowed_exit_codes,
            vec![WINDOWS_ACL_RUNNER_FAILURE_EXIT]
        );
        assert_eq!(rule.fatal_signatures, vec!["windows-acl-run: ".to_owned()]);
        assert_eq!(Runner::WindowsAcl.as_str(), "windows-acl");
    }

    #[test]
    fn the_windows_rung_fails_closed_without_its_runner_program() {
        let selected = SelectedRunner {
            runner: Runner::WindowsAcl,
            enforcement: SandboxEnforcement::Partial,
        };
        let policy = SandboxPolicy::new(ConfinedSandboxMode::WorkspaceWrite, "C:\\ws");
        let error = build_confined_wrap(selected, &policy, &RunnerPrograms::default())
            .expect_err("no runner program");
        assert_eq!(error.code(), SANDBOX_UNAVAILABLE);
        assert!(
            error
                .message()
                .contains("windows-acl-run runner was not found")
        );
    }

    #[test]
    fn the_windows_runner_argv_carries_the_policy_and_its_optional_capabilities() {
        let policy = SandboxPolicy::new(ConfinedSandboxMode::WorkspaceWrite, "C:\\ws");
        let standalone = windows_acl_prefix(
            Path::new("C:\\dsh\\windows-acl-run.exe"),
            &policy,
            Path::new("C:\\temp"),
            None,
            None,
        );
        assert_eq!(
            standalone,
            vec![
                "C:\\dsh\\windows-acl-run.exe",
                "--workspace",
                "C:\\ws",
                "--temp",
                "C:\\temp",
                "--mode",
                "workspace-write",
            ]
        );
        let seam_managed = windows_acl_prefix(
            Path::new("C:\\dsh\\windows-acl-run.exe"),
            &policy,
            Path::new("C:\\temp\\dsh-x"),
            Some("S-1-4-1-2"),
            Some("S-1-4-3-4-1"),
        );
        assert_eq!(
            &seam_managed[seam_managed.len() - 4..],
            [
                "--write-sid",
                "S-1-4-1-2",
                "--temp-write-sid",
                "S-1-4-3-4-1"
            ]
        );
    }

    #[test]
    fn the_unavailable_text_is_the_oracle_text() {
        assert_eq!(
            SandboxUnavailableError::new(ConfinedSandboxMode::ReadOnly, None).message,
            "sandbox mode \"read-only\" is requested but no sandbox backend is usable on this host; \
             refusing to run the command unconfined. Install bubblewrap or run a Landlock-enforcing \
             kernel (Linux), ensure sandbox-exec is usable (macOS), or ensure the ACL \
             restricted-token runner can start (Windows) — otherwise switch the consumer to \
             danger-full-access."
        );
        assert_eq!(
            SandboxUnavailableError::new(
                ConfinedSandboxMode::WorkspaceWrite,
                Some("bwrap: setting up uid map: Permission denied")
            )
            .message,
            "sandbox mode \"workspace-write\" is requested but no sandbox backend is usable on this \
             host; refusing to run the command unconfined. Install bubblewrap or run a \
             Landlock-enforcing kernel (Linux), ensure sandbox-exec is usable (macOS), or ensure the \
             ACL restricted-token runner can start (Windows) — otherwise switch the consumer to \
             danger-full-access. Runner failure: bwrap: setting up uid map: Permission denied"
        );
        assert_eq!(SANDBOX_UNAVAILABLE, "SANDBOX_UNAVAILABLE");
        assert_eq!(
            SandboxError::Unavailable(SandboxUnavailableError::new(
                ConfinedSandboxMode::ReadOnly,
                None
            ))
            .code(),
            SANDBOX_UNAVAILABLE
        );
    }

    #[test]
    fn a_missing_extra_root_refuses_before_the_command_starts() {
        let probe = FakeProbe::new(true, None, false);
        let mut policy = execution(SandboxMode::WorkspaceWrite);
        policy
            .additional_writable_roots
            .push(PathBuf::from("/dsh-missing-grant"));
        let error =
            resolve_plan(&policy, SandboxPlatform::Linux, &probe, None).expect_err("invalid root");
        assert_eq!(error.code(), crate::roots::SANDBOX_INVALID_ROOT);
        assert!(
            error
                .message()
                .starts_with("Invalid additional writable directory \"/dsh-missing-grant\":")
        );
    }

    #[test]
    fn the_chain_table_matches_the_oracle() {
        assert_eq!(
            SandboxPlatform::Linux.chain(),
            &[Runner::Bwrap, Runner::Landlock]
        );
        assert_eq!(SandboxPlatform::MacOs.chain(), &[Runner::Seatbelt]);
        assert_eq!(SandboxPlatform::host(), {
            if cfg!(target_os = "linux") {
                SandboxPlatform::Linux
            } else if cfg!(target_os = "macos") {
                SandboxPlatform::MacOs
            } else if cfg!(target_os = "windows") {
                SandboxPlatform::Windows
            } else {
                SandboxPlatform::Other
            }
        });
    }

    #[test]
    fn capabilities_detection_is_total() {
        let capabilities = SandboxCapabilities::detect();
        assert!(matches!(
            capabilities.backend(),
            "bubblewrap" | "landlock" | "seatbelt" | "none"
        ));
    }
}
