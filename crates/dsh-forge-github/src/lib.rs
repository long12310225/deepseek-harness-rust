//! GitHub remote and pull-request URLs.
//!
//! Ports `packages/experimental/forge-github/src/urls.ts` and the URL methods
//! of the provider: remote parsing accepts the fetch/push shapes Git reports,
//! and every parsed owner, name, number, and commit is checked before it can be
//! inlined into a `gh` argument, GraphQL document, or API path.

#![forbid(unsafe_code)]

mod activity;
mod checks;
mod commands;
mod commits;
mod compare;
mod config;
mod description;
mod gh;
mod head;
mod mutation;
mod overview;
mod provider;
mod pull_request_node;
mod queries;
mod review;
mod review_writes;
mod threads;
mod viewed;
mod viewer;

pub use activity::{
    ACTIVITY_QUERY, ActivityReadError, ENTRIES as ACTIVITY_ENTRIES, read_activity,
    viewer_may_comment,
};
pub use checks::{
    CHECKS_QUERY, CheckPage, CheckPageError, actions_run_of, check_run_state,
    map_check_page_response, status_context_state,
};
pub use commands::{
    CommandArguments, CommandContract, CommandKind, CommandSelection, GitHubCommandRule,
    github_command_rule, lookup, select, select_api_pull_request, select_pull_request,
};
pub use commits::{COMMITS_QUERY, CommitListingError, GraphqlReader, PAGE, list_commits};
pub use compare::{
    ALLOW_ESCAPES, ComparisonError, GhTextReader, UNKNOWN_ALLOW_ESCAPES, read_comparison,
};
pub use config::{DEFAULT_GH_COMMAND, DEFAULT_HOST, GitHubConfig, GitHubConfigError, SEARCH_PAGE};
pub use description::{DESCRIPTION_QUERY, DescriptionReadError, LABELS, read_description};

pub use gh::{GhConfig, GhError, GhOutput, run_gh};
pub use head::{
    HEAD_QUERY, HeadLookupError, PULL_REQUEST_COMMITS_QUERY, PullRequestCommits, map_head_response,
    map_pull_request_commits_response,
};
pub use mutation::{GhRunner, GraphqlMutation, MutationResult, REFUSALS, REFUSED, send_mutation};
pub use overview::{
    CANDIDATES, CANDIDATES_QUERY, DISABLE_AUTO_MERGE_MUTATION, ENABLE_AUTO_MERGE_MUTATION,
    OverviewError, REQUEST_BOT_REVIEWS_MUTATION, REQUEST_REVIEWS_MUTATION, UPDATE_BRANCH_MUTATION,
    git_hub_reviewer_candidates, request_github_reviews, set_github_auto_merge,
    update_github_branch,
};
pub use provider::{GitHubGraphql, GitHubProvider};
pub use pull_request_node::{NodeResult, PULL_REQUEST_NODE_QUERY, pull_request_node};
pub use queries::{
    CheckPages, OVERVIEW_PAGE, PAGE_SIZE as STATUS_PAGE_SIZE, SnapshotQuery, StatusQuery,
    ThreadCountPage, ThreadPages, brief_query, decision, map_brief_response, map_snapshot_response,
    map_snapshot_response_with_checks, map_snapshot_response_with_pages,
    map_snapshot_response_with_threads, mergeability, rollup, snapshot_query,
};
pub use review::{ReviewSubmitError, submit_github_review};
pub use review_writes::{
    ADD_REVIEW_MUTATION, ADD_THREAD_MUTATION, DELETE_COMMENT_MUTATION, DELETE_REVIEW_MUTATION,
    EDIT_COMMENT_MUTATION, REPLY_MUTATION, RESOLVE_MUTATION, ReviewWriteError,
    SUBMIT_REVIEW_MUTATION, UNRESOLVE_MUTATION, WRITE_CHECK_QUERY, WRITE_TARGET_CHECK_QUERY,
    write_github_review,
};
pub use threads::{
    PAGE_SIZE as THREAD_PAGE_SIZE, REVIEW_QUERY, REVIEW_THREADS_QUERY, ReviewLimits,
    ReviewReadError, THREAD_COMMENTS_QUERY, read_review_threads,
};
pub use viewed::{
    GraphqlWriter, MARK_VIEWED_MUTATION, PAGE as VIEWED_PAGE, UNMARK_VIEWED_MUTATION, VIEWED_QUERY,
    ViewedReadError, ViewedWriteError, read_viewed, write_viewed,
};
pub use viewer::{
    VIEWER_COUNT_QUERY, VIEWER_FILTERS, VIEWER_LIST_QUERY, ViewerReadError, checks_rollup,
    count_viewer_lists, read_viewer_list, review_decision, search_text,
};

use std::collections::BTreeSet;
use std::sync::LazyLock;

use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use regex::Regex;

/// Characters GitHub permits in an owner or repository name.
static SEGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]+$").expect("segment"));
/// A full SHA-1 or SHA-256 object name.
static COMMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:[0-9a-f]{40}|[0-9a-f]{64})$").expect("commit"));
static HTTP_REMOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://(?:[^@/]+@)?([^/:]+(?::\d+)?)/(.+)$").expect("http remote")
});
static SCHEME_REMOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:ssh|git)://(?:[^@/]+@)?([^/:]+)(?::\d+)?/(.+)$").expect("scheme remote")
});
static SCP_REMOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[^@/:]+@)?([^/:]+):(.+)$").expect("scp remote"));
static PULL_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://([^/]+)/([^/]+)/([^/]+)/pull/(\d+)(?:[/?#].*)?$")
        .expect("pull request")
});

/// Largest integer JavaScript considers a safe integer.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Host, owner, and repository name addressed by a URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubLocation {
    /// Lowercase host name, with an HTTP(S) port when the URL named one.
    pub host: String,
    /// Owner as the URL spells it.
    pub owner: String,
    /// Repository name without a `.git` suffix.
    pub name: String,
}

/// A repository identity GitHub refuses to inline.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitHubUrlError {
    /// The owner or repository name is not a permitted segment.
    #[error("forge-github: invalid repository \"{0}\"")]
    InvalidRepository(String),
    /// The pull request number is not a positive safe integer.
    #[error("forge-github: invalid pull request number {0}")]
    InvalidNumber(u64),
}

/// Whether GitHub permits one owner or repository segment and it is not a dot
/// path.
#[must_use]
pub fn is_segment(value: &str) -> bool {
    SEGMENT.is_match(value) && value != "." && value != ".."
}

/// Validate a pull request's repository and number before they are inlined.
///
/// # Errors
///
/// A non-segment owner/name or a non-positive/unsafe number.
pub fn checked_repository(reference: &ChangeRequestRef) -> Result<RepositoryRef, GitHubUrlError> {
    let repository = &reference.repository;
    if !is_segment(&repository.owner) || !is_segment(&repository.name) {
        return Err(GitHubUrlError::InvalidRepository(format!(
            "{}/{}",
            repository.owner, repository.name
        )));
    }
    if reference.number == 0 || reference.number > MAX_SAFE_INTEGER {
        return Err(GitHubUrlError::InvalidNumber(reference.number));
    }
    Ok(repository.clone())
}

/// Whether a value is a full commit object name that can be inlined.
#[must_use]
pub fn is_commit(value: &str) -> bool {
    COMMIT.is_match(value)
}

/// Parse a Git remote URL.
///
/// Accepts `http(s)://[user@]host[:port]/owner/name`,
/// `ssh://[user@]host[:port]/owner/name`, `git://host/owner/name`, and the
/// scp-like `[user@]host:owner/name`, each with an optional `.git` suffix or
/// trailing slash. An HTTP(S) port belongs to the host identity; SSH and Git
/// transport ports do not.
#[must_use]
pub fn parse_remote_url(url: &str) -> Option<GitHubLocation> {
    let trimmed = url.trim();
    let (host, path) = if let Some(captures) = HTTP_REMOTE.captures(trimmed) {
        (
            captures.get(1).map_or("", |part| part.as_str()),
            captures.get(2).map_or("", |part| part.as_str()),
        )
    } else if let Some(captures) = SCHEME_REMOTE.captures(trimmed) {
        (
            captures.get(1).map_or("", |part| part.as_str()),
            captures.get(2).map_or("", |part| part.as_str()),
        )
    } else {
        let captures = SCP_REMOTE.captures(trimmed)?;
        let rest = captures.get(2).map_or("", |part| part.as_str());
        if rest.starts_with("//") {
            return None;
        }
        (captures.get(1).map_or("", |part| part.as_str()), rest)
    };
    let path = trim_git_suffix(path.trim_end_matches('/'));
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() != 2 {
        return None;
    }
    let (owner, name) = (parts[0], parts[1]);
    if !is_segment(owner) || !is_segment(name) {
        return None;
    }
    Some(GitHubLocation {
        host: host.to_ascii_lowercase(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    })
}

fn trim_git_suffix(path: &str) -> &str {
    if path.len() >= 4 && path.is_char_boundary(path.len() - 4) {
        let suffix = &path[path.len() - 4..];
        if suffix.eq_ignore_ascii_case(".git") {
            return &path[..path.len() - 4];
        }
    }
    path
}

/// Parse a pull request web URL such as
/// `https://github.com/owner/name/pull/12/files`.
#[must_use]
pub fn parse_pull_request_url(url: &str) -> Option<(GitHubLocation, u64)> {
    let captures = PULL_REQUEST.captures(url.trim())?;
    let host = captures.get(1).map_or("", |part| part.as_str());
    let owner = captures.get(2).map_or("", |part| part.as_str());
    let name = captures.get(3).map_or("", |part| part.as_str());
    let number = captures
        .get(4)
        .map_or("", |part| part.as_str())
        .parse::<u64>()
        .ok()?;
    if !is_segment(owner) || !is_segment(name) || number == 0 || number > MAX_SAFE_INTEGER {
        return None;
    }
    Some((
        GitHubLocation {
            host: host.to_ascii_lowercase(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        number,
    ))
}

/// Percent-encode one repository-relative path as `encodeURIComponent` does per
/// segment.
#[must_use]
pub fn encoded_path(path: &str) -> String {
    path.split('/')
        .map(encoded_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn encoded_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// The URL methods of the GitHub provider for the hosts it serves.
#[derive(Clone, Debug)]
pub struct GitHubUrls {
    served: BTreeSet<String>,
}

impl GitHubUrls {
    /// Build the URL layer for the served hosts, compared without case.
    #[must_use]
    pub fn new(hosts: impl IntoIterator<Item = String>) -> Self {
        Self {
            served: hosts
                .into_iter()
                .map(|host| host.to_ascii_lowercase())
                .collect(),
        }
    }

    /// Map a Git remote URL on a served host to a repository.
    #[must_use]
    pub fn repository_from_remote(&self, url: &str) -> Option<RepositoryRef> {
        let location = parse_remote_url(url)?;
        if !self.served.contains(&location.host) {
            return None;
        }
        Some(RepositoryRef {
            forge: Forge::GitHub,
            host: location.host,
            owner: location.owner,
            name: location.name,
        })
    }

    /// Map a pull-request URL on a served host.
    #[must_use]
    pub fn change_request_from_url(&self, url: &str) -> Option<ChangeRequestRef> {
        let (location, number) = parse_pull_request_url(url)?;
        if !self.served.contains(&location.host) {
            return None;
        }
        Some(ChangeRequestRef {
            repository: RepositoryRef {
                forge: Forge::GitHub,
                host: location.host,
                owner: location.owner,
                name: location.name,
            },
            number,
        })
    }

    /// The canonical pull-request web URL.
    #[must_use]
    pub fn change_request_url(&self, reference: &ChangeRequestRef) -> String {
        let repository = &reference.repository;
        format!(
            "https://{}/{}/{}/pull/{}",
            repository.host, repository.owner, repository.name, reference.number
        )
    }

    /// The web URL of one file at a commit.
    #[must_use]
    pub fn file_url(&self, reference: &ChangeRequestRef, commit: &str, path: &str) -> String {
        let repository = &reference.repository;
        format!(
            "https://{}/{}/{}/blob/{commit}/{}",
            repository.host,
            repository.owner,
            repository.name,
            encoded_path(path)
        )
    }
}
