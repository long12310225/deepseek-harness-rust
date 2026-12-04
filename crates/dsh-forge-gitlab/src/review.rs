//! GitLab review ids and hunk cutting.
//!
//! Ports the id helpers and `hunkUntil` from
//! `packages/experimental/forge-gitlab/src/review.ts`.

use std::sync::LazyLock;

use regex::Regex;

use crate::position::parse_hunks;

/// The one pending review a GitLab user has per merge request.
pub const DRAFT_REVIEW: &str = "draft-notes";

/// Prefix of draft comment and thread ids.
pub const DRAFT: &str = "draft-";

static COMMENT_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:draft-)?[1-9]\d{0,17}$").expect("comment id"));
static DISCUSSION_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{40}$").expect("discussion id"));

/// Comment id of a draft note.
#[must_use]
pub fn draft_comment_id(id: u64) -> String {
    format!("{DRAFT}{id}")
}

/// The GitLab note or draft note id, or `None` for an id this provider never
/// issued.
#[must_use]
pub fn note_of(id: &str) -> Option<(bool, String)> {
    if !COMMENT_ID.is_match(id) {
        return None;
    }
    let draft = id.starts_with(DRAFT);
    Some((
        draft,
        if draft {
            id[DRAFT.len()..].to_owned()
        } else {
            id.to_owned()
        },
    ))
}

/// GitLab's discussion id, or `None` for a draft note's thread.
#[must_use]
pub fn discussion_of(id: &str) -> Option<String> {
    DISCUSSION_ID.is_match(id).then(|| id.to_owned())
}

/// Cut the hunk of a one-file patch that holds a line, ending at that line.
#[must_use]
pub fn hunk_until(patch: Option<&str>, side: char, line: i64) -> Option<String> {
    let patch = patch?;
    let hunks = parse_hunks(patch)?;
    for hunk in hunks {
        let mut old_line = hunk.old_start;
        let mut new_line = hunk.new_start;
        let mut kept: Vec<String> = Vec::new();
        for text in &hunk.lines {
            if text.starts_with('\\') {
                continue;
            }
            let at_line = if side == 'R' {
                !text.starts_with('-') && new_line == line
            } else {
                !text.starts_with('+') && old_line == line
            };
            kept.push(text.clone());
            if at_line {
                let old_count = kept.iter().filter(|entry| !entry.starts_with('+')).count() as i64;
                let new_count = kept.iter().filter(|entry| !entry.starts_with('-')).count() as i64;
                let start = |start: i64, count: i64| if count == 0 { start - 1 } else { start };
                return Some(format!(
                    "@@ -{},{} +{},{} @@\n{}",
                    start(hunk.old_start, old_count),
                    old_count,
                    start(hunk.new_start, new_count),
                    new_count,
                    kept.join("\n")
                ));
            }
            if !text.starts_with('+') {
                old_line += 1;
            }
            if !text.starts_with('-') {
                new_line += 1;
            }
        }
    }
    None
}

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use dsh_forge::{
    ChangeRequestRef, DiffSide, ForgeAnchor, ForgeCommentAuthor, ForgeFailure, ForgePendingReview,
    ForgeReviewComment, ForgeReviewData, ForgeReviewEvent, ForgeReviewThread, ReviewSubject,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::api::GitLabApi;
use crate::{avatar_url_of, checked_project, merge_request_path};

/// Discussions per page.
pub const PAGE: usize = 100;
/// Diff versions read for outdated threads.
pub const VERSION_PAGE: u64 = 100;

/// Bounds of one review read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewLimits {
    /// Most threads returned.
    pub max_review_threads: usize,
    /// Most JSON bytes kept.
    pub max_output_bytes: usize,
    /// Most outdated threads read at once.
    pub max_concurrent_requests: usize,
}

/// One file of the diff a thread position names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionFile {
    /// The diff version at the head, when GitLab keeps its files.
    pub version: Option<u64>,
    /// Merge base the diff starts at.
    pub base_sha: String,
    /// Head the diff ends at.
    pub head_sha: String,
    /// Path on the old side.
    pub old_path: String,
    /// Path on the new side.
    pub new_path: String,
}

/// Reads one file's patch at a position's version or commits.
pub type VersionFilePatch =
    Arc<dyn Fn(PositionFile) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// The permissions query.
pub const PERMISSIONS_QUERY: &str = r"query($path: ID!, $iid: String!, $cursor: String) {
  currentUser { username avatarUrl }
  project(fullPath: $path) { mergeRequest(iid: $iid) {
    userPermissions { createNote }
    reviewers(first: 100) { nodes { username } }
    discussions(first: 100, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes {
        id resolvable userPermissions { resolveNote }
        notes(first: 100) { pageInfo { hasNextPage } nodes { id userPermissions { adminNote } } }
      }
    }
  } }
}";

struct Rights {
    viewer: Option<(String, Option<String>)>,
    reviewer: bool,
    comment: bool,
    resolve: HashSet<String>,
    admin: HashSet<String>,
    truncated: bool,
}

struct Discussion {
    id: String,
    notes: Vec<Note>,
}

struct Note {
    id: u64,
    body: String,
    system: bool,
    created_at: String,
    resolved: bool,
    author: Option<(String, Option<String>)>,
    position: Option<Position>,
}

#[derive(Clone)]
struct Position {
    base_sha: String,
    head_sha: String,
    position_type: Option<String>,
    old_path: Option<String>,
    new_path: Option<String>,
    old_line: Option<u64>,
    new_line: Option<u64>,
    line_start: Option<u64>,
    line_end: Option<u64>,
}

struct Draft {
    id: u64,
    discussion_id: Option<String>,
    note: String,
    position: Option<Position>,
}

/// Read the review threads of a merge request at `head_sha`.
///
/// # Errors
///
/// A refused address, a failed read, a malformed answer, or a stale head.
pub async fn read_review_threads(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    head_sha: &str,
    limits: ReviewLimits,
    file_patch: &VersionFilePatch,
    cancellation: &CancellationToken,
) -> Result<ForgeReviewData, ForgeFailure> {
    let host = &reference.repository.host;
    let path = merge_request_path(reference).map_err(|error| ForgeFailure {
        code: "unavailable".to_owned(),
        message: error.to_string(),
    })?;
    let rights = read_rights(api, reference, limits, cancellation).await?;
    let (discussions, discussions_truncated) =
        read_discussions(api, reference, limits, cancellation).await?;
    let listed_drafts = api
        .rest(host, &format!("{path}/draft_notes"), cancellation)
        .await?;
    let drafts = drafts_of(&listed_drafts).ok_or_else(|| ForgeFailure {
        code: "unavailable".to_owned(),
        message: "unexpected GitLab response to the draft note read".to_owned(),
    })?;
    let approvals = api
        .rest(host, &format!("{path}/approvals"), cancellation)
        .await
        .ok();
    let versions = api
        .rest(
            host,
            &format!("{path}/versions?per_page={VERSION_PAGE}"),
            cancellation,
        )
        .await?;
    let Some((newest, version_of)) = versions_of(&versions) else {
        return Err(ForgeFailure {
            code: "unavailable".to_owned(),
            message: "unexpected GitLab response to the review read".to_owned(),
        });
    };
    if !newest.eq_ignore_ascii_case(head_sha) {
        return Err(ForgeFailure {
            code: "stale".to_owned(),
            message: format!("the merge request head moved from {head_sha} to {newest}"),
        });
    }
    let viewer = rights.viewer.clone();
    let author = viewer.as_ref().map(|(login, avatar)| ForgeCommentAuthor {
        login: login.clone(),
        avatar_url: avatar_url_of(host, avatar.as_deref()),
        bot: false,
    });
    let read_at = now_iso();
    let pending = |draft: &Draft| ForgeReviewComment {
        id: draft_comment_id(draft.id),
        author: author.clone(),
        body: draft.note.clone(),
        created_at: read_at.clone(),
        pending: true,
        url: None,
        viewer_can_edit: true,
        viewer_can_delete: true,
    };
    let mut replies: std::collections::BTreeMap<String, Vec<ForgeReviewComment>> =
        std::collections::BTreeMap::new();
    let mut opened: Vec<(&Draft, Position)> = Vec::new();
    for draft in &drafts {
        if let Some(discussion) = &draft.discussion_id {
            replies
                .entry(discussion.clone())
                .or_default()
                .push(pending(draft));
        } else if let Some(position) = draft.position.clone() {
            opened.push((draft, position));
        }
    }
    let version_at =
        |head: &str| -> Option<Option<u64>> { version_of.get(&head.to_ascii_lowercase()).copied() };
    let mut placed = Vec::new();
    for discussion in discussions.iter().take(limits.max_review_threads) {
        let first = &discussion.notes[0];
        let Some(position) = first.position.clone() else {
            continue;
        };
        let placement = placement_of(&position, head_sha, &version_at, file_patch).await;
        let mut comments: Vec<ForgeReviewComment> = discussion
            .notes
            .iter()
            .filter(|note| !note.system)
            .map(|note| comment_of(reference, note, rights.admin.contains(&note.id.to_string())))
            .collect();
        if let Some(pending_replies) = replies.remove(&discussion.id) {
            comments.extend(pending_replies);
        }
        let Placement {
            path,
            side,
            subject,
            current,
            original,
            diff_hunk,
        } = placement;
        placed.push(ForgeReviewThread {
            id: discussion.id.clone(),
            path,
            side,
            subject,
            current,
            original,
            diff_hunk,
            resolved: first.resolved,
            viewer_can_reply: rights.comment,
            viewer_can_resolve: rights.resolve.contains(&discussion.id),
            comments,
        });
    }
    for (draft, position) in opened {
        let placement = placement_of(&position, head_sha, &version_at, file_patch).await;
        let Placement {
            path,
            side,
            subject,
            current,
            original,
            diff_hunk,
        } = placement;
        placed.push(ForgeReviewThread {
            id: format!("{DRAFT}{}", draft.id),
            path,
            side,
            subject,
            current,
            original,
            diff_hunk,
            resolved: false,
            viewer_can_reply: false,
            viewer_can_resolve: false,
            comments: vec![pending(draft)],
        });
    }
    let placed_len = placed.len();
    let threads = within_bytes(placed, limits.max_output_bytes);
    let approve = approvals.as_ref().and_then(|body| {
        Some((
            body.get("user_has_approved")?.as_bool()?,
            body.get("user_can_approve")?.as_bool()?,
        ))
    });
    let review_events = if !rights.comment {
        Vec::new()
    } else {
        let mut events = vec![ForgeReviewEvent::Comment];
        if approve.is_some_and(|(approved, can)| approved || can) {
            events.push(ForgeReviewEvent::Approve);
        }
        if rights.reviewer {
            events.push(ForgeReviewEvent::RequestChanges);
        }
        events
    };
    Ok(ForgeReviewData {
        head_sha: head_sha.to_owned(),
        viewer: viewer.as_ref().map(|(login, _)| login.clone()),
        truncated: discussions_truncated || rights.truncated || threads.len() < placed_len,
        threads,
        pending_review: if drafts.is_empty() {
            None
        } else {
            Some(ForgePendingReview {
                id: DRAFT_REVIEW.to_owned(),
                comments: drafts.len() as u64,
            })
        },
        viewer_can_review: rights.comment,
        review_events,
    })
}

fn within_bytes(threads: Vec<ForgeReviewThread>, max: usize) -> Vec<ForgeReviewThread> {
    let mut bytes = 0;
    let mut kept = Vec::new();
    for thread in threads {
        bytes += serde_json::to_string(&thread).map_or(0, |text| text.len());
        if bytes > max {
            break;
        }
        kept.push(thread);
    }
    kept
}

async fn read_discussions(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    limits: ReviewLimits,
    cancellation: &CancellationToken,
) -> Result<(Vec<Discussion>, bool), ForgeFailure> {
    let host = &reference.repository.host;
    let path = merge_request_path(reference).map_err(|error| ForgeFailure {
        code: "unavailable".to_owned(),
        message: error.to_string(),
    })?;
    let mut discussions = Vec::new();
    let mut bytes = 0;
    let mut page = 1;
    loop {
        let body = api
            .rest(
                host,
                &format!("{path}/discussions?per_page={PAGE}&page={page}"),
                cancellation,
            )
            .await?;
        bytes += serde_json::to_string(&body).map_or(0, |text| text.len());
        if bytes > limits.max_output_bytes {
            if page == 1 {
                return Err(ForgeFailure {
                    code: "too-large".to_owned(),
                    message: format!(
                        "the discussions of merge request {} exceed maxOutputBytes",
                        reference.number
                    ),
                });
            }
            return Ok((discussions, true));
        }
        let Some(entries) = body.as_array() else {
            return Err(ForgeFailure {
                code: "unavailable".to_owned(),
                message: "unexpected GitLab response to the discussion read".to_owned(),
            });
        };
        let mut count = 0;
        for entry in entries {
            count += 1;
            if let Some(discussion) = discussion_of_value(entry) {
                discussions.push(discussion);
            }
        }
        if discussions.len() > limits.max_review_threads {
            return Ok((discussions, true));
        }
        if count < PAGE {
            return Ok((discussions, false));
        }
        page += 1;
    }
}

async fn read_rights(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    limits: ReviewLimits,
    cancellation: &CancellationToken,
) -> Result<Rights, ForgeFailure> {
    let unexpected = || ForgeFailure {
        code: "unavailable".to_owned(),
        message: "unexpected GitLab response to the permission read".to_owned(),
    };
    let mut resolve = HashSet::new();
    let mut admin = HashSet::new();
    let mut rights: Option<Rights> = None;
    let mut cursor: Option<String> = None;
    let mut bytes = 0;
    let mut unread = false;
    loop {
        let path = checked_project(reference).map_err(|error| ForgeFailure {
            code: "unavailable".to_owned(),
            message: error.to_string(),
        })?;
        let body = api
            .graphql(
                &reference.repository.host,
                PERMISSIONS_QUERY,
                &serde_json::json!({
                    "path": path,
                    "iid": reference.number.to_string(),
                    "cursor": cursor
                }),
                cancellation,
            )
            .await?;
        let Some(project) = body.get("project").filter(|value| !value.is_null()) else {
            return Err(unexpected());
        };
        let Some(merge) = project.get("mergeRequest").filter(|value| !value.is_null()) else {
            return Err(unexpected());
        };
        let some_viewer = match body.get("currentUser") {
            Some(Value::Null) | None => None,
            Some(Value::Object(_)) => {
                let username = body
                    .get("currentUser")
                    .and_then(|viewer| viewer.get("username"))
                    .and_then(Value::as_str);
                let Some(username) = username else {
                    return Err(unexpected());
                };
                Some((
                    username.to_owned(),
                    body.get("currentUser")
                        .and_then(|viewer| viewer.get("avatarUrl"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                ))
            }
            _ => return Err(unexpected()),
        };
        let comment = merge
            .get("userPermissions")
            .and_then(|permissions| permissions.get("createNote"))
            .and_then(Value::as_bool)
            .ok_or_else(unexpected)?;
        let reviewer = some_viewer.as_ref().is_some_and(|(login, _)| {
            merge
                .get("reviewers")
                .and_then(|reviewers| reviewers.get("nodes"))
                .and_then(Value::as_array)
                .is_some_and(|nodes| {
                    nodes.iter().any(|node| {
                        node.get("username")
                            .and_then(Value::as_str)
                            .is_some_and(|name| name.eq_ignore_ascii_case(login))
                    })
                })
        });
        if rights.is_none() {
            rights = Some(Rights {
                viewer: some_viewer,
                reviewer,
                comment,
                resolve: HashSet::new(),
                admin: HashSet::new(),
                truncated: false,
            });
        }
        let discussions = merge.get("discussions").ok_or_else(unexpected)?;
        let nodes = discussions
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(unexpected)?;
        for discussion in nodes {
            if discussion.get("resolvable").and_then(Value::as_bool) == Some(true)
                && discussion
                    .get("userPermissions")
                    .and_then(|permissions| permissions.get("resolveNote"))
                    .and_then(Value::as_bool)
                    == Some(true)
                && let Some(id) = discussion.get("id").and_then(Value::as_str)
            {
                resolve.insert(tail_of(id));
            }
            let notes = discussion.get("notes").ok_or_else(unexpected)?;
            if notes
                .get("pageInfo")
                .and_then(|page| page.get("hasNextPage"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                unread = true;
            }
            if let Some(notes) = notes.get("nodes").and_then(Value::as_array) {
                for note in notes {
                    if note
                        .get("userPermissions")
                        .and_then(|permissions| permissions.get("adminNote"))
                        .and_then(Value::as_bool)
                        == Some(true)
                        && let Some(id) = note.get("id").and_then(Value::as_str)
                    {
                        admin.insert(tail_of(id));
                    }
                }
            }
        }
        bytes += serde_json::to_string(&body).map_or(0, |text| text.len());
        let page = discussions.get("pageInfo");
        cursor = if page
            .and_then(|page| page.get("hasNextPage"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            page.and_then(|page| page.get("endCursor"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        };
        if cursor.is_none() || bytes > limits.max_output_bytes {
            break;
        }
    }
    let mut rights = rights.ok_or_else(unexpected)?;
    rights.resolve = resolve;
    rights.admin = admin;
    rights.truncated = unread || cursor.is_some();
    Ok(rights)
}

fn tail_of(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).to_owned()
}

fn discussion_of_value(value: &Value) -> Option<Discussion> {
    let id = value.get("id")?.as_str()?.to_owned();
    let notes = value.get("notes")?.as_array()?;
    let first = notes.first()?;
    if first.get("type").and_then(Value::as_str) != Some("DiffNote") {
        return None;
    }
    let position = first.get("position").filter(|value| !value.is_null())?;
    let kind = position.get("position_type").and_then(Value::as_str);
    if kind != Some("text") && kind != Some("file") {
        return None;
    }
    let mut parsed = Vec::with_capacity(notes.len());
    for note in notes {
        parsed.push(note_of_value(note)?);
    }
    Some(Discussion { id, notes: parsed })
}

fn note_of_value(value: &Value) -> Option<Note> {
    Some(Note {
        id: value.get("id")?.as_u64()?,
        body: value.get("body")?.as_str()?.to_owned(),
        system: value.get("system")?.as_bool()?,
        created_at: value.get("created_at")?.as_str()?.to_owned(),
        resolved: value
            .get("resolved")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        author: match value.get("author")? {
            Value::Null => None,
            Value::Object(_) => {
                let author = value.get("author")?;
                Some((
                    author.get("username")?.as_str()?.to_owned(),
                    author
                        .get("avatar_url")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                ))
            }
            _ => return None,
        },
        position: match value.get("position")? {
            Value::Null => None,
            Value::Object(_) => position_of_value(value.get("position")?),
            _ => return None,
        },
    })
}

fn position_of_value(value: &Value) -> Option<Position> {
    let line = |range: Option<&Value>, key: &str| -> Option<u64> { range?.get(key)?.as_u64() };
    let range = value.get("line_range").filter(|value| !value.is_null());
    Some(Position {
        base_sha: value.get("base_sha")?.as_str()?.to_owned(),
        head_sha: value.get("head_sha")?.as_str()?.to_owned(),
        position_type: value
            .get("position_type")
            .and_then(Value::as_str)
            .map(str::to_owned),
        old_path: value
            .get("old_path")
            .and_then(Value::as_str)
            .map(str::to_owned),
        new_path: value
            .get("new_path")
            .and_then(Value::as_str)
            .map(str::to_owned),
        old_line: value.get("old_line").and_then(Value::as_u64),
        new_line: value.get("new_line").and_then(Value::as_u64),
        line_start: line(range.and_then(|range| range.get("start")), "new_line")
            .or_else(|| line(range.and_then(|range| range.get("start")), "old_line")),
        line_end: line(range.and_then(|range| range.get("end")), "new_line")
            .or_else(|| line(range.and_then(|range| range.get("end")), "old_line")),
    })
}

fn drafts_of(body: &Value) -> Option<Vec<Draft>> {
    let entries = body.as_array()?;
    let mut drafts = Vec::with_capacity(entries.len());
    for entry in entries {
        drafts.push(Draft {
            id: entry.get("id")?.as_u64()?,
            discussion_id: entry
                .get("discussion_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            note: entry.get("note")?.as_str()?.to_owned(),
            position: match entry.get("position")? {
                Value::Null => None,
                Value::Object(_) => {
                    let position = entry.get("position")?;
                    let base = position.get("base_sha")?.as_str()?;
                    let head = position.get("head_sha")?.as_str()?;
                    let kind = position.get("position_type")?.as_str()?;
                    if kind != "text" && kind != "file" {
                        return None;
                    }
                    let line = |range: Option<&Value>, key: &str| -> Option<u64> {
                        range?.get(key)?.as_u64()
                    };
                    let range = position.get("line_range").filter(|value| !value.is_null());
                    Some(Position {
                        base_sha: base.to_owned(),
                        head_sha: head.to_owned(),
                        position_type: Some(kind.to_owned()),
                        old_path: position
                            .get("old_path")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        new_path: position
                            .get("new_path")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        old_line: position.get("old_line").and_then(Value::as_u64),
                        new_line: position.get("new_line").and_then(Value::as_u64),
                        line_start: line(range.and_then(|range| range.get("start")), "new_line")
                            .or_else(|| {
                                line(range.and_then(|range| range.get("start")), "old_line")
                            }),
                        line_end: line(range.and_then(|range| range.get("end")), "new_line")
                            .or_else(|| line(range.and_then(|range| range.get("end")), "old_line")),
                    })
                }
                _ => return None,
            },
        });
    }
    Some(drafts)
}

fn versions_of(body: &Value) -> Option<(String, std::collections::BTreeMap<String, Option<u64>>)> {
    let entries = body.as_array()?;
    let newest = entries
        .first()?
        .get("head_commit_sha")?
        .as_str()?
        .to_owned();
    let mut versions = std::collections::BTreeMap::new();
    for entry in entries {
        let head = entry.get("head_commit_sha")?.as_str()?.to_lowercase();
        let version = if entry.get("state").and_then(Value::as_str) == Some("without_files") {
            None
        } else {
            Some(entry.get("id")?.as_u64()?)
        };
        versions.insert(head, version);
    }
    Some((newest, versions))
}

struct Placement {
    path: String,
    side: DiffSide,
    subject: ReviewSubject,
    current: Option<ForgeAnchor>,
    original: Option<ForgeAnchor>,
    diff_hunk: Option<String>,
}

async fn placement_of(
    position: &Position,
    head_sha: &str,
    version_at: &impl Fn(&str) -> Option<Option<u64>>,
    file_patch: &VersionFilePatch,
) -> Placement {
    let side = if position.new_line.is_none() && position.old_line.is_some() {
        DiffSide::Left
    } else {
        DiffSide::Right
    };
    let path = match side {
        DiffSide::Left => position
            .old_path
            .clone()
            .or_else(|| position.new_path.clone()),
        DiffSide::Right => position
            .new_path
            .clone()
            .or_else(|| position.old_path.clone()),
    }
    .unwrap_or_default();
    let anchor = if position.position_type.as_deref() == Some("text") {
        anchor_of(position, side)
    } else {
        None
    };
    let current = anchor.as_ref().and_then(|anchor| {
        position
            .head_sha
            .eq_ignore_ascii_case(head_sha)
            .then(|| ForgeAnchor {
                commit: head_sha.to_owned(),
                start_line: anchor.start_line,
                end_line: anchor.end_line,
            })
    });
    let diff_hunk = match (&anchor, &current) {
        (None, _) | (Some(_), Some(_)) => None,
        (Some(anchor), None) => {
            let patch = (file_patch)(PositionFile {
                version: version_at(&anchor.commit).flatten(),
                base_sha: position.base_sha.clone(),
                head_sha: position.head_sha.clone(),
                old_path: position.old_path.clone().unwrap_or_else(|| path.clone()),
                new_path: position.new_path.clone().unwrap_or_else(|| path.clone()),
            })
            .await;
            hunk_until(
                patch.as_deref(),
                if side == DiffSide::Right { 'R' } else { 'L' },
                i64::try_from(anchor.end_line).unwrap_or(i64::MAX),
            )
        }
    };
    Placement {
        path,
        side,
        subject: if anchor.is_some() {
            ReviewSubject::Line
        } else {
            ReviewSubject::File
        },
        current,
        original: anchor,
        diff_hunk,
    }
}

fn anchor_of(position: &Position, side: DiffSide) -> Option<ForgeAnchor> {
    let end = if side == DiffSide::Right {
        position.new_line
    } else {
        position.old_line
    }?;
    let range_start = position.line_start;
    let range_end = position.line_end;
    let start = match (range_start, range_end) {
        (Some(start), Some(range_end)) if range_end >= start => {
            end.saturating_sub(range_end - start).max(1)
        }
        _ => end,
    };
    Some(ForgeAnchor {
        commit: position.head_sha.clone(),
        start_line: start,
        end_line: end,
    })
}

fn comment_of(reference: &ChangeRequestRef, note: &Note, admin: bool) -> ForgeReviewComment {
    let repository = &reference.repository;
    ForgeReviewComment {
        id: note.id.to_string(),
        author: note
            .author
            .as_ref()
            .map(|(login, avatar)| ForgeCommentAuthor {
                login: login.clone(),
                avatar_url: avatar_url_of(&repository.host, avatar.as_deref()),
                bot: false,
            }),
        body: note.body.clone(),
        created_at: note.created_at.clone(),
        pending: false,
        url: Some(format!(
            "https://{}/{}/{}/-/merge_requests/{}#note_{}",
            repository.host, repository.owner, repository.name, reference.number, note.id
        )),
        viewer_can_edit: admin,
        viewer_can_delete: admin,
    }
}

fn now_iso() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}
