//! Worktree location, generated names, executables, subprocess limits, and the
//! archive cleanup switch.
//!
//! Ports `packages/experimental/worktree/src/index.ts`'s `Config` schema and
//! constructor validation.

/// Largest timer delay the oracle accepts.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Worktree service configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeConfig {
    /// Keep every checkout when its Session is archived.
    pub retain_on_archive: bool,
    /// Relative checkout pool inside the source repository.
    pub directory: String,
    /// Prefix for automatically generated branch and checkout names.
    pub name_prefix: String,
    /// Executable name or absolute path of Git.
    pub git_command: String,
    /// Node executable the oracle uses for sandboxed directory allocation.
    ///
    /// The port allocates directories in trusted Rust host code, so this value
    /// is validated for configuration compatibility but never executed.
    pub node_command: String,
    /// Deadline in milliseconds for one command.
    pub timeout_ms: u64,
    /// Subprocess termination grace in milliseconds.
    pub grace_ms: u64,
    /// Maximum captured bytes per subprocess output stream.
    pub max_output_bytes: usize,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            retain_on_archive: false,
            directory: ".agents/worktrees".to_owned(),
            name_prefix: "dsh-".to_owned(),
            git_command: "git".to_owned(),
            node_command: "node".to_owned(),
            timeout_ms: 300_000,
            grace_ms: 3_000,
            max_output_bytes: 65_536,
        }
    }
}

/// A configuration refusal with the oracle's diagnostic text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct WorktreeConfigError(pub String);

impl WorktreeConfig {
    /// Validate the configuration the way the oracle's constructor does.
    ///
    /// # Errors
    ///
    /// The oracle's exact diagnostic for a pool with dot segments, a prefix
    /// that cannot produce a relative branch name, an empty executable, or a
    /// resource limit outside `1..=MAX_TIMER_DELAY_MS`.
    pub fn validate(&self) -> Result<(), WorktreeConfigError> {
        if !relative_path(&self.directory) {
            return Err(WorktreeConfigError(
                "worktree: directory must be a relative directory without dot segments".to_owned(),
            ));
        }
        if !relative_path(&format!("{}name", self.name_prefix)) || self.name_prefix.starts_with('-')
        {
            return Err(WorktreeConfigError(
                "worktree: namePrefix must produce a relative branch name".to_owned(),
            ));
        }
        for (key, value) in [
            ("gitCommand", &self.git_command),
            ("nodeCommand", &self.node_command),
        ] {
            if value.trim().is_empty() {
                return Err(WorktreeConfigError(format!(
                    "worktree: {key} must not be empty"
                )));
            }
        }
        for (key, value) in [
            ("timeoutMs", self.timeout_ms),
            ("graceMs", self.grace_ms),
            ("maxOutputBytes", self.max_output_bytes as u64),
        ] {
            if value == 0 || value > MAX_TIMER_DELAY_MS {
                return Err(WorktreeConfigError(format!(
                    "worktree: {key} must be a positive integer no greater than {MAX_TIMER_DELAY_MS}"
                )));
            }
        }
        Ok(())
    }
}

/// Reject path traversal independently of Git's branch-name grammar.
#[must_use]
pub fn relative_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('\\')
        && !value.contains(':')
        && value
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_configuration_matches_the_oracle_schema() {
        let config = WorktreeConfig::default();
        assert!(config.validate().is_ok());
        assert_eq!(config.directory, ".agents/worktrees");
        assert_eq!(config.name_prefix, "dsh-");
        assert_eq!(config.timeout_ms, 300_000);
        assert_eq!(config.grace_ms, 3_000);
        assert_eq!(config.max_output_bytes, 65_536);
    }

    #[test]
    fn rejects_dot_segments_and_bad_prefixes() {
        let mut config = WorktreeConfig {
            directory: "../outside".to_owned(),
            ..WorktreeConfig::default()
        };
        assert_eq!(
            config.validate().expect_err("directory").0,
            "worktree: directory must be a relative directory without dot segments"
        );
        config.directory = ".agents/worktrees".to_owned();
        config.name_prefix = "-bad".to_owned();
        assert_eq!(
            config.validate().expect_err("prefix").0,
            "worktree: namePrefix must produce a relative branch name"
        );
    }

    #[test]
    fn rejects_empty_executables_and_zero_limits() {
        let mut config = WorktreeConfig {
            git_command: "  ".to_owned(),
            ..WorktreeConfig::default()
        };
        assert_eq!(
            config.validate().expect_err("git").0,
            "worktree: gitCommand must not be empty"
        );
        config.git_command = "git".to_owned();
        config.max_output_bytes = 0;
        assert!(
            config
                .validate()
                .expect_err("limit")
                .0
                .contains("maxOutputBytes")
        );
    }

    #[test]
    fn relative_path_rejects_traversal_and_platform_separators() {
        assert!(relative_path("topic"));
        assert!(relative_path("topic/nested"));
        assert!(!relative_path(""));
        assert!(!relative_path("../topic"));
        assert!(!relative_path("a//b"));
        assert!(!relative_path("a\\b"));
        assert!(!relative_path("C:/topic"));
    }
}
