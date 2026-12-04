//! Deployment configuration for the GitLab provider.
//!
//! Ports the `Config` schema and `apply` validation of
//! `packages/experimental/forge-gitlab/src/index.ts`.

use std::sync::LazyLock;

use dsh_forge::MAX_TIMER_DELAY_MS;
use regex::Regex;

/// Default GitLab CLI executable.
pub const DEFAULT_GLAB_COMMAND: &str = "glab";
/// Default served host.
pub const DEFAULT_HOST: &str = "gitlab.com";
/// Largest integer JavaScript considers a safe integer.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

static HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*(:\d+)?$")
        .expect("host")
});

/// GitLab CLI executable, served hosts, and read limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitLabConfig {
    /// GitLab CLI executable name or absolute host path.
    pub glab_command: String,
    /// Host names this provider serves, at least one.
    pub hosts: Vec<String>,
    /// Deadline for one `glab` invocation.
    pub timeout_ms: u64,
    /// Maximum captured bytes per output stream and complete read.
    pub max_output_bytes: u64,
    /// Most review threads one review read returns.
    pub max_review_threads: u64,
    /// Most commits one listing returns.
    pub max_commits: u64,
    /// Most merge requests one status query reads.
    pub status_batch_size: u64,
    /// Most `glab` processes one status fetch runs at once.
    pub max_concurrent_requests: u64,
    /// Most bytes of diff version patches kept for outdated threads.
    pub max_cached_version_bytes: u64,
}

impl Default for GitLabConfig {
    fn default() -> Self {
        Self {
            glab_command: DEFAULT_GLAB_COMMAND.to_owned(),
            hosts: vec![DEFAULT_HOST.to_owned()],
            timeout_ms: 30_000,
            max_output_bytes: 8_388_608,
            max_review_threads: 1_000,
            max_commits: 250,
            status_batch_size: 1,
            max_concurrent_requests: 4,
            max_cached_version_bytes: 16_777_216,
        }
    }
}

/// A configuration the provider refuses.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitLabConfigError {
    /// The executable is blank.
    #[error("forge-gitlab: glabCommand must not be empty")]
    EmptyCommand,
    /// The invocation deadline is outside the timer bound.
    #[error(
        "forge-gitlab: timeoutMs must be a positive integer no greater than {MAX_TIMER_DELAY_MS}"
    )]
    Timeout,
    /// A numeric bound is zero or not a safe integer.
    #[error("forge-gitlab: {key} must be a positive safe integer")]
    Positive {
        /// The rejected key.
        key: &'static str,
    },
    /// The host list is empty.
    #[error("forge-gitlab: hosts must not be empty")]
    NoHosts,
    /// A host is not a syntactically valid host[:port].
    #[error("forge-gitlab: invalid host \"{host}\"")]
    Host {
        /// The rejected host.
        host: String,
    },
}

impl GitLabConfig {
    /// Validate the configuration.
    ///
    /// # Errors
    ///
    /// A blank executable, an out-of-range deadline, a non-positive or unsafe
    /// bound, an empty host list, or an invalid host.
    pub fn validate(&self) -> Result<(), GitLabConfigError> {
        if self.glab_command.trim().is_empty() {
            return Err(GitLabConfigError::EmptyCommand);
        }
        if self.timeout_ms == 0 || self.timeout_ms > MAX_TIMER_DELAY_MS {
            return Err(GitLabConfigError::Timeout);
        }
        for (key, value) in [
            ("maxOutputBytes", self.max_output_bytes),
            ("maxReviewThreads", self.max_review_threads),
            ("maxCommits", self.max_commits),
            ("statusBatchSize", self.status_batch_size),
            ("maxConcurrentRequests", self.max_concurrent_requests),
            ("maxCachedVersionBytes", self.max_cached_version_bytes),
        ] {
            if value == 0 || value > MAX_SAFE_INTEGER {
                return Err(GitLabConfigError::Positive { key });
            }
        }
        if self.hosts.is_empty() {
            return Err(GitLabConfigError::NoHosts);
        }
        if let Some(host) = self.hosts.iter().find(|host| !HOST.is_match(host)) {
            return Err(GitLabConfigError::Host { host: host.clone() });
        }
        Ok(())
    }
}
