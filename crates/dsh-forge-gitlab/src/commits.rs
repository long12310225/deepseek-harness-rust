//! The commits of a merge request through the REST commit listing, oldest
//! first.
//!
//! Ports `packages/experimental/forge-gitlab/src/commits.ts`.

use dsh_forge::{ChangeRequestRef, ForgeCommit, ForgeCommitList, ForgeFailure};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::api::GitLabApi;
use crate::merge_request_path;

/// Commits per page; GitLab's REST maximum.
pub const PAGE: u64 = 100;

/// List a merge request's commits at its current head, at most `limit`.
///
/// GitLab lists them newest first with the total in `X-Total`, so the pages
/// holding the oldest `limit` commits are read.
///
/// # Errors
///
/// A refused address, a failed read, or a malformed listing.
pub async fn read_commits(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    limit: u64,
    cancellation: &CancellationToken,
) -> Result<ForgeCommitList, ForgeFailure> {
    let unexpected = || ForgeFailure {
        code: "unavailable".to_owned(),
        message: "unexpected GitLab response to the commit listing".to_owned(),
    };
    let host = &reference.repository.host;
    let path = format!(
        "{}/commits?per_page={PAGE}",
        merge_request_path(reference).map_err(|error| ForgeFailure {
            code: "unavailable".to_owned(),
            message: error.to_string(),
        })?
    );
    let first = api
        .rest_page(host, &format!("{path}&page=1"), cancellation)
        .await?;
    let parsed = commits_of(&first.body).ok_or_else(unexpected)?;
    let Some(newest) = parsed.first() else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: format!("merge request {} lists no commits", reference.number),
        });
    };
    let head = newest.sha.clone();
    let total = first.total.unwrap_or(parsed.len() as u64);
    let skip = total.saturating_sub(limit);
    let mut pages: std::collections::BTreeMap<u64, Vec<ForgeCommit>> =
        std::collections::BTreeMap::from([(1, parsed)]);
    let mut page = skip / PAGE + 1;
    while (page - 1) * PAGE < total {
        if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(page) {
            let next = api
                .rest_page(host, &format!("{path}&page={page}"), cancellation)
                .await?;
            entry.insert(commits_of(&next.body).ok_or_else(unexpected)?);
        }
        page += 1;
    }
    let mut ordered: Vec<(u64, ForgeCommit)> = pages
        .into_iter()
        .flat_map(|(page, entries)| {
            entries
                .into_iter()
                .enumerate()
                .map(move |(index, commit)| ((page - 1) * PAGE + index as u64, commit))
        })
        .filter(|(position, _)| *position >= skip)
        .collect();
    ordered.sort_by_key(|(position, _)| *position);
    let commits: Vec<ForgeCommit> = ordered
        .into_iter()
        .map(|(_, commit)| commit)
        .rev()
        .collect();
    Ok(ForgeCommitList {
        head_sha: head,
        truncated: total > limit,
        commits,
    })
}

fn commits_of(body: &Value) -> Option<Vec<ForgeCommit>> {
    let entries = body.as_array()?;
    let mut commits = Vec::with_capacity(entries.len());
    for entry in entries {
        let sha = entry.get("id")?.as_str()?.to_owned();
        let parents = entry.get("parent_ids")?.as_array()?;
        let parent = parents.first().and_then(Value::as_str).map(str::to_owned);
        commits.push(ForgeCommit {
            sha,
            parent,
            title: entry.get("title")?.as_str()?.to_owned(),
            author: match entry.get("author_name")? {
                Value::Null => None,
                Value::String(name) => Some(name.clone()),
                _ => return None,
            },
            authored_at: entry.get("authored_date")?.as_str()?.to_owned(),
        });
    }
    Some(commits)
}
