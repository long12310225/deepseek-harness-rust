//! GitLab writes to merge-request discussions, draft notes, and reviews.
//!
//! Ports `packages/experimental/forge-gitlab/src/writes.ts`.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use dsh_forge::{
    ActionFailureCode, ChangeRequestRef, ForgeActionFailure, ForgeLineComment, ForgeReviewEvent,
    ForgeReviewRequest, ForgeReviewRequestKind, ForgeReviewResult, ForgeReviewWrite,
    ForgeReviewWriteKind, ForgeReviewWriteResult, ReviewWriteFailureCode,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::{GitLabApi, WriteResult};
use crate::diff::{DiffVersion, newest_version};
use crate::merge_request_path;
use crate::position::{VersionFile, text_position};
use crate::review::{DRAFT_REVIEW, discussion_of, note_of};

/// Reads the changed files of one diff version by either path.
pub type VersionFiles = Arc<
    dyn Fn(u64) -> Pin<Box<dyn Future<Output = Option<BTreeMap<String, VersionFile>>> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
struct Refusal {
    code: ReviewWriteFailureCode,
    message: String,
}

fn refusal(failure: ForgeActionFailure) -> Refusal {
    Refusal {
        code: if failure.code == ActionFailureCode::Unauthenticated {
            ReviewWriteFailureCode::Failed
        } else {
            match failure.code {
                ActionFailureCode::Unauthenticated => ReviewWriteFailureCode::Failed,
                ActionFailureCode::Stale => ReviewWriteFailureCode::Stale,
                ActionFailureCode::Failed => ReviewWriteFailureCode::Failed,
                ActionFailureCode::Unknown => ReviewWriteFailureCode::Unknown,
            }
        },
        message: failure.message,
    }
}

fn write_failure(refusal: Refusal) -> ForgeReviewWriteResult {
    ForgeReviewWriteResult {
        ok: false,
        code: Some(refusal.code),
        message: Some(refusal.message),
    }
}

fn submit_failure(refusal: Refusal) -> ForgeReviewResult {
    ForgeReviewResult {
        ok: false,
        url: None,
        code: Some(refusal.code),
        message: Some(refusal.message),
    }
}

fn done(written: WriteResult) -> ForgeReviewWriteResult {
    match written {
        WriteResult::Accepted(_) => ForgeReviewWriteResult {
            ok: true,
            code: None,
            message: None,
        },
        WriteResult::Refused { failure, .. } => write_failure(refusal(failure)),
    }
}

struct Writer<'a> {
    api: &'a GitLabApi,
    reference: &'a ChangeRequestRef,
    files: &'a VersionFiles,
    cancellation: &'a CancellationToken,
}

impl Writer<'_> {
    async fn version(&self, head_sha: &str) -> Result<DiffVersion, Refusal> {
        newest_version(self.api, self.reference, head_sha, self.cancellation)
            .await
            .map_err(|failure| Refusal {
                code: if failure.code == "stale" {
                    ReviewWriteFailureCode::Stale
                } else {
                    ReviewWriteFailureCode::Failed
                },
                message: failure.message,
            })
    }

    async fn send(&self, method: &str, path: &str, body: Option<&Value>) -> WriteResult {
        let Ok(base) = merge_request_path(self.reference) else {
            return WriteResult::Refused {
                status: None,
                body: None,
                failure: ForgeActionFailure {
                    code: ActionFailureCode::Failed,
                    message: "invalid merge request".to_owned(),
                },
            };
        };
        let mut args = vec!["-X".to_owned(), method.to_owned(), format!("{base}{path}")];
        let input = body.map(Value::to_string);
        if body.is_some() {
            args.extend([
                "--input".to_owned(),
                "-".to_owned(),
                "-H".to_owned(),
                "Content-Type: application/json".to_owned(),
            ]);
        }
        self.api
            .write(
                &self.reference.repository.host,
                &args,
                self.cancellation,
                input,
            )
            .await
    }

    async fn drafts(&self) -> Result<Vec<u64>, Refusal> {
        let Ok(path) = merge_request_path(self.reference) else {
            return Err(Refusal {
                code: ReviewWriteFailureCode::Failed,
                message: "invalid merge request".to_owned(),
            });
        };
        let body = self
            .api
            .rest(
                &self.reference.repository.host,
                &format!("{path}/draft_notes"),
                self.cancellation,
            )
            .await
            .map_err(|failure| Refusal {
                code: ReviewWriteFailureCode::Failed,
                message: failure.message,
            })?;
        let Some(entries) = body.as_array() else {
            return Err(Refusal {
                code: ReviewWriteFailureCode::Failed,
                message: "unexpected GitLab response to the draft note read".to_owned(),
            });
        };
        let mut ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let Some(id) = entry.get("id").and_then(Value::as_u64) else {
                return Err(Refusal {
                    code: ReviewWriteFailureCode::Failed,
                    message: "unexpected GitLab response to the draft note read".to_owned(),
                });
            };
            ids.push(id);
        }
        Ok(ids)
    }

    async fn position(
        &self,
        version: &DiffVersion,
        comment: &ForgeLineComment,
    ) -> Result<Value, Refusal> {
        let files = (self.files)(version.id).await.ok_or_else(|| Refusal {
            code: ReviewWriteFailureCode::Failed,
            message: "GitLab did not list the changed files of the merge request".to_owned(),
        })?;
        let Some(file) = files.get(&comment.path) else {
            return Err(Refusal {
                code: ReviewWriteFailureCode::Failed,
                message: format!(
                    "merge request {} does not change lines {}-{} of {} on that side",
                    self.reference.number, comment.start_line, comment.end_line, comment.path
                ),
            });
        };
        text_position(
            &crate::position::PositionVersion {
                base: version.base_commit_sha.clone(),
                start: version.start_commit_sha.clone(),
                head: version.head_commit_sha.clone(),
            },
            file,
            comment,
        )
        .ok_or_else(|| Refusal {
            code: ReviewWriteFailureCode::Failed,
            message: format!(
                "merge request {} does not change lines {}-{} of {} on that side",
                self.reference.number, comment.start_line, comment.end_line, comment.path
            ),
        })
    }

    async fn approve(&self, head_sha: &str) -> Option<Refusal> {
        let Ok(path) = merge_request_path(self.reference) else {
            return Some(Refusal {
                code: ReviewWriteFailureCode::Failed,
                message: "invalid merge request".to_owned(),
            });
        };
        let read = self
            .api
            .rest(
                &self.reference.repository.host,
                &format!("{path}/approvals"),
                self.cancellation,
            )
            .await;
        let approved = match read {
            Ok(body) => body.get("user_has_approved").and_then(Value::as_bool),
            Err(failure) => {
                return Some(Refusal {
                    code: ReviewWriteFailureCode::Failed,
                    message: failure.message,
                });
            }
        };
        let Some(approved) = approved else {
            return Some(Refusal {
                code: ReviewWriteFailureCode::Failed,
                message: "unexpected GitLab response to the approval read".to_owned(),
            });
        };
        if approved {
            return None;
        }
        match self
            .send("POST", "/approve", Some(&json!({"sha": head_sha})))
            .await
        {
            WriteResult::Accepted(_) => None,
            WriteResult::Refused {
                status: Some(409),
                failure,
                ..
            } => Some(Refusal {
                code: ReviewWriteFailureCode::Stale,
                message: failure.message,
            }),
            WriteResult::Refused { failure, .. } => Some(refusal(failure)),
        }
    }

    async fn discard(&self, ids: &[u64]) -> Vec<u64> {
        let mut left = Vec::new();
        for id in ids {
            if !matches!(
                self.send("DELETE", &format!("/draft_notes/{id}"), None)
                    .await,
                WriteResult::Accepted(_)
            ) {
                left.push(*id);
            }
        }
        left
    }

    async fn roll_back(&self, failure: Refusal, ids: &[u64]) -> Refusal {
        let left = self.discard(ids).await;
        if left.is_empty() {
            return failure;
        }
        Refusal {
            code: ReviewWriteFailureCode::Unknown,
            message: format!(
                "{}; {} pending {} of yours may remain on merge request {}, so check its pending comments before you submit again",
                failure.message,
                left.len(),
                if left.len() == 1 {
                    "comment"
                } else {
                    "comments"
                },
                self.reference.number
            ),
        }
    }
}

/// Write to the discussions or draft notes of a merge request.
pub async fn write_gitlab_review(
    api: &GitLabApi,
    files: &VersionFiles,
    reference: &ChangeRequestRef,
    write: &ForgeReviewWrite,
    cancellation: &CancellationToken,
) -> ForgeReviewWriteResult {
    let writer = Writer {
        api,
        reference,
        files,
        cancellation,
    };
    let unknown = || Refusal {
        code: ReviewWriteFailureCode::Failed,
        message: format!(
            "merge request {} has no discussion or note with that id",
            reference.number
        ),
    };
    let version = match writer.version(&write.head_sha).await {
        Ok(version) => version,
        Err(refusal) => return write_failure(refusal),
    };
    match &write.kind {
        ForgeReviewWriteKind::Reply {
            thread,
            body,
            pending,
        } => {
            let Some(discussion) = discussion_of(thread) else {
                return write_failure(unknown());
            };
            if *pending {
                done(
                    writer
                        .send(
                            "POST",
                            "/draft_notes",
                            Some(&json!({
                                "note": body,
                                "in_reply_to_discussion_id": discussion
                            })),
                        )
                        .await,
                )
            } else {
                done(
                    writer
                        .send(
                            "POST",
                            &format!("/discussions/{discussion}/notes"),
                            Some(&json!({"body": body})),
                        )
                        .await,
                )
            }
        }
        ForgeReviewWriteKind::Resolve { thread, resolved } => {
            let Some(discussion) = discussion_of(thread) else {
                return write_failure(unknown());
            };
            done(
                writer
                    .send(
                        "PUT",
                        &format!("/discussions/{discussion}"),
                        Some(&json!({"resolved": resolved})),
                    )
                    .await,
            )
        }
        ForgeReviewWriteKind::EditComment { comment, body } => {
            let Some((draft, id)) = note_of(comment) else {
                return write_failure(unknown());
            };
            let path = if draft {
                format!("/draft_notes/{id}")
            } else {
                format!("/notes/{id}")
            };
            let body = if draft {
                json!({"note": body})
            } else {
                json!({"body": body})
            };
            done(writer.send("PUT", &path, Some(&body)).await)
        }
        ForgeReviewWriteKind::DeleteComment { comment } => {
            let Some((draft, id)) = note_of(comment) else {
                return write_failure(unknown());
            };
            let path = if draft {
                format!("/draft_notes/{id}")
            } else {
                format!("/notes/{id}")
            };
            done(writer.send("DELETE", &path, None).await)
        }
        ForgeReviewWriteKind::AddPending { comment } => {
            let placed = match writer.position(&version, comment).await {
                Ok(placed) => placed,
                Err(refusal) => return write_failure(refusal),
            };
            done(
                writer
                    .send(
                        "POST",
                        "/draft_notes",
                        Some(&json!({"note": comment.body, "position": placed})),
                    )
                    .await,
            )
        }
        ForgeReviewWriteKind::SubmitPending {
            review,
            event,
            body,
        } => {
            let _drafts = match pending_drafts(&writer, review).await {
                Ok(drafts) => drafts,
                Err(refusal) => return write_failure(refusal),
            };
            if *event == ForgeReviewEvent::Approve
                && let Some(refused) = writer.approve(&write.head_sha).await
            {
                return write_failure(refused);
            }
            done(publish(&writer, *event, body).await)
        }
        ForgeReviewWriteKind::DiscardPending { review } => {
            let drafts = match pending_drafts(&writer, review).await {
                Ok(drafts) => drafts,
                Err(refusal) => return write_failure(refusal),
            };
            for (index, id) in drafts.iter().enumerate() {
                if !matches!(
                    writer
                        .send("DELETE", &format!("/draft_notes/{id}"), None)
                        .await,
                    WriteResult::Accepted(_)
                ) {
                    let failure = Refusal {
                        code: ReviewWriteFailureCode::Failed,
                        message: "GitLab did not delete a pending comment".to_owned(),
                    };
                    return if index == 0 {
                        write_failure(failure)
                    } else {
                        write_failure(Refusal {
                            message: format!(
                                "GitLab deleted {index} of {} pending comments: {}",
                                drafts.len(),
                                failure.message
                            ),
                            ..failure
                        })
                    };
                }
            }
            ForgeReviewWriteResult {
                ok: true,
                code: None,
                message: None,
            }
        }
    }
}

async fn pending_drafts(writer: &Writer<'_>, review: &str) -> Result<Vec<u64>, Refusal> {
    let drafts = if review == DRAFT_REVIEW {
        writer.drafts().await?
    } else {
        Vec::new()
    };
    if drafts.is_empty() {
        return Err(Refusal {
            code: ReviewWriteFailureCode::Failed,
            message: format!(
                "the pending review {review} is no longer the signed-in user's pending review"
            ),
        });
    }
    Ok(drafts)
}

fn reviewer_state(event: ForgeReviewEvent) -> Option<&'static str> {
    match event {
        ForgeReviewEvent::Comment => Some("reviewed"),
        ForgeReviewEvent::RequestChanges => Some("requested_changes"),
        ForgeReviewEvent::Approve => None,
    }
}

async fn publish(writer: &Writer<'_>, event: ForgeReviewEvent, body: &str) -> WriteResult {
    let mut payload = serde_json::Map::new();
    if !body.trim().is_empty() {
        payload.insert("note".to_owned(), json!(body));
    }
    if let Some(state) = reviewer_state(event) {
        payload.insert("reviewer_state".to_owned(), json!(state));
    }
    writer
        .send(
            "POST",
            "/draft_notes/bulk_publish",
            Some(&Value::Object(payload)),
        )
        .await
}

/// Publish one comment or complete review.
pub async fn submit_gitlab_review(
    api: &GitLabApi,
    files: &VersionFiles,
    reference: &ChangeRequestRef,
    request: &ForgeReviewRequest,
    cancellation: &CancellationToken,
) -> ForgeReviewResult {
    let writer = Writer {
        api,
        reference,
        files,
        cancellation,
    };
    let url = format!(
        "https://{}/{}/{}/-/merge_requests/{}",
        reference.repository.host,
        reference.repository.owner,
        reference.repository.name,
        reference.number
    );
    let version = match writer.version(&request.head_sha).await {
        Ok(version) => version,
        Err(refusal) => return submit_failure(refusal),
    };
    match &request.kind {
        ForgeReviewRequestKind::Comment { comment } => {
            let placed = match writer.position(&version, comment).await {
                Ok(placed) => placed,
                Err(refusal) => return submit_failure(refusal),
            };
            let started = writer
                .send(
                    "POST",
                    "/discussions",
                    Some(&json!({"body": comment.body, "position": placed})),
                )
                .await;
            match started {
                WriteResult::Refused { failure, .. } => submit_failure(refusal(failure)),
                WriteResult::Accepted(body) => {
                    let note = body
                        .get("notes")
                        .and_then(Value::as_array)
                        .and_then(|notes| notes.first())
                        .and_then(|note| note.get("id"))
                        .and_then(Value::as_u64);
                    ForgeReviewResult {
                        ok: true,
                        url: Some(
                            note.map_or_else(|| url.clone(), |id| format!("{url}#note_{id}")),
                        ),
                        code: None,
                        message: None,
                    }
                }
            }
        }
        ForgeReviewRequestKind::Review {
            event,
            body,
            comments,
        } => {
            let existing = match writer.drafts().await {
                Ok(drafts) => drafts,
                Err(refusal) => return submit_failure(refusal),
            };
            if !existing.is_empty() {
                return submit_failure(Refusal {
                    code: ReviewWriteFailureCode::Failed,
                    message:
                        "GitLab holds pending comments of yours on this merge request; submit or discard them first"
                            .to_owned(),
                });
            }
            if *event == ForgeReviewEvent::Comment && comments.is_empty() && body.trim().is_empty()
            {
                return submit_failure(Refusal {
                    code: ReviewWriteFailureCode::Failed,
                    message: "A review without a decision needs a comment or a summary".to_owned(),
                });
            }
            let mut positions = Vec::with_capacity(comments.len());
            for comment in comments {
                match writer.position(&version, comment).await {
                    Ok(placed) => positions.push(placed),
                    Err(refusal) => return submit_failure(refusal),
                }
            }
            let mut written = Vec::new();
            for (index, comment) in comments.iter().enumerate() {
                let draft = writer
                    .send(
                        "POST",
                        "/draft_notes",
                        Some(&json!({"note": comment.body, "position": positions[index]})),
                    )
                    .await;
                let id = match draft {
                    WriteResult::Accepted(body) => body.get("id").and_then(Value::as_u64),
                    WriteResult::Refused { failure, .. } => {
                        return submit_failure(writer.roll_back(refusal(failure), &written).await);
                    }
                };
                let Some(id) = id else {
                    return submit_failure(
                        writer
                            .roll_back(
                                Refusal {
                                    code: ReviewWriteFailureCode::Unknown,
                                    message: "unexpected GitLab response to a draft note"
                                        .to_owned(),
                                },
                                &written,
                            )
                            .await,
                    );
                };
                written.push(id);
            }
            if *event == ForgeReviewEvent::Approve
                && let Some(refused) = writer.approve(&request.head_sha).await
            {
                return submit_failure(writer.roll_back(refused, &written).await);
            }
            let published = publish(&writer, *event, body).await;
            match published {
                WriteResult::Accepted(_) => ForgeReviewResult {
                    ok: true,
                    url: Some(url),
                    code: None,
                    message: None,
                },
                WriteResult::Refused { failure, .. } => {
                    let refused = refusal(failure);
                    if refused.code == ReviewWriteFailureCode::Unknown {
                        return submit_failure(refused);
                    }
                    let drafts = writer.drafts().await;
                    match drafts {
                        Ok(drafts) if written.iter().all(|id| drafts.contains(id)) => {
                            submit_failure(writer.roll_back(refused, &written).await)
                        }
                        _ => submit_failure(Refusal {
                            code: ReviewWriteFailureCode::Unknown,
                            message: format!(
                                "{}; GitLab may have published the comments of this review, so check the merge request before you submit again",
                                refused.message
                            ),
                        }),
                    }
                }
            }
        }
    }
}
