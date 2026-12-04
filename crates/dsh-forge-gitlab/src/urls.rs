//! GitLab remote URL and merge-request URL parsing, and validation of the
//! project paths inlined into requests.
//!
//! Ports `packages/experimental/forge-gitlab/src/urls.ts`.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use regex::Regex;

/// Characters GitLab permits in one group or project path segment.
static SEGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]+$").expect("segment"));
static HTTP_REMOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://(?:[^@/]+@)?([^/:]+(?::\d+)?)/(.+)$").expect("http remote")
});
static SCHEME_REMOTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:ssh|git)://(?:[^@/]+@)?([^/:]+)(?::\d+)?/(.+)$").expect("scheme remote")
});
static SCP_REMOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[^@/:]+@)?([^/:]+):(.+)$").expect("scp remote"));
static MERGE_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://([^/]+)/(.+?)/-/merge_requests/(\d+)(?:[/?#].*)?$")
        .expect("merge request")
});
static ISSUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://([^/]+)/(.+?)/-/(?:issues|work_items)/(\d+)(?:[/?#].*)?$")
        .expect("issue")
});

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Host, namespace, and project addressed by a URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitLabLocation {
    /// Lowercase host name.
    pub host: String,
    /// Group or user namespace, nested groups joined by `/`.
    pub owner: String,
    /// Project path without a `.git` suffix.
    pub name: String,
}

/// A reference GitLab refuses to inline.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitLabUrlError {
    /// A path segment is not permitted.
    #[error("forge-gitlab: invalid project \"{0}\"")]
    Project(String),
    /// The merge-request number is not a positive safe integer.
    #[error("forge-gitlab: invalid merge request number {0}")]
    Number(u64),
}

/// Whether GitLab permits one group or project segment and it is not a dot
/// path.
#[must_use]
pub fn is_segment(value: &str) -> bool {
    SEGMENT.is_match(value) && value != "." && value != ".."
}

/// Split a namespace and project path, rejecting an empty or invalid segment.
#[must_use]
pub fn location(host: &str, parts: &[&str]) -> Option<GitLabLocation> {
    if parts.len() < 2 || !parts.iter().all(|part| is_segment(part)) {
        return None;
    }
    Some(GitLabLocation {
        host: host.to_ascii_lowercase(),
        owner: parts[..parts.len() - 1].join("/"),
        name: parts[parts.len() - 1].to_owned(),
    })
}

/// Validate a merge request before its project path and number are inlined.
///
/// # Errors
///
/// A path segment that is not permitted or a non-positive/unsafe number.
pub fn checked_project(reference: &ChangeRequestRef) -> Result<String, GitLabUrlError> {
    let repository = &reference.repository;
    let owner_valid = repository.owner.split('/').all(is_segment);
    if !owner_valid || !is_segment(&repository.name) {
        return Err(GitLabUrlError::Project(format!(
            "{}/{}",
            repository.owner, repository.name
        )));
    }
    if reference.number == 0 || reference.number > MAX_SAFE_INTEGER {
        return Err(GitLabUrlError::Number(reference.number));
    }
    Ok(format!("{}/{}", repository.owner, repository.name))
}

/// The REST path prefix of a merge request.
///
/// # Errors
///
/// The project or number cannot be inlined.
pub fn merge_request_path(reference: &ChangeRequestRef) -> Result<String, GitLabUrlError> {
    Ok(format!(
        "projects/{}/merge_requests/{}",
        encode_component(&checked_project(reference)?),
        reference.number
    ))
}

/// Parse a Git remote URL.
///
/// Accepts http(s), ssh, git, and scp-like forms with nested groups and an
/// optional `.git` suffix or trailing slash. HTTP(S) ports belong to the host
/// identity; SSH and Git transport ports do not.
#[must_use]
pub fn parse_remote_url(url: &str) -> Option<GitLabLocation> {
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
    location(host, &parts)
}

fn trim_git_suffix(path: &str) -> &str {
    if path.len() >= 4
        && path.is_char_boundary(path.len() - 4)
        && path[path.len() - 4..].eq_ignore_ascii_case(".git")
    {
        &path[..path.len() - 4]
    } else {
        path
    }
}

/// Parse a merge request web URL.
#[must_use]
pub fn parse_merge_request_url(url: &str) -> Option<(GitLabLocation, u64)> {
    let captures = MERGE_REQUEST.captures(url.trim())?;
    let host = captures.get(1).map_or("", |part| part.as_str());
    let path = captures.get(2).map_or("", |part| part.as_str());
    let number = captures
        .get(3)
        .map_or("", |part| part.as_str())
        .parse::<u64>()
        .ok()?;
    let parts: Vec<&str> = path.split('/').collect();
    let parsed = location(host, &parts)?;
    if number == 0 || number > MAX_SAFE_INTEGER {
        return None;
    }
    Some((parsed, number))
}

/// Parse an issue or work-item web URL.
#[must_use]
pub fn parse_issue_url(url: &str) -> Option<(GitLabLocation, u64)> {
    let captures = ISSUE.captures(url.trim())?;
    let host = captures.get(1).map_or("", |part| part.as_str());
    let path = captures.get(2).map_or("", |part| part.as_str());
    let number = captures
        .get(3)
        .map_or("", |part| part.as_str())
        .parse::<u64>()
        .ok()?;
    let parts: Vec<&str> = path.split('/').collect();
    location(host, &parts).map(|location| (location, number))
}

/// Percent-encode each segment of a repository-relative path.
#[must_use]
pub fn encoded_path(path: &str) -> String {
    path.split('/')
        .map(encode_component)
        .collect::<Vec<_>>()
        .join("/")
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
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

/// Build the repository of a location.
#[must_use]
pub fn repository_of(location: &GitLabLocation) -> RepositoryRef {
    RepositoryRef {
        forge: Forge::GitLab,
        host: location.host.clone(),
        owner: location.owner.clone(),
        name: location.name.clone(),
    }
}

/// Resolve an avatar URL GitLab names by its path on the host.
#[must_use]
pub fn avatar_url_of(host: &str, url: Option<&str>) -> Option<String> {
    url.map(|url| {
        if url.starts_with('/') {
            format!("https://{host}{url}")
        } else {
            url.to_owned()
        }
    })
}

/// The URL methods of the GitLab provider for the hosts it serves.
#[derive(Clone, Debug)]
pub struct GitLabUrls {
    served: BTreeSet<String>,
}

impl GitLabUrls {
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
        Some(repository_of(&location))
    }

    /// Map a merge request URL on a served host.
    #[must_use]
    pub fn change_request_from_url(&self, url: &str) -> Option<ChangeRequestRef> {
        let (location, number) = parse_merge_request_url(url)?;
        if !self.served.contains(&location.host) {
            return None;
        }
        Some(ChangeRequestRef {
            repository: repository_of(&location),
            number,
        })
    }

    /// The canonical merge request web URL.
    #[must_use]
    pub fn change_request_url(&self, reference: &ChangeRequestRef) -> String {
        let repository = &reference.repository;
        format!(
            "https://{}/{}/{}/-/merge_requests/{}",
            repository.host, repository.owner, repository.name, reference.number
        )
    }

    /// The web URL of one file at a commit.
    #[must_use]
    pub fn file_url(&self, reference: &ChangeRequestRef, commit: &str, path: &str) -> String {
        let repository = &reference.repository;
        format!(
            "https://{}/{}/{}/-/blob/{commit}/{}",
            repository.host,
            repository.owner,
            repository.name,
            encoded_path(path)
        )
    }
}
