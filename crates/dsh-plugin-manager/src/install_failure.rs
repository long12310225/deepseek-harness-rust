//! What a failed pnpm run was, read off how it ended and what it printed.
//!
//! Ports `packages/boot/plugin-manager/src/install-failure.ts`. pnpm names
//! its failures with stable `ERR_PNPM_*` codes and Node's errno names, which
//! the run's captured tail carries whatever the locale.

use regex::Regex;
use std::sync::LazyLock;

/// Why a package operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginInstallFailureKind {
    /// `pnpm` is not installed or not on `PATH`.
    PnpmMissing,
    /// The run outlived its bound.
    Timeout,
    /// The registry or host does not have the package.
    NotFound,
    /// No version matches the requested range.
    NoMatchingVersion,
    /// A network or registry transport failure.
    Network,
    /// The disk has no room.
    DiskFull,
    /// A file permission refusal.
    Permission,
    /// pnpm refused to run a dependency's build scripts.
    BuildBlocked,
    /// A downloaded tarball did not match its integrity.
    Integrity,
    /// Nothing in the facts names a kind.
    Unknown,
}

impl PluginInstallFailureKind {
    /// The oracle's wire token.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PnpmMissing => "pnpm-missing",
            Self::Timeout => "timeout",
            Self::NotFound => "not-found",
            Self::NoMatchingVersion => "no-matching-version",
            Self::Network => "network",
            Self::DiskFull => "disk-full",
            Self::Permission => "permission",
            Self::BuildBlocked => "build-blocked",
            Self::Integrity => "integrity",
            Self::Unknown => "unknown",
        }
    }
}

/// How a failed run ended, beyond its exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallFailureFacts<'a> {
    /// The output tail the failure reports.
    pub log: &'a str,
    /// The spawn error's code, when the child never ran.
    pub cause_code: Option<&'a str>,
    /// Whether the run outlived its bound.
    pub timed_out: bool,
}

impl<'a> InstallFailureFacts<'a> {
    /// Facts for a run that ended with `log` and no spawn failure.
    #[must_use]
    pub fn new(log: &'a str) -> Self {
        Self {
            log,
            cause_code: None,
            timed_out: false,
        }
    }

    /// Record that the run timed out.
    #[must_use]
    pub fn timed_out(mut self, timed_out: bool) -> Self {
        self.timed_out = timed_out;
        self
    }

    /// Record the spawn error's code.
    #[must_use]
    pub fn cause_code(mut self, code: impl Into<Option<&'a str>>) -> Self {
        self.cause_code = code.into();
        self
    }
}

struct Pattern {
    kind: PluginInstallFailureKind,
    pattern: Regex,
}

static LOG_KINDS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    [
        (
            PluginInstallFailureKind::BuildBlocked,
            r"ERR_PNPM_IGNORED_BUILDS|Ignored build scripts|ERR_PNPM_GIT_DEP_PREPARE_NOT_ALLOWED",
        ),
        (
            PluginInstallFailureKind::NotFound,
            r"ERR_PNPM_FETCH_404|\bE404\b|404 Not Found|Not Found - GET",
        ),
        (
            PluginInstallFailureKind::NoMatchingVersion,
            r"ERR_PNPM_NO_MATCHING_VERSION|\bETARGET\b|No matching version",
        ),
        (
            PluginInstallFailureKind::DiskFull,
            r"(?i)\bENOSPC\b|no space left on device",
        ),
        (
            PluginInstallFailureKind::Permission,
            r"(?i)\bEACCES\b|\bEPERM\b|permission denied",
        ),
        (
            PluginInstallFailureKind::Integrity,
            r"ERR_PNPM_TARBALL_INTEGRITY|ERR_PNPM_BAD_TARBALL_SIZE|\bEINTEGRITY\b",
        ),
        (
            PluginInstallFailureKind::Unknown,
            r"The requested URL returned error: 40[134]\b",
        ),
        (
            PluginInstallFailureKind::Network,
            r"\bENOTFOUND\b|\bECONNRESET\b|\bETIMEDOUT\b|\bECONNREFUSED\b|\bEAI_AGAIN\b|ERR_PNPM_META_FETCH_FAIL|ERR_PNPM_FETCH_5\d\d|ERR_PNPM_FETCH_TIMEOUT|\bFETCH_ERROR\b|socket hang up|Could not resolve host|unable to access",
        ),
    ]
    .into_iter()
    .map(|(kind, pattern)| Pattern {
        kind,
        pattern: Regex::new(pattern).expect("install failure pattern"),
    })
    .collect()
});

/// Classify a failed run: a timeout or missing executable first, then the most
/// specific code in the output, and `unknown` when nothing names one.
#[must_use]
pub fn classify_install_failure(facts: &InstallFailureFacts<'_>) -> PluginInstallFailureKind {
    if facts.timed_out {
        return PluginInstallFailureKind::Timeout;
    }
    if facts.cause_code == Some("ENOENT") {
        return PluginInstallFailureKind::PnpmMissing;
    }
    for entry in LOG_KINDS.iter() {
        if entry.pattern.is_match(facts.log) {
            return entry.kind;
        }
    }
    PluginInstallFailureKind::Unknown
}
