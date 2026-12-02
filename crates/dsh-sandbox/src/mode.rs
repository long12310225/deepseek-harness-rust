//! The file-effect mode vocabulary and the per-call policy.
//!
//! Ports the mode half of `packages/sandbox/sandbox/src/index.ts`: the closed
//! [`SandboxMode`] union, the confined subset a provider can be asked to
//! enforce, the enforcement completeness fact, and the two policy shapes — the
//! complete [`SandboxExecutionPolicy`] a consumer resolves per call and the
//! [`SandboxPolicy`] a provider receives.

use std::path::{Path, PathBuf};

/// Every file-effect mode, in the oracle's table order (`SANDBOX_MODES`).
///
/// Network and process visibility are outside this vocabulary: a mode governs
/// file effects only.
pub const SANDBOX_MODES: [SandboxMode; 3] = [
    SandboxMode::ReadOnly,
    SandboxMode::WorkspaceWrite,
    SandboxMode::DangerFullAccess,
];

/// The file-effect policy one execution runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SandboxMode {
    /// Only required sinks such as `/dev/null` may be written.
    ReadOnly,
    /// The workspace root, explicit extra roots, and backend temp areas may be
    /// written.
    WorkspaceWrite,
    /// Confinement is bypassed entirely.
    DangerFullAccess,
}

impl SandboxMode {
    /// Parse one exact mode name.
    ///
    /// The oracle validates untrusted mode strings against `SANDBOX_MODES`
    /// exactly; the legacy `readonly`/`danger` aliases live in the permission
    /// preset parser, not here.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read-only" => Some(Self::ReadOnly),
            "workspace-write" => Some(Self::WorkspaceWrite),
            "danger-full-access" => Some(Self::DangerFullAccess),
            _ => None,
        }
    }

    /// The stable name this mode is logged and reported under.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }

    /// Whether this mode requires a backend (every mode but
    /// `danger-full-access`).
    #[must_use]
    pub fn is_confined(self) -> bool {
        !matches!(self, Self::DangerFullAccess)
    }

    /// This mode as a confined mode, or `None` for `danger-full-access`.
    #[must_use]
    pub fn confined(self) -> Option<ConfinedSandboxMode> {
        match self {
            Self::ReadOnly => Some(ConfinedSandboxMode::ReadOnly),
            Self::WorkspaceWrite => Some(ConfinedSandboxMode::WorkspaceWrite),
            Self::DangerFullAccess => None,
        }
    }
}

/// A confining mode — every mode a [`SandboxPolicy`] can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfinedSandboxMode {
    /// Only required sinks such as `/dev/null` may be written.
    ReadOnly,
    /// The workspace root and explicit extra roots may be written.
    WorkspaceWrite,
}

impl ConfinedSandboxMode {
    /// Parse one exact confined-mode name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read-only" => Some(Self::ReadOnly),
            "workspace-write" => Some(Self::WorkspaceWrite),
            _ => None,
        }
    }

    /// The stable name this mode is reported under.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
        }
    }

    /// The same mode in the complete vocabulary.
    #[must_use]
    pub fn mode(self) -> SandboxMode {
        match self {
            Self::ReadOnly => SandboxMode::ReadOnly,
            Self::WorkspaceWrite => SandboxMode::WorkspaceWrite,
        }
    }
}

/// How completely a selected backend enforces the policy's file effects.
///
/// `Partial` means an active backend or an older kernel ABI cannot govern every
/// promised file effect, so a caller requiring an absolute boundary must not
/// treat it as `Full`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SandboxEnforcement {
    /// Every promised file effect is governed.
    Full,
    /// Only a subset is governed (older Landlock ABIs; the Windows ACL rung).
    Partial,
}

impl SandboxEnforcement {
    /// The stable name this fact is reported under.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
        }
    }
}

/// The complete file-effect policy resolved for one capability call.
///
/// The root travels even under modes that do not consume it so a consumer can
/// resolve the policy once before choosing the enforcement path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxExecutionPolicy {
    /// The file-effect mode this execution runs under.
    pub mode: SandboxMode,
    /// Absolute root directory `workspace-write` may write under.
    pub workspace_root: PathBuf,
    /// Extra physical absolute directories `workspace-write` may also write
    /// under. Grants nothing under `read-only` or `danger-full-access`.
    pub additional_writable_roots: Vec<PathBuf>,
    /// Opaque identity of the calling session; absent for agent-less calls.
    pub session_id: Option<String>,
}

impl SandboxExecutionPolicy {
    /// Build a policy with no extra roots and no session identity.
    #[must_use]
    pub fn new(mode: SandboxMode, workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            mode,
            workspace_root: workspace_root.into(),
            additional_writable_roots: Vec::new(),
            session_id: None,
        }
    }

    /// Add one extra writable directory.
    #[must_use]
    pub fn with_writable_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.additional_writable_roots.push(root.into());
        self
    }

    /// This policy as the confined policy a provider receives, or `None` under
    /// `danger-full-access` (which no provider is asked to enforce).
    #[must_use]
    pub fn confined(&self) -> Option<SandboxPolicy> {
        let mode = self.mode.confined()?;
        Some(SandboxPolicy {
            mode,
            workspace_root: self.workspace_root.clone(),
            additional_writable_roots: self.additional_writable_roots.clone(),
            session_id: self.session_id.clone(),
        })
    }
}

/// What one confined execution is allowed to touch.
///
/// Carried per call, never fixed on the provider: two consumers may confine
/// under different policies at the same instant, and an approved escalated
/// retry is a new call with a wider policy. The provider treats the policy as
/// fully specified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// The confining mode this execution runs under.
    pub mode: ConfinedSandboxMode,
    /// Absolute root directory `workspace-write` may write under.
    pub workspace_root: PathBuf,
    /// Extra physical absolute directories `workspace-write` may also write
    /// under.
    pub additional_writable_roots: Vec<PathBuf>,
    /// Opaque identity of the calling session, when one exists.
    pub session_id: Option<String>,
}

impl SandboxPolicy {
    /// Build a confined policy with no extra roots and no session identity.
    #[must_use]
    pub fn new(mode: ConfinedSandboxMode, workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            mode,
            workspace_root: workspace_root.into(),
            additional_writable_roots: Vec::new(),
            session_id: None,
        }
    }

    /// Add one extra writable directory.
    #[must_use]
    pub fn with_writable_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.additional_writable_roots.push(root.into());
        self
    }

    /// The workspace root, as the path spelling the policy carries.
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// This confined policy in the complete vocabulary.
    #[must_use]
    pub fn execution(&self) -> SandboxExecutionPolicy {
        SandboxExecutionPolicy {
            mode: self.mode.mode(),
            workspace_root: self.workspace_root.clone(),
            additional_writable_roots: self.additional_writable_roots.clone(),
            session_id: self.session_id.clone(),
        }
    }

    /// Replace the workspace root with a canonical spelling.
    #[must_use]
    pub fn with_canonical_workspace_root(mut self) -> Self {
        self.workspace_root = crate::roots::canonical_path(&self.workspace_root);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_vocabulary_matches_the_oracle() {
        assert_eq!(
            SANDBOX_MODES.map(SandboxMode::as_str),
            ["read-only", "workspace-write", "danger-full-access"]
        );
        for mode in SANDBOX_MODES {
            assert_eq!(SandboxMode::parse(mode.as_str()), Some(mode));
        }
        // Exact names only: the aliases belong to the permission preset parser.
        assert_eq!(SandboxMode::parse("readonly"), None);
        assert_eq!(SandboxMode::parse("danger"), None);
        assert_eq!(SandboxMode::parse("off"), None);
        assert_eq!(SandboxMode::parse(""), None);
    }

    #[test]
    fn only_danger_full_access_is_unconfined() {
        assert!(SandboxMode::ReadOnly.is_confined());
        assert!(SandboxMode::WorkspaceWrite.is_confined());
        assert!(!SandboxMode::DangerFullAccess.is_confined());
        assert_eq!(
            SandboxMode::ReadOnly.confined(),
            Some(ConfinedSandboxMode::ReadOnly)
        );
        assert_eq!(
            SandboxMode::WorkspaceWrite.confined(),
            Some(ConfinedSandboxMode::WorkspaceWrite)
        );
        assert_eq!(SandboxMode::DangerFullAccess.confined(), None);
        assert_eq!(
            ConfinedSandboxMode::parse("read-only"),
            Some(ConfinedSandboxMode::ReadOnly)
        );
        assert_eq!(
            ConfinedSandboxMode::parse("workspace-write"),
            Some(ConfinedSandboxMode::WorkspaceWrite)
        );
        assert_eq!(ConfinedSandboxMode::parse("danger-full-access"), None);
        assert_eq!(
            ConfinedSandboxMode::WorkspaceWrite.mode(),
            SandboxMode::WorkspaceWrite
        );
    }

    #[test]
    fn enforcement_names_are_stable() {
        assert_eq!(SandboxEnforcement::Full.as_str(), "full");
        assert_eq!(SandboxEnforcement::Partial.as_str(), "partial");
    }

    #[test]
    fn a_confined_policy_round_trips_through_the_execution_policy() {
        let execution = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, "/ws")
            .with_writable_root("/extra");
        let confined = execution.confined().expect("confined");
        assert_eq!(confined.mode, ConfinedSandboxMode::WorkspaceWrite);
        assert_eq!(confined.workspace_root, PathBuf::from("/ws"));
        assert_eq!(
            confined.additional_writable_roots,
            vec![PathBuf::from("/extra")]
        );
        assert_eq!(confined.execution(), execution);
        assert_eq!(execution.workspace_root, PathBuf::from("/ws"));
        assert!(
            SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, "/ws")
                .confined()
                .is_none()
        );
    }
}
