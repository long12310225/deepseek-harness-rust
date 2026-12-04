//! GitHub review writes with commit checks and explicit uncertain outcomes.
//!
//! Ports `packages/experimental/forge-github/src/review.ts`.

use std::sync::LazyLock;

use dsh_forge::{
    ChangeRequestRef, DiffSide, ForgeLineComment, ForgeReviewEvent, ForgeReviewRequest,
    ForgeReviewRequestKind, ForgeReviewResult, ReviewWriteFailureCode,
};
use regex::Regex;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::gh::GhError;
use crate::mutation::GhRunner;
use crate::{GitHubUrlError, checked_repository};

static REFUSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(HTTP (?:400|401|403|404|409|422)\)").expect("refused"));

/// Why a review submission did not run.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReviewSubmitError {
    /// The repository or number is not valid for inlining.
    #[error("{0}")]
    InvalidRepository(#[from] GitHubUrlError),
    /// The caller cancelled before the write started.
    #[error("review submission cancelled")]
    Cancelled,
}

/// Send one review mutation using JSON on stdin, never shell or argument
/// interpolation. The write is never retried.
///
/// # Errors
///
/// A refused address, or the caller's cancellation before the write starts.
pub async fn submit_github_review(
    gh: &dyn GhRunner,
    reference: &ChangeRequestRef,
    request: &ForgeReviewRequest,
    cancellation: &CancellationToken,
) -> Result<ForgeReviewResult, ReviewSubmitError> {
    let repository = checked_repository(reference)?;
    let endpoint = format!(
        "repos/{}/{}/pulls/{}",
        repository.owner, repository.name, reference.number
    );
    let preflight = vec![
        "api".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        endpoint.clone(),
    ];
    let mut writing = false;
    let result = async {
        let read = gh
            .run(&preflight, None, cancellation)
            .await
            .map_err(|error| (false, error))?;
        if read.exit_code != 0 {
            return Ok(failed(&read, false));
        }
        let current = pull_of(&read.stdout).ok_or_else(|| {
            (
                false,
                GhError::Failed {
                    command: "api".to_owned(),
                    message: "unexpected GitHub response to the pull request read".to_owned(),
                },
            )
        })?;
        if current.0 != request.head_sha {
            return Ok(ForgeReviewResult {
                ok: false,
                url: None,
                code: Some(ReviewWriteFailureCode::Stale),
                message: Some("The pull request head has changed".to_owned()),
            });
        }
        if current.1 != "open" {
            return Ok(ForgeReviewResult {
                ok: false,
                url: None,
                code: Some(ReviewWriteFailureCode::Failed),
                message: Some("The pull request is not open".to_owned()),
            });
        }
        if cancellation.is_cancelled() {
            return Err((false, GhError::Cancelled));
        }
        let body = match &request.kind {
            ForgeReviewRequestKind::Comment { comment } => {
                let mut body = inline(comment);
                if let Value::Object(object) = &mut body {
                    object.insert("commit_id".to_owned(), json!(request.head_sha));
                }
                body
            }
            ForgeReviewRequestKind::Review {
                event,
                body,
                comments,
            } => json!({
                "commit_id": request.head_sha,
                "event": event_name(*event),
                "body": body,
                "comments": comments.iter().map(inline).collect::<Vec<_>>(),
            }),
        };
        let path = if matches!(request.kind, ForgeReviewRequestKind::Comment { .. }) {
            "comments"
        } else {
            "reviews"
        };
        let args = vec![
            "api".to_owned(),
            "--hostname".to_owned(),
            repository.host.clone(),
            "--method".to_owned(),
            "POST".to_owned(),
            format!("{endpoint}/{path}"),
            "--input".to_owned(),
            "-".to_owned(),
        ];
        writing = true;
        let output = gh
            .run(&args, Some(body.to_string().into_bytes()), cancellation)
            .await
            .map_err(|error| (true, error))?;
        if output.exit_code != 0 {
            return Ok(failed(&output, true));
        }
        let Some(url) = receipt_of(&output.stdout) else {
            return Ok(unknown(
                writing,
                "unexpected GitHub response to the review write".to_owned(),
            ));
        };
        let Ok(parsed) = Url::parse(&url) else {
            return Ok(unknown(
                writing,
                "GitHub returned an invalid review URL".to_owned(),
            ));
        };
        if parsed.scheme() != "https" || parsed.host_str() != Some(repository.host.as_str()) {
            return Ok(unknown(
                writing,
                "GitHub returned an invalid review URL".to_owned(),
            ));
        }
        Ok(ForgeReviewResult {
            ok: true,
            url: Some(url),
            code: None,
            message: None,
        })
    };
    match result.await {
        Ok(result) => Ok(result),
        Err((false, GhError::Cancelled)) => Err(ReviewSubmitError::Cancelled),
        Err((true, GhError::Cancelled)) => Ok(unknown(true, "gh invocation cancelled".to_owned())),
        Err((writing, error)) => {
            if matches!(error, GhError::Cancelled) && !writing {
                return Err(ReviewSubmitError::Cancelled);
            }
            Ok(unknown(writing, error.to_string()))
        }
    }
}

fn inline(comment: &ForgeLineComment) -> Value {
    let side = if comment.side == DiffSide::Left {
        "LEFT"
    } else {
        "RIGHT"
    };
    let mut body = json!({
        "path": comment.path,
        "side": side,
        "line": comment.end_line,
        "body": comment.body,
    });
    if comment.start_line != comment.end_line
        && let Value::Object(object) = &mut body
    {
        object.insert("start_line".to_owned(), json!(comment.start_line));
        object.insert("start_side".to_owned(), json!(side));
    }
    body
}

fn event_name(event: ForgeReviewEvent) -> &'static str {
    match event {
        ForgeReviewEvent::Comment => "COMMENT",
        ForgeReviewEvent::Approve => "APPROVE",
        ForgeReviewEvent::RequestChanges => "REQUEST_CHANGES",
    }
}

fn failed(output: &crate::gh::GhOutput, write: bool) -> ForgeReviewResult {
    let known = REFUSED.is_match(&output.stderr);
    let message = first(&output.stderr)
        .or_else(|| first(&output.stdout))
        .unwrap_or_else(|| "GitHub request failed".to_owned());
    ForgeReviewResult {
        ok: false,
        url: None,
        code: Some(if write && !known {
            ReviewWriteFailureCode::Unknown
        } else {
            ReviewWriteFailureCode::Failed
        }),
        message: Some(message),
    }
}

fn unknown(write: bool, message: String) -> ForgeReviewResult {
    ForgeReviewResult {
        ok: false,
        url: None,
        code: Some(if write {
            ReviewWriteFailureCode::Unknown
        } else {
            ReviewWriteFailureCode::Failed
        }),
        message: Some(message),
    }
}

fn first(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn pull_of(text: &str) -> Option<(String, String)> {
    let body: Value = serde_json::from_str(text).ok()?;
    let head = body.get("head")?.get("sha")?.as_str()?.to_owned();
    let state = body.get("state")?.as_str()?.to_owned();
    Some((head, state))
}

fn receipt_of(text: &str) -> Option<String> {
    let body: Value = serde_json::from_str(text).ok()?;
    body.get("html_url")?.as_str().map(str::to_owned)
}
