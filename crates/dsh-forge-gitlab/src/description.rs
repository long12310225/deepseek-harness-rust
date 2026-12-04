//! Merge request descriptions through GraphQL, with the uploads they name at
//! the addresses GitLab serves them from.
//!
//! Ports `packages/experimental/forge-gitlab/src/description.ts`.

use std::sync::LazyLock;

use dsh_forge::{ChangeRequestDescription, ChangeRequestLabel, ChangeRequestRef, ForgeFailure};
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::api::GitLabApi;
use crate::checked_project;

/// Most labels one read lists, GitLab's connection page maximum.
pub const LABELS: u64 = 100;

/// One merge request's description, creation time, labels, and project id.
pub const DESCRIPTION_QUERY: &str = r"query($path: ID!, $iid: String!) {
  project(fullPath: $path) { id mergeRequest(iid: $iid) { description createdAt labels(first: 100) { count nodes { title color } } } }
}";

/// Global id of a project, ending in its upload-address number.
pub static PROJECT_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^gid://gitlab/Project/\d+$").expect("project id"));

static UPLOAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\]\(|\bsrc=")(/uploads/[0-9a-f]{32}/)"#).expect("upload"));
static COLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^#([0-9a-f]{6})$").expect("color"));

/// Give the uploads a Markdown text names the addresses GitLab's own rendering
/// gives them.
#[must_use]
pub fn with_upload_addresses(text: &str, host: &str, project: &str) -> String {
    let number = project.rsplit('/').next().unwrap_or(project);
    let uploads = format!("https://{host}/-/project/{number}");
    UPLOAD
        .replace_all(text, |captures: &regex::Captures<'_>| {
            format!(
                "{}{}{}",
                captures.get(1).map_or("", |lead| lead.as_str()),
                uploads,
                captures.get(2).map_or("", |upload| upload.as_str())
            )
        })
        .into_owned()
}

/// Read a merge request's description and labels through one request.
///
/// # Errors
///
/// A refused address, a coded read failure, or a malformed response.
pub async fn read_description(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    cancellation: &CancellationToken,
) -> Result<ChangeRequestDescription, ForgeFailure> {
    let path = checked_project(reference).map_err(|error| ForgeFailure {
        code: "unavailable".to_owned(),
        message: error.to_string(),
    })?;
    let data = api
        .graphql(
            &reference.repository.host,
            DESCRIPTION_QUERY,
            &serde_json::json!({"path": path, "iid": reference.number.to_string()}),
            cancellation,
        )
        .await?;
    let Some((project, merge)) = description_of(&data) else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the description read".to_owned(),
        });
    };
    let (Some(project), Some(merge)) = (project, merge) else {
        return Err(ForgeFailure {
            code: "not-found".to_owned(),
            message: format!("merge request {} was not found", reference.number),
        });
    };
    Ok(ChangeRequestDescription {
        body: with_upload_addresses(
            merge.description.as_deref().unwrap_or_default(),
            &reference.repository.host,
            &project,
        ),
        labels: merge
            .labels
            .into_iter()
            .map(|(name, color)| ChangeRequestLabel {
                name,
                color: COLOR
                    .captures(&color)
                    .and_then(|captures| captures.get(1))
                    .map(|digits| digits.as_str().to_ascii_lowercase()),
            })
            .collect(),
        labels_truncated: merge.total_labels > merge.listed,
        images: std::collections::BTreeMap::new(),
        images_expire_at: None,
        created_at: merge.created_at,
    })
}

struct Merge {
    description: Option<String>,
    created_at: String,
    total_labels: u64,
    listed: u64,
    labels: Vec<(String, String)>,
}

fn description_of(data: &Value) -> Option<(Option<String>, Option<Merge>)> {
    let project = data.get("project")?;
    if project.is_null() {
        return Some((None, None));
    }
    let id = project.get("id")?.as_str()?.to_owned();
    if !PROJECT_ID.is_match(&id) {
        return None;
    }
    let merge = project.get("mergeRequest")?;
    if merge.is_null() {
        return Some((Some(id), None));
    }
    let labels = merge.get("labels")?;
    let total_labels = labels.get("count")?.as_u64()?;
    let nodes = labels.get("nodes")?.as_array()?;
    let mut listed = Vec::with_capacity(nodes.len());
    for node in nodes {
        listed.push((
            node.get("title")?.as_str()?.to_owned(),
            node.get("color")?.as_str()?.to_owned(),
        ));
    }
    let description = match merge.get("description")? {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        _ => return None,
    };
    Some((
        Some(id),
        Some(Merge {
            description,
            created_at: merge.get("createdAt")?.as_str()?.to_owned(),
            total_labels,
            listed: listed.len() as u64,
            labels: listed,
        }),
    ))
}
