//! Merge-request patches through diff versions, commit comparisons, merge
//! bases, and raw file text.
//!
//! Ports `packages/experimental/forge-gitlab/src/diff.ts` (without the
//! text-diff fallback for a file GitLab collapsed).

use std::sync::LazyLock;

use dsh_forge::{ChangeRequestRef, ForgeFailure};
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::api::GitLabApi;
use crate::{checked_project, merge_request_path};

static COMMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:[0-9a-f]{40}|[0-9a-f]{64})$").expect("commit"));

/// Whether a value is a full 40- or 64-digit hexadecimal commit.
#[must_use]
pub fn is_commit(value: &str) -> bool {
    COMMIT.is_match(value)
}

/// One merge-request diff version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffVersion {
    /// GitLab's numeric version id.
    pub id: u64,
    /// Head commit of the version.
    pub head_commit_sha: String,
    /// Merge base of the version.
    pub base_commit_sha: String,
    /// Target branch tip recorded with the version.
    pub start_commit_sha: String,
    /// File count, with a `+` suffix when GitLab truncated it.
    pub real_size: Option<String>,
}

/// One changed file of a diff version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffFile {
    /// Path on the old side.
    pub old_path: String,
    /// Path on the new side.
    pub new_path: String,
    /// Old file mode.
    pub a_mode: Option<String>,
    /// New file mode.
    pub b_mode: Option<String>,
    /// Whether the file is new.
    pub new_file: bool,
    /// Whether the file was renamed.
    pub renamed_file: bool,
    /// Whether the file was deleted.
    pub deleted_file: bool,
    /// GitLab's unified diff, empty for a collapsed or too-large file.
    pub diff: String,
    /// Whether GitLab collapsed the diff.
    pub collapsed: bool,
    /// Whether GitLab found the file too large.
    pub too_large: bool,
}

fn failure(message: impl Into<String>) -> ForgeFailure {
    ForgeFailure {
        code: "unavailable".to_owned(),
        message: message.into(),
    }
}

fn project_path(reference: &ChangeRequestRef) -> Result<String, ForgeFailure> {
    checked_project(reference).map_err(|error| failure(error.to_string()))
}

/// Find the newest diff version and check that it is at `head_sha`.
///
/// # Errors
///
/// A refused address, a failed read, or a malformed listing.
pub async fn newest_version(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    head_sha: &str,
    cancellation: &CancellationToken,
) -> Result<DiffVersion, ForgeFailure> {
    let path = merge_request_path(reference).map_err(|error| failure(error.to_string()))?;
    let body = api
        .rest(
            &reference.repository.host,
            &format!("{path}/versions?per_page=1"),
            cancellation,
        )
        .await?;
    let versions = body
        .as_array()
        .ok_or_else(|| failure("unexpected GitLab response to the diff version listing"))?;
    let Some(newest) = versions.first().and_then(version_of) else {
        return Err(ForgeFailure {
            code: "stale".to_owned(),
            message: format!("merge request {} has no diff version yet", reference.number),
        });
    };
    if !newest.head_commit_sha.eq_ignore_ascii_case(head_sha) {
        return Err(ForgeFailure {
            code: "stale".to_owned(),
            message: format!(
                "the merge request head moved from {head_sha} to {}",
                newest.head_commit_sha
            ),
        });
    }
    Ok(newest)
}

fn version_of(value: &Value) -> Option<DiffVersion> {
    Some(DiffVersion {
        id: value.get("id")?.as_u64()?,
        head_commit_sha: value.get("head_commit_sha")?.as_str()?.to_owned(),
        base_commit_sha: value.get("base_commit_sha")?.as_str()?.to_owned(),
        start_commit_sha: value.get("start_commit_sha")?.as_str()?.to_owned(),
        real_size: match value.get("real_size")? {
            Value::Null => None,
            Value::String(size) => Some(size.clone()),
            _ => return None,
        },
    })
}

/// Read the patch of one diff version, the changes from its merge base to its
/// head.
///
/// # Errors
///
/// A refused address, a failed read, a malformed answer, or a file GitLab
/// collapsed (its diff is not generated in this port).
pub async fn version_patch(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    version: &DiffVersion,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    if version
        .real_size
        .as_deref()
        .is_some_and(|size| size.ends_with('+'))
    {
        return Err(ForgeFailure {
            code: "too-large".to_owned(),
            message: format!(
                "merge request {} changes more files than GitLab lists",
                reference.number
            ),
        });
    }
    let path = merge_request_path(reference).map_err(|error| failure(error.to_string()))?;
    let body = api
        .rest(
            &reference.repository.host,
            &format!("{path}/versions/{}?unidiff=true", version.id),
            cancellation,
        )
        .await?;
    let files =
        diffs_of(&body).ok_or_else(|| failure("unexpected GitLab response to the diff version"))?;
    assemble(
        api,
        reference,
        &files,
        &version.base_commit_sha,
        &version.head_commit_sha,
        cancellation,
    )
    .await
}

/// Read the changes from commit `base` to commit `head`.
///
/// # Errors
///
/// A refused address, a failed read, a malformed answer, a comparison GitLab
/// stopped for time, or a file GitLab collapsed.
pub async fn compare_patch(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    base: &str,
    head: &str,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    let project = encode_component(&project_path(reference)?);
    let body = api
        .rest(
            &reference.repository.host,
            &format!("projects/{project}/repository/compare?from={base}&to={head}&unidiff=true"),
            cancellation,
        )
        .await?;
    if body.get("compare_timeout").and_then(Value::as_bool) == Some(true) {
        return Err(ForgeFailure {
            code: "too-large".to_owned(),
            message: format!("GitLab stopped comparing {base} with {head}"),
        });
    }
    let files =
        diffs_of(&body).ok_or_else(|| failure("unexpected GitLab response to the comparison"))?;
    assemble(api, reference, &files, base, head, cancellation).await
}

fn diffs_of(body: &Value) -> Option<Vec<DiffFile>> {
    let entries = body.get("diffs")?.as_array()?;
    let mut files = Vec::with_capacity(entries.len());
    for entry in entries {
        files.push(DiffFile {
            old_path: entry.get("old_path")?.as_str()?.to_owned(),
            new_path: entry.get("new_path")?.as_str()?.to_owned(),
            a_mode: match entry.get("a_mode")? {
                Value::Null => None,
                Value::String(mode) => Some(mode.clone()),
                _ => return None,
            },
            b_mode: match entry.get("b_mode")? {
                Value::Null => None,
                Value::String(mode) => Some(mode.clone()),
                _ => return None,
            },
            new_file: entry.get("new_file")?.as_bool()?,
            renamed_file: entry.get("renamed_file")?.as_bool()?,
            deleted_file: entry.get("deleted_file")?.as_bool()?,
            diff: entry.get("diff")?.as_str()?.to_owned(),
            collapsed: entry
                .get("collapsed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            too_large: entry
                .get("too_large")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    Some(files)
}

async fn assemble(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    files: &[DiffFile],
    base: &str,
    head: &str,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    let mut ordered: Vec<&DiffFile> = files.iter().collect();
    ordered.sort_by(|left, right| {
        format!("{}\0{}", left.old_path, left.new_path)
            .cmp(&format!("{}\0{}", right.old_path, right.new_path))
    });
    let mut patch = String::new();
    for file in ordered {
        let body = if file.diff.is_empty() && (file.collapsed || file.too_large) {
            compare_texts(api, reference, file, base, head, cancellation).await?
        } else {
            file.diff.clone()
        };
        patch.push_str(&format!(
            "diff --git a/{} b/{}\n",
            file.old_path, file.new_path
        ));
        if file.new_file {
            patch.push_str(&format!(
                "new file mode {}\n",
                file.b_mode.as_deref().unwrap_or("100644")
            ));
        } else if file.deleted_file {
            patch.push_str(&format!(
                "deleted file mode {}\n",
                file.a_mode.as_deref().unwrap_or("100644")
            ));
        } else if file.a_mode.is_some() && file.b_mode.is_some() && file.a_mode != file.b_mode {
            patch.push_str(&format!(
                "old mode {}\nnew mode {}\n",
                file.a_mode.as_deref().unwrap_or_default(),
                file.b_mode.as_deref().unwrap_or_default()
            ));
        }
        if file.renamed_file {
            patch.push_str(&format!(
                "rename from {}\nrename to {}\n",
                file.old_path, file.new_path
            ));
        }
        patch.push_str(&body);
        if !body.is_empty() && !body.ends_with('\n') {
            patch.push('\n');
        }
    }
    Ok(patch)
}

/// Read the merge base of two commits.
///
/// # Errors
///
/// A refused address, a failed read, or a full commit not named.
pub async fn merge_base_of(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    base: &str,
    head: &str,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    let project = encode_component(&project_path(reference)?);
    let body = api
        .rest(
            &reference.repository.host,
            &format!("projects/{project}/repository/merge_base?refs[]={base}&refs[]={head}"),
            cancellation,
        )
        .await?;
    match body.get("id").and_then(Value::as_str) {
        Some(id) if is_commit(id) => Ok(id.to_owned()),
        _ => Err(failure("GitLab named no full merge base commit")),
    }
}

/// Read the raw text of a file at a commit.
///
/// # Errors
///
/// A refused address, or a failed read.
pub async fn file_text_of(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    commit: &str,
    path: &str,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    let project = encode_component(&project_path(reference)?);
    api.rest_text(
        &reference.repository.host,
        &format!(
            "projects/{project}/repository/files/{}/raw?ref={commit}",
            encode_component(path)
        ),
        cancellation,
    )
    .await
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

async fn read_file_text(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    commit: &str,
    path: &str,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    match file_text_of(api, reference, commit, path, cancellation).await {
        Ok(text) => Ok(text),
        Err(failure) if failure.code == "not-found" => Ok(String::new()),
        Err(failure) => Err(failure),
    }
}

async fn compare_texts(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    file: &DiffFile,
    base: &str,
    head: &str,
    cancellation: &CancellationToken,
) -> Result<String, ForgeFailure> {
    let before = if file.new_file {
        String::new()
    } else {
        read_file_text(api, reference, base, &file.old_path, cancellation).await?
    };
    let after = if file.deleted_file {
        String::new()
    } else {
        read_file_text(api, reference, head, &file.new_path, cancellation).await?
    };
    let old_name = if file.new_file {
        "/dev/null"
    } else {
        &format!("a/{}", file.old_path)
    };
    let new_name = if file.deleted_file {
        "/dev/null"
    } else {
        &format!("b/{}", file.new_path)
    };
    if before.contains('\0') || after.contains('\0') {
        return Ok(format!("Binary files {old_name} and {new_name} differ\n"));
    }
    Ok(text_patch(old_name, new_name, &before, &after))
}

/// Compare two texts as a unified patch with three lines of context.
#[must_use]
pub fn text_patch(old_name: &str, new_name: &str, before: &str, after: &str) -> String {
    let diff = similar::TextDiff::from_lines(before, after);
    diff.unified_diff()
        .context_radius(3)
        .header(old_name, new_name)
        .to_string()
}

/// Read the changed files of one diff version with GitLab's per-file diffs.
///
/// # Errors
///
/// A refused address, a failed read, or a malformed answer.
pub async fn version_files(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    version: u64,
    cancellation: &CancellationToken,
) -> Result<Vec<crate::position::VersionFile>, ForgeFailure> {
    let path = merge_request_path(reference).map_err(|error| failure(error.to_string()))?;
    let body = api
        .rest(
            &reference.repository.host,
            &format!("{path}/versions/{version}?unidiff=true"),
            cancellation,
        )
        .await?;
    let entries = body
        .get("diffs")
        .and_then(Value::as_array)
        .ok_or_else(|| failure("unexpected GitLab response to the diff version"))?;
    let base = body
        .get("base_commit_sha")
        .and_then(Value::as_str)
        .ok_or_else(|| failure("unexpected GitLab response to the diff version"))?;
    let head = body
        .get("head_commit_sha")
        .and_then(Value::as_str)
        .ok_or_else(|| failure("unexpected GitLab response to the diff version"))?;
    let mut files = Vec::with_capacity(entries.len());
    for entry in entries {
        let old_path = entry
            .get("old_path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let new_path = entry
            .get("new_path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut diff = entry
            .get("diff")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if diff.is_empty()
            && (entry.get("collapsed").and_then(Value::as_bool) == Some(true)
                || entry.get("too_large").and_then(Value::as_bool) == Some(true))
        {
            let new_file = entry.get("new_file").and_then(Value::as_bool) == Some(true);
            let deleted = entry.get("deleted_file").and_then(Value::as_bool) == Some(true);
            let before = if new_file {
                String::new()
            } else {
                read_file_text(api, reference, base, &old_path, cancellation).await?
            };
            let after = if deleted {
                String::new()
            } else {
                read_file_text(api, reference, head, &new_path, cancellation).await?
            };
            let old_name = if new_file {
                "/dev/null".to_owned()
            } else {
                format!("a/{old_path}")
            };
            let new_name = if deleted {
                "/dev/null".to_owned()
            } else {
                format!("b/{new_path}")
            };
            diff = if before.contains('\0') || after.contains('\0') {
                format!("Binary files {old_name} and {new_name} differ\n")
            } else {
                text_patch(&old_name, &new_name, &before, &after)
            };
        }
        files.push(crate::position::VersionFile {
            old_path,
            new_path,
            diff,
        });
    }
    Ok(files)
}
