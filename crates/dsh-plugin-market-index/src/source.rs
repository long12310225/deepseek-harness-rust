//! Address syntax for Git-backed market indexes, shared by the host and
//! Discover.
//!
//! Ports `packages/util/plugin-market-index/src/source.ts`.

use crate::error::MarketSourceError;
use crate::types::GitMarketIndexSource;
use url::Url;

const DEFAULT_PATH: &str = "index.json";

/// Recognize Git repository addresses without contacting the source.
#[must_use]
pub fn is_git_market_index_source_address(input: &str) -> bool {
    let address = input.trim();
    if address.starts_with("git+https://")
        || address.starts_with("git+ssh://")
        || address.starts_with("ssh://")
        || ssh_shorthand(address).is_some()
    {
        return true;
    }
    let Ok(url) = Url::parse(address) else {
        return false;
    };
    if url.scheme() != "https" || url.host_str() == Some("raw.githubusercontent.com") {
        return false;
    }
    if url.host_str() == Some("github.com") {
        return is_github_repository(url.path());
    }
    let path = url.path().to_ascii_lowercase();
    path.ends_with(".git") || path.ends_with(".git/")
}

/// Parse a Git index address for use as a source key and a Git remote.
///
/// # Errors
///
/// The oracle's diagnostic for an unsupported remote, option,
/// repository-relative path, or ref.
pub fn parse_git_market_index_source(
    input: &str,
) -> Result<GitMarketIndexSource, MarketSourceError> {
    if !(input.starts_with("git+https://") || input.starts_with("git+ssh://")) {
        return Err(MarketSourceError::new(
            "Use a git+https or git+ssh index address",
        ));
    }
    let Ok(remote) = Url::parse(&input[4..]) else {
        return Err(MarketSourceError::new(
            "Use a Git repository address with a host and repository path",
        ));
    };
    let ssh = remote.scheme() == "ssh";
    if remote.as_str().contains('#')
        || remote
            .password()
            .is_some_and(|password| !password.is_empty())
        || (ssh && !ssh_user(remote.username()))
        || (!ssh && !remote.username().is_empty())
    {
        return Err(MarketSourceError::new(
            "Git index addresses cannot contain credentials or fragments; SSH addresses include an SSH user",
        ));
    }
    if remote.host_str().is_none_or(str::is_empty)
        || remote.path().is_empty()
        || remote.path() == "/"
        || input
            .chars()
            .any(|character| character.is_whitespace() || character == '\\')
    {
        return Err(MarketSourceError::new(
            "Use a Git repository address with a host and repository path",
        ));
    }
    let mut remote = remote;
    if remote.host_str() == Some("github.com") {
        if !is_github_repository(remote.path()) {
            return Err(MarketSourceError::new(
                "Use the GitHub repository address and specify the index file separately",
            ));
        }
        let project = remote.path().trim_end_matches('/').to_owned();
        let project = if project.ends_with(".git") {
            project
        } else {
            format!("{project}.git")
        };
        remote.set_path(&project);
    }
    let mut path = DEFAULT_PATH.to_owned();
    let mut git_ref: Option<String> = None;
    let mut path_count = 0;
    let mut ref_count = 0;
    for (key, value) in remote.query_pairs() {
        match key.as_ref() {
            "path" => {
                path_count += 1;
                path = value.into_owned();
            }
            "ref" => {
                ref_count += 1;
                git_ref = Some(value.into_owned());
            }
            _ => {
                return Err(MarketSourceError::new(
                    "A Git index address accepts one path and one ref option",
                ));
            }
        }
    }
    if path_count > 1 || ref_count > 1 {
        return Err(MarketSourceError::new(
            "A Git index address accepts one path and one ref option",
        ));
    }
    if path
        .chars()
        .any(|character| character.is_control() || character == '\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(MarketSourceError::new(
            "Use an index file path relative to the repository root",
        ));
    }
    if let Some(reference) = &git_ref
        && !valid_ref(reference)
    {
        return Err(MarketSourceError::new(
            "Use a Git branch name or a full commit SHA",
        ));
    }
    if let Some(reference) = git_ref.take() {
        git_ref = Some(
            if reference.len() == 40 && reference.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                reference.to_ascii_lowercase()
            } else {
                reference
            },
        );
    }
    let mut repository_url = remote.clone();
    repository_url.set_query(None);
    let repository = repository_url.as_str().to_owned();
    remote.set_query(None);
    if path != DEFAULT_PATH {
        remote.query_pairs_mut().append_pair("path", &path);
    }
    if let Some(reference) = &git_ref {
        remote.query_pairs_mut().append_pair("ref", reference);
    }
    Ok(GitMarketIndexSource {
        url: format!("git+{}", remote.as_str()),
        repository,
        path,
        git_ref,
    })
}

/// Turn a pasted Git repository link into an explicit Git index address.
///
/// # Errors
///
/// When the address or options cannot be used by a Git index source.
pub fn git_market_index_source(
    input: &str,
    path: Option<&str>,
    reference: Option<&str>,
) -> Result<String, MarketSourceError> {
    let address = input.trim();
    let url = match ssh_shorthand(address) {
        Some(rest) => format!("ssh://git@github.com/{rest}"),
        None => address.strip_prefix("git+").unwrap_or(address).to_owned(),
    };
    let Ok(mut url) = Url::parse(&url) else {
        return Err(MarketSourceError::new(
            "Use a Git repository address with a host and repository path",
        ));
    };
    if let Some(path) = path.filter(|path| !path.is_empty()) {
        url.query_pairs_mut().append_pair("path", path);
    }
    if let Some(reference) = reference.filter(|reference| !reference.is_empty()) {
        url.query_pairs_mut().append_pair("ref", reference);
    }
    parse_git_market_index_source(&format!("git+{}", url.as_str())).map(|source| source.url)
}

fn ssh_shorthand(address: &str) -> Option<&str> {
    let lower = address.to_ascii_lowercase();
    let prefix = "git@github.com:";
    if !lower.starts_with(prefix) {
        return None;
    }
    let rest = &address[prefix.len()..];
    if rest.is_empty()
        || rest.chars().any(|character| matches!(character, '?' | '#'))
        || rest.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(rest)
}

fn is_github_repository(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let mut parts = rest.split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(repository) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && !owner.is_empty()
        && !repository.is_empty()
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        && repository
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn ssh_user(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphanumeric() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn valid_ref(reference: &str) -> bool {
    if reference == "@" || reference == "HEAD" || reference.starts_with('-') {
        return false;
    }
    if reference.contains("..") || reference.contains("@{") || reference.ends_with('.') {
        return false;
    }
    if reference.chars().any(|character| {
        character.is_ascii_control()
            || character == ' '
            || character == '\u{7f}'
            || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        return false;
    }
    !reference
        .split('/')
        .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with(".lock"))
}
