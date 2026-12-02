//! Permission presets enforced through the tool pipeline.

#![forbid(unsafe_code)]

use dsh_tools::{GuardDenial, PreDecision, PreToolPolicy, ToolCall, ToolGuard};
use std::collections::HashSet;

/// Filesystem/process permission preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionMode {
    /// Reads only; mutating tools are denied.
    ReadOnly,
    /// Workspace writes and local commands.
    WorkspaceWrite,
    /// Unrestricted local access.
    DangerFullAccess,
}

impl PermissionMode {
    /// Parse `DSH_PERMISSION_MODE` or a preset name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read-only" | "readonly" => Some(Self::ReadOnly),
            "workspace-write" | "workspace_write" => Some(Self::WorkspaceWrite),
            "danger-full-access" | "danger_full_access" | "danger" => Some(Self::DangerFullAccess),
            _ => None,
        }
    }

    /// Read the headless default from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        std::env::var("DSH_PERMISSION_MODE")
            .ok()
            .and_then(|value| Self::parse(&value))
            .unwrap_or(Self::WorkspaceWrite)
    }

    /// Stable name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }
}

const MUTATING_TOOLS: &[&str] = &["write", "edit", "apply_patch", "bash", "pwsh"];

/// One resolved permission policy.
#[derive(Clone, Debug)]
pub struct PermissionPolicy {
    /// Active mode.
    pub mode: PermissionMode,
    /// Tools explicitly denied.
    pub denied_tools: HashSet<String>,
    /// Additional writable roots for sandbox/fs services.
    pub additional_writable_roots: Vec<std::path::PathBuf>,
}

impl PermissionPolicy {
    /// Build a policy for `mode`.
    #[must_use]
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            denied_tools: HashSet::new(),
            additional_writable_roots: Vec::new(),
        }
    }

    /// Deny one tool by name.
    pub fn deny(&mut self, name: impl Into<String>) {
        self.denied_tools.insert(name.into());
    }

    /// Add one writable root.
    pub fn allow_root(&mut self, root: impl Into<std::path::PathBuf>) {
        self.additional_writable_roots.push(root.into());
    }

    /// Whether `name` may run under this policy.
    #[must_use]
    pub fn allows(&self, name: &str) -> bool {
        if self.denied_tools.contains(name) {
            return false;
        }
        if self.mode == PermissionMode::ReadOnly && MUTATING_TOOLS.contains(&name) {
            return false;
        }
        true
    }
}

/// Pipeline guard backed by a permission policy.
#[derive(Clone, Debug)]
pub struct PermissionGuard {
    policy: PermissionPolicy,
}

impl PermissionGuard {
    /// Build a guard.
    #[must_use]
    pub fn new(policy: PermissionPolicy) -> Self {
        Self { policy }
    }

    /// Current policy.
    #[must_use]
    pub fn policy(&self) -> &PermissionPolicy {
        &self.policy
    }
}

impl PreToolPolicy for PermissionGuard {
    fn decide(&self, call: &ToolCall) -> PreDecision {
        if self.policy.allows(&call.name) {
            PreDecision::Allow
        } else {
            PreDecision::Deny {
                reason: format!(
                    "tool \"{}\" is denied under {} mode",
                    call.name,
                    self.policy.mode.as_str()
                ),
                code: Some("PERMISSION_DENIED".to_owned()),
            }
        }
    }
}

impl ToolGuard for PermissionGuard {
    fn check(&self, call: &ToolCall) -> Option<GuardDenial> {
        if self.policy.allows(&call.name) {
            None
        } else {
            Some(GuardDenial {
                reason: format!(
                    "tool \"{}\" is denied under {} mode",
                    call.name,
                    self.policy.mode.as_str()
                ),
                code: Some("PERMISSION_DENIED".to_owned()),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str) -> ToolCall {
        ToolCall::new("c", name, json!({}))
    }

    #[test]
    fn read_only_denies_mutating_tools() {
        let guard = PermissionGuard::new(PermissionPolicy::new(PermissionMode::ReadOnly));
        assert!(matches!(guard.decide(&call("read")), PreDecision::Allow));
        assert!(matches!(
            guard.decide(&call("bash")),
            PreDecision::Deny { .. }
        ));
    }

    #[test]
    fn workspace_write_allows_mutating_tools() {
        let guard = PermissionGuard::new(PermissionPolicy::new(PermissionMode::WorkspaceWrite));
        assert!(guard.check(&call("bash")).is_none());
        assert!(guard.check(&call("write")).is_none());
    }

    #[test]
    fn explicit_denies_win() {
        let mut policy = PermissionPolicy::new(PermissionMode::DangerFullAccess);
        policy.deny("bash");
        let guard = PermissionGuard::new(policy);
        assert!(guard.check(&call("bash")).is_some());
    }

    #[test]
    fn parses_presets() {
        assert_eq!(
            PermissionMode::parse("read-only"),
            Some(PermissionMode::ReadOnly)
        );
        assert_eq!(
            PermissionMode::parse("danger-full-access"),
            Some(PermissionMode::DangerFullAccess)
        );
        assert_eq!(PermissionMode::parse("bogus"), None);
    }
}
