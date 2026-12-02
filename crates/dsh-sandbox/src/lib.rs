//! Linux bubblewrap sandbox detection and command wrapping.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

/// Confinement mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxMode {
    /// No confinement.
    Off,
    /// Host-readable, workspace-writable.
    WorkspaceWrite,
    /// Full local access without a sandbox.
    DangerFullAccess,
}

impl SandboxMode {
    /// Parse a preset name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" | "none" => Some(Self::Off),
            "workspace-write" | "workspace_write" => Some(Self::WorkspaceWrite),
            "danger-full-access" | "danger_full_access" | "danger" => Some(Self::DangerFullAccess),
            _ => None,
        }
    }

    /// Stable name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }
}

/// Available local sandbox mechanisms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxCapabilities {
    /// `bwrap` exists.
    pub bwrap: bool,
    /// Landlock is exposed by the kernel.
    pub landlock: bool,
}

impl SandboxCapabilities {
    /// Detect capabilities on this host.
    #[must_use]
    pub fn detect() -> Self {
        Self {
            bwrap: which("bwrap"),
            landlock: Path::new("/sys/kernel/security/landlock").exists(),
        }
    }

    /// Choose the best workspace-write backend name.
    #[must_use]
    pub fn backend(self) -> &'static str {
        if self.bwrap {
            "bubblewrap"
        } else if self.landlock {
            "landlock"
        } else {
            "none"
        }
    }
}

fn which(binary: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| dir.join(binary).is_file())
}

/// One resolved sandbox policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Confinement mode.
    pub mode: SandboxMode,
    /// Roots writable inside the sandbox.
    pub writable_roots: Vec<PathBuf>,
    /// Detected mechanisms.
    pub capabilities: SandboxCapabilities,
}

impl SandboxPolicy {
    /// Build a policy with detected capabilities.
    #[must_use]
    pub fn new(mode: SandboxMode, writable_roots: Vec<PathBuf>) -> Self {
        Self {
            mode,
            writable_roots,
            capabilities: SandboxCapabilities::detect(),
        }
    }

    /// Wrap a command for execution, or return it unchanged when unconfined.
    #[must_use]
    pub fn wrap(&self, command: &[String]) -> Vec<String> {
        if self.mode != SandboxMode::WorkspaceWrite
            || !self.capabilities.bwrap
            || command.is_empty()
        {
            return command.to_vec();
        }
        let mut output = vec![
            "bwrap".to_owned(),
            "--ro-bind".to_owned(),
            "/".to_owned(),
            "/".to_owned(),
            "--dev".to_owned(),
            "/dev".to_owned(),
            "--proc".to_owned(),
            "/proc".to_owned(),
            "--unshare-pid".to_owned(),
            "--die-with-parent".to_owned(),
        ];
        for root in &self.writable_roots {
            output.push("--bind".to_owned());
            output.push(root.to_string_lossy().into_owned());
            output.push(root.to_string_lossy().into_owned());
        }
        output.push("--".to_owned());
        output.extend(command.iter().cloned());
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes() {
        assert_eq!(SandboxMode::parse("off"), Some(SandboxMode::Off));
        assert_eq!(
            SandboxMode::parse("workspace-write"),
            Some(SandboxMode::WorkspaceWrite)
        );
        assert_eq!(SandboxMode::parse("bogus"), None);
    }

    #[test]
    fn detection_is_total() {
        let capabilities = SandboxCapabilities::detect();
        assert!(matches!(
            capabilities.backend(),
            "bubblewrap" | "landlock" | "none"
        ));
    }

    #[test]
    fn wraps_when_bwrap_is_available() {
        let policy = SandboxPolicy {
            mode: SandboxMode::WorkspaceWrite,
            writable_roots: vec![PathBuf::from("/workspace")],
            capabilities: SandboxCapabilities {
                bwrap: true,
                landlock: false,
            },
        };
        let wrapped = policy.wrap(&["bash".to_owned(), "-c".to_owned(), "true".to_owned()]);
        assert_eq!(wrapped[0], "bwrap");
        assert!(wrapped.contains(&"--bind".to_owned()));
        assert_eq!(wrapped.last().unwrap(), "true");
    }

    #[test]
    fn unconfined_passthrough() {
        let policy = SandboxPolicy {
            mode: SandboxMode::Off,
            writable_roots: Vec::new(),
            capabilities: SandboxCapabilities {
                bwrap: true,
                landlock: true,
            },
        };
        assert_eq!(policy.wrap(&["bash".to_owned()]), vec!["bash".to_owned()]);
    }
}
