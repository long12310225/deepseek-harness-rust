//! Merge-request activity: latest notes through GraphQL and state changes
//! through REST, mapped to forge entries.
//!
//! Ports `packages/experimental/forge-gitlab/src/activity.ts`.

use std::sync::LazyLock;

use dsh_forge::{
    ChangeRequestActivity, ChangeRequestActivityItem, ChangeRequestActivityKind, ChangeRequestRef,
    ForgeCommentAuthor, ForgeCommit, ForgeFailure, ReviewVerdict,
};
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::api::GitLabApi;
use crate::description::{PROJECT_ID, with_upload_addresses};
use crate::{avatar_url_of, checked_project, merge_request_path};

/// Most entries one read returns, and most notes and state changes it reads.
pub const ACTIVITY_PAGE: usize = 100;

/// The latest notes of one merge request, oldest first.
pub const ACTIVITY_QUERY: &str = r"query($path: ID!, $iid: String!) {
  project(fullPath: $path) {
    id
    mergeRequest(iid: $iid) {
      userPermissions { createNote }
      notes(last: 100) {
        pageInfo { hasPreviousPage }
        nodes { system body createdAt url author { username avatarUrl bot } position { positionType } systemNoteMetadata { action } }
      }
    }
  }
}";

static MENTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@(?:[\w.][\w.-]*[\w-]|\w)").expect("mention"));
static DRAFT_MARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^marked this merge request as \*\*(draft|ready)\*\*$").expect("draft")
});
static TITLES_AS_HTML: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<code class="idiff">(.*?)</code>.*?<code class="idiff">(.*?)</code>"#)
        .expect("html titles")
});
static TITLES_AS_MARKDOWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)^changed title from \*\*(.*)\*\* to \*\*(.*)\*\*$").expect("md titles")
});
static CHANGED_WORDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\{-(.*?)-\}|\{\+(.*?)\+\}").expect("changed words"));
static LISTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<li>(.*?)</li>").expect("listed"));
static LISTED_COMMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9a-f]{7,64}) - ([^<]*)$").expect("listed commit"));
static AUTO_MERGE_ENABLED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^enabled an automatic merge\b").expect("enabled"));
static AUTO_MERGE_DISABLED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:canceled|aborted) the automatic merge\b").expect("disabled"));
static BLOCK_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</?(?:p|ul|ol|li|br|div)\b[^>]*>").expect("block tag"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("tag"));
static MARKDOWN_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\([^)]*\)").expect("link"));
static MARKDOWN_BOLD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\*\*(.+?)\*\*").expect("bold"));
static MARKDOWN_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`]*)`").expect("code"));

/// One note as the activity query selects it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityNote {
    /// Whether GitLab wrote the note.
    pub system: bool,
    /// Markdown body.
    pub body: String,
    /// ISO 8601 creation time.
    pub created_at: String,
    /// Web page.
    pub url: Option<String>,
    /// Author.
    pub author: Option<ForgeCommentAuthor>,
    /// Position type when the note is on a diff.
    pub position: Option<String>,
    /// System-note action.
    pub action: Option<String>,
}

struct StateEvent {
    state: String,
    created_at: String,
    actor: Option<ForgeCommentAuthor>,
}

/// Read the latest notes and state changes.
///
/// # Errors
///
/// A refused address, a failed read, or a malformed answer.
pub async fn read_activity(
    api: &GitLabApi,
    reference: &ChangeRequestRef,
    cancellation: &CancellationToken,
) -> Result<ChangeRequestActivity, ForgeFailure> {
    let host = &reference.repository.host;
    let path = checked_project(reference).map_err(|error| ForgeFailure {
        code: "unavailable".to_owned(),
        message: error.to_string(),
    })?;
    let data = api
        .graphql(
            host,
            ACTIVITY_QUERY,
            &serde_json::json!({"path": path, "iid": reference.number.to_string()}),
            cancellation,
        )
        .await?;
    let (project, merge) = activity_of(&data).ok_or_else(|| ForgeFailure {
        code: "unavailable".to_owned(),
        message: "unexpected GitLab response to the activity read".to_owned(),
    })?;
    let (Some(project), Some(merge)) = (project, merge) else {
        return Err(ForgeFailure {
            code: "not-found".to_owned(),
            message: format!("merge request {} was not found", reference.number),
        });
    };
    let states_body = api
        .rest(
            host,
            &format!(
                "{}/resource_state_events?per_page={ACTIVITY_PAGE}",
                merge_request_path(reference).map_err(|error| ForgeFailure {
                    code: "unavailable".to_owned(),
                    message: error.to_string(),
                })?
            ),
            cancellation,
        )
        .await?;
    let states = states_of(&states_body).ok_or_else(|| ForgeFailure {
        code: "unavailable".to_owned(),
        message: "unexpected GitLab response to the state change read".to_owned(),
    })?;
    let notes: Vec<ActivityNote> = merge.notes.iter().flatten().cloned().collect();
    let cut = merge.has_previous;
    let since = if cut {
        notes
            .first()
            .and_then(|note| timestamp(&note.created_at))
            .unwrap_or(i64::MIN)
    } else {
        i64::MIN
    };
    let mut items = note_entries(host, &project, &notes);
    items.extend(
        states
            .into_iter()
            .filter(|event| timestamp(&event.created_at).unwrap_or(i64::MIN) >= since)
            .map(|event| state_entry(host, event)),
    );
    items.sort_by_key(|item| timestamp(&item.at).unwrap_or(i64::MIN));
    let truncated = cut || items.len() > ACTIVITY_PAGE;
    if items.len() > ACTIVITY_PAGE {
        items.drain(..items.len() - ACTIVITY_PAGE);
    }
    Ok(ChangeRequestActivity {
        items,
        truncated,
        viewer_can_comment: merge.can_note,
    })
}

/// Name commits of activity entries in full where an abbreviation names one
/// listed commit.
#[must_use]
pub fn with_listed_commit_names(
    items: Vec<ChangeRequestActivityItem>,
    commits: &[ForgeCommit],
) -> Vec<ChangeRequestActivityItem> {
    items
        .into_iter()
        .map(|item| match &item.kind {
            ChangeRequestActivityKind::Commit { sha, .. } => {
                let mut matches = commits.iter().filter(|commit| commit.sha.starts_with(sha));
                match (matches.next(), matches.next()) {
                    (Some(commit), None) => ChangeRequestActivityItem {
                        kind: ChangeRequestActivityKind::Commit {
                            sha: commit.sha.clone(),
                            title: match &item.kind {
                                ChangeRequestActivityKind::Commit { title, .. } => title.clone(),
                                _ => String::new(),
                            },
                        },
                        ..item
                    },
                    _ => item,
                }
            }
            _ => item,
        })
        .collect()
}

/// Map notes to activity entries, grouping diff comments by author.
#[must_use]
pub fn note_entries(
    host: &str,
    project: &str,
    notes: &[ActivityNote],
) -> Vec<ChangeRequestActivityItem> {
    let mut items = Vec::new();
    let mut run: Option<(ActivityNote, u64)> = None;
    for note in notes {
        let diff_comment = note.position.is_some() && !note.system;
        if diff_comment
            && run.as_ref().is_some_and(|(first, _)| {
                first.author.as_ref().map(|author| &author.login)
                    == note.author.as_ref().map(|author| &author.login)
            })
        {
            if let Some((_, comments)) = run.as_mut() {
                *comments += 1;
            }
            continue;
        }
        if let Some((first, comments)) = run.take() {
            items.push(diff_review(host, &first, comments));
        }
        run = diff_comment.then(|| (note.clone(), 1));
        if note.position.is_some() {
            continue;
        }
        let origin = origin_of(host, note);
        if note.system {
            items.extend(system_entries(origin, note));
        } else {
            items.push(ChangeRequestActivityItem {
                kind: ChangeRequestActivityKind::Comment {
                    body: with_upload_addresses(&note.body, host, project),
                    url: note.url.clone(),
                },
                ..origin
            });
        }
    }
    if let Some((first, comments)) = run {
        items.push(diff_review(host, &first, comments));
    }
    items
}

fn diff_review(host: &str, first: &ActivityNote, comments: u64) -> ChangeRequestActivityItem {
    ChangeRequestActivityItem {
        kind: ChangeRequestActivityKind::Review {
            verdict: ReviewVerdict::Commented,
            body: String::new(),
            comments,
            url: first.url.clone(),
        },
        ..origin_of(host, first)
    }
}

fn origin_of(host: &str, note: &ActivityNote) -> ChangeRequestActivityItem {
    ChangeRequestActivityItem {
        at: note.created_at.clone(),
        actor: note.author.as_ref().map(|author| ForgeCommentAuthor {
            login: author.login.clone(),
            avatar_url: avatar_url_of(host, author.avatar_url.as_deref()),
            bot: author.bot,
        }),
        kind: ChangeRequestActivityKind::Other {
            text: String::new(),
        },
    }
}

fn system_entries(
    origin: ChangeRequestActivityItem,
    note: &ActivityNote,
) -> Vec<ChangeRequestActivityItem> {
    let review = |verdict: ReviewVerdict| {
        vec![ChangeRequestActivityItem {
            kind: ChangeRequestActivityKind::Review {
                verdict,
                body: String::new(),
                comments: 0,
                url: note.url.clone(),
            },
            ..origin.clone()
        }]
    };
    match note.action.as_deref() {
        Some("approved") => review(ReviewVerdict::Approved),
        Some("requested_changes") => review(ReviewVerdict::ChangesRequested),
        Some("reviewed") => review(ReviewVerdict::Commented),
        Some("reviewer") => review_requests(origin, &note.body),
        Some("title") => vec![title_entry(origin, &note.body)],
        Some("commit") => commit_entries(origin, &note.body),
        Some("merge") => vec![auto_merge_entry(origin, &note.body)],
        _ => vec![other(origin, &note.body)],
    }
}

fn other(origin: ChangeRequestActivityItem, markup: &str) -> ChangeRequestActivityItem {
    ChangeRequestActivityItem {
        kind: ChangeRequestActivityKind::Other {
            text: plain_text(markup),
        },
        ..origin
    }
}

fn review_requests(
    origin: ChangeRequestActivityItem,
    body: &str,
) -> Vec<ChangeRequestActivityItem> {
    let removed = body.find("removed review request for");
    let asked = removed.map_or(body, |index| &body[..index]);
    let mut items: Vec<ChangeRequestActivityItem> = MENTION
        .find_iter(asked)
        .map(|mention| ChangeRequestActivityItem {
            kind: ChangeRequestActivityKind::ReviewRequested {
                reviewer: Some(mention.as_str().trim_start_matches('@').to_owned()),
            },
            ..origin.clone()
        })
        .collect();
    if let Some(index) = removed {
        items.push(other(origin.clone(), &body[index..]));
    }
    if items.is_empty() {
        vec![other(origin, body)]
    } else {
        items
    }
}

fn title_entry(origin: ChangeRequestActivityItem, body: &str) -> ChangeRequestActivityItem {
    if let Some(mark) = DRAFT_MARK.captures(body) {
        return ChangeRequestActivityItem {
            kind: if mark.get(1).map(|part| part.as_str()) == Some("draft") {
                ChangeRequestActivityKind::ConvertedToDraft
            } else {
                ChangeRequestActivityKind::ReadyForReview
            },
            ..origin
        };
    }
    if let Some(html) = TITLES_AS_HTML.captures(body) {
        return ChangeRequestActivityItem {
            kind: ChangeRequestActivityKind::Renamed {
                from: unescaped(&TAG.replace_all(html.get(1).map_or("", |part| part.as_str()), "")),
                to: unescaped(&TAG.replace_all(html.get(2).map_or("", |part| part.as_str()), "")),
            },
            ..origin
        };
    }
    let Some(markdown) = TITLES_AS_MARKDOWN.captures(body) else {
        return other(origin, body);
    };
    ChangeRequestActivityItem {
        kind: ChangeRequestActivityKind::Renamed {
            from: CHANGED_WORDS
                .replace_all(markdown.get(1).map_or("", |part| part.as_str()), "$1$2")
                .into_owned(),
            to: CHANGED_WORDS
                .replace_all(markdown.get(2).map_or("", |part| part.as_str()), "$1$2")
                .into_owned(),
        },
        ..origin
    }
}

fn commit_entries(origin: ChangeRequestActivityItem, body: &str) -> Vec<ChangeRequestActivityItem> {
    let mut items = Vec::new();
    for listed in LISTED.captures_iter(body) {
        let item = listed.get(1).map_or("", |part| part.as_str());
        let Some(commit) = LISTED_COMMIT.captures(item) else {
            items.push(other(origin.clone(), item));
            continue;
        };
        items.push(ChangeRequestActivityItem {
            kind: ChangeRequestActivityKind::Commit {
                sha: commit.get(1).map_or("", |part| part.as_str()).to_owned(),
                title: unescaped(commit.get(2).map_or("", |part| part.as_str())),
            },
            ..origin.clone()
        });
    }
    if items.is_empty() {
        vec![other(origin, body)]
    } else {
        items
    }
}

fn auto_merge_entry(origin: ChangeRequestActivityItem, body: &str) -> ChangeRequestActivityItem {
    if AUTO_MERGE_ENABLED.is_match(body) {
        ChangeRequestActivityItem {
            kind: ChangeRequestActivityKind::AutoMergeEnabled,
            ..origin
        }
    } else if AUTO_MERGE_DISABLED.is_match(body) {
        ChangeRequestActivityItem {
            kind: ChangeRequestActivityKind::AutoMergeDisabled,
            ..origin
        }
    } else {
        other(origin, body)
    }
}

fn plain_text(markup: &str) -> String {
    let text = BLOCK_TAG.replace_all(markup, " ");
    let text = TAG.replace_all(&text, "");
    let text = MARKDOWN_LINK.replace_all(&text, "$1");
    let text = MARKDOWN_BOLD.replace_all(&text, "$1");
    let text = MARKDOWN_CODE.replace_all(&text, "$1");
    unescaped(&text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn unescaped(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn state_entry(host: &str, event: StateEvent) -> ChangeRequestActivityItem {
    let kind = match event.state.as_str() {
        "merged" => ChangeRequestActivityKind::Merged,
        "closed" => ChangeRequestActivityKind::Closed,
        "reopened" => ChangeRequestActivityKind::Reopened,
        other => ChangeRequestActivityKind::Other {
            text: other.to_owned(),
        },
    };
    ChangeRequestActivityItem {
        at: event.created_at,
        actor: event.actor.map(|actor| ForgeCommentAuthor {
            login: actor.login,
            avatar_url: avatar_url_of(host, actor.avatar_url.as_deref()),
            bot: false,
        }),
        kind,
    }
}

struct Merge {
    can_note: bool,
    has_previous: bool,
    notes: Vec<Option<ActivityNote>>,
}

fn activity_of(data: &Value) -> Option<(Option<String>, Option<Merge>)> {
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
    let can_note = merge.get("userPermissions")?.get("createNote")?.as_bool()?;
    let notes = merge.get("notes")?;
    let has_previous = notes.get("pageInfo")?.get("hasPreviousPage")?.as_bool()?;
    let nodes = notes.get("nodes")?.as_array()?;
    let mut parsed = Vec::with_capacity(nodes.len());
    for node in nodes {
        if node.is_null() {
            parsed.push(None);
            continue;
        }
        parsed.push(Some(ActivityNote {
            system: node.get("system")?.as_bool()?,
            body: node.get("body")?.as_str()?.to_owned(),
            created_at: node.get("createdAt")?.as_str()?.to_owned(),
            url: match node.get("url")? {
                Value::Null => None,
                Value::String(url) => Some(url.clone()),
                _ => return None,
            },
            author: match node.get("author")? {
                Value::Null => None,
                Value::Object(_) => {
                    let author = node.get("author")?;
                    Some(ForgeCommentAuthor {
                        login: author.get("username")?.as_str()?.to_owned(),
                        avatar_url: match author.get("avatarUrl")? {
                            Value::Null => None,
                            Value::String(url) => Some(url.clone()),
                            _ => return None,
                        },
                        bot: author.get("bot")?.as_bool()?,
                    })
                }
                _ => return None,
            },
            position: match node.get("position")? {
                Value::Null => None,
                Value::Object(_) => node
                    .get("position")?
                    .get("positionType")?
                    .as_str()
                    .map(str::to_owned),
                _ => return None,
            },
            action: match node.get("systemNoteMetadata")? {
                Value::Null => None,
                Value::Object(_) => match node.get("systemNoteMetadata")?.get("action")? {
                    Value::Null => None,
                    Value::String(action) => Some(action.clone()),
                    _ => return None,
                },
                _ => return None,
            },
        }));
    }
    Some((
        Some(id),
        Some(Merge {
            can_note,
            has_previous,
            notes: parsed,
        }),
    ))
}

fn states_of(body: &Value) -> Option<Vec<StateEvent>> {
    let entries = body.as_array()?;
    let mut states = Vec::with_capacity(entries.len());
    for entry in entries {
        states.push(StateEvent {
            state: entry.get("state")?.as_str()?.to_owned(),
            created_at: entry.get("created_at")?.as_str()?.to_owned(),
            actor: match entry.get("user")? {
                Value::Null => None,
                Value::Object(_) => {
                    let user = entry.get("user")?;
                    Some(ForgeCommentAuthor {
                        login: user.get("username")?.as_str()?.to_owned(),
                        avatar_url: match user.get("avatar_url")? {
                            Value::Null => None,
                            Value::String(url) => Some(url.clone()),
                            _ => return None,
                        },
                        bot: false,
                    })
                }
                _ => return None,
            },
        });
    }
    Some(states)
}

/// Parse an ISO 8601 time to epoch milliseconds for ordering.
fn timestamp(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<i64> {
        std::str::from_utf8(bytes.get(from..to)?).ok()?.parse().ok()
    };
    let year = number(0, 4)?;
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    let days = days_from_civil(year, month as u32, day as u32);
    let mut seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    let mut index = 19;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
    }
    if bytes.get(index) == Some(&b'Z') {
        return Some(seconds * 1_000);
    }
    if matches!(bytes.get(index), Some(b'+') | Some(b'-')) {
        let sign = if bytes[index] == b'-' { -1 } else { 1 };
        let offset_hour = number(index + 1, index + 3)?;
        let offset_minute = number(index + 4, index + 6)?;
        seconds -= sign * (offset_hour * 3_600 + offset_minute * 60);
    }
    Some(seconds * 1_000)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
