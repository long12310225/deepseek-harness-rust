//! Deployment configuration for the GitHub provider.
//!
//! Ports the `Config` schema and `apply` validation of
//! `packages/experimental/forge-github/src/index.ts`.

use std::sync::LazyLock;

use dsh_forge::MAX_TIMER_DELAY_MS;
use regex::Regex;

/// Default GitHub CLI executable.
pub const DEFAULT_GH_COMMAND: &str = "gh";
/// Default served host.
pub const DEFAULT_HOST: &str = "github.com";
/// Most results one GitHub search page returns.
pub const SEARCH_PAGE: u64 = 100;
/// Largest integer JavaScript considers a safe integer.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

static HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*(:\d+)?$")
        .expect("host")
});

/// GitHub CLI executable, served hosts, and invocation limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubConfig {
    /// GitHub CLI executable name or absolute host path.
    pub gh_command: String,
    /// Host names this provider serves, at least one.
    pub hosts: Vec<String>,
    /// Deadline for one `gh` invocation.
    pub timeout_ms: u64,
    /// Maximum captured bytes per output stream.
    pub max_output_bytes: u64,
    /// Most review threads counted per pull request in one status read.
    pub max_review_threads: u64,
    /// Most pull requests one snapshot query reads.
    pub snapshot_batch_size: u64,
    /// The same bound for one brief query.
    pub brief_batch_size: u64,
    /// Most commits one listing returns.
    pub max_commits: u64,
    /// Most files whose viewed marks one read lists.
    pub max_viewed_files: u64,
    /// Most pull requests one viewer list read returns, at most 100.
    pub max_viewer_items: u64,
}

impl Default for GitHubConfig {
    fn default() -> Self {
        Self {
            gh_command: DEFAULT_GH_COMMAND.to_owned(),
            hosts: vec![DEFAULT_HOST.to_owned()],
            timeout_ms: 30_000,
            max_output_bytes: 8_388_608,
            max_review_threads: 1_000,
            snapshot_batch_size: 8,
            brief_batch_size: 25,
            max_commits: 250,
            max_viewed_files: 3_000,
            max_viewer_items: 50,
        }
    }
}

/// A configuration the provider refuses.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitHubConfigError {
    /// The executable is blank.
    #[error("forge-github: ghCommand must not be empty")]
    EmptyCommand,
    /// The invocation deadline is outside the timer bound.
    #[error(
        "forge-github: timeoutMs must be a positive integer no greater than {MAX_TIMER_DELAY_MS}"
    )]
    Timeout,
    /// A numeric bound is zero or not a safe integer.
    #[error("forge-github: {key} must be a positive safe integer")]
    Positive {
        /// The rejected key.
        key: &'static str,
    },
    /// The viewer-list bound is larger than a search page.
    #[error("forge-github: maxViewerItems must be no greater than {SEARCH_PAGE}")]
    ViewerItems,
    /// The host list is empty.
    #[error("forge-github: hosts must not be empty")]
    NoHosts,
    /// A host is not a syntactically valid host[:port].
    #[error("forge-github: invalid host \"{host}\"")]
    Host {
        /// The rejected host.
        host: String,
    },
}

impl GitHubConfig {
    /// Validate the configuration.
    ///
    /// # Errors
    ///
    /// A blank executable, an out-of-range deadline, a non-positive or unsafe
    /// numeric bound, a viewer bound over one search page, an empty host list,
    /// or an invalid host.
    pub fn validate(&self) -> Result<(), GitHubConfigError> {
        if self.gh_command.trim().is_empty() {
            return Err(GitHubConfigError::EmptyCommand);
        }
        if self.timeout_ms == 0 || self.timeout_ms > MAX_TIMER_DELAY_MS {
            return Err(GitHubConfigError::Timeout);
        }
        for (key, value) in [
            ("maxOutputBytes", self.max_output_bytes),
            ("maxReviewThreads", self.max_review_threads),
            ("snapshotBatchSize", self.snapshot_batch_size),
            ("briefBatchSize", self.brief_batch_size),
            ("maxCommits", self.max_commits),
            ("maxViewedFiles", self.max_viewed_files),
            ("maxViewerItems", self.max_viewer_items),
        ] {
            if value == 0 || value > MAX_SAFE_INTEGER {
                return Err(GitHubConfigError::Positive { key });
            }
        }
        if self.max_viewer_items > SEARCH_PAGE {
            return Err(GitHubConfigError::ViewerItems);
        }
        if self.hosts.is_empty() {
            return Err(GitHubConfigError::NoHosts);
        }
        if let Some(host) = self.hosts.iter().find(|host| !HOST.is_match(host)) {
            return Err(GitHubConfigError::Host { host: host.clone() });
        }
        Ok(())
    }
}
