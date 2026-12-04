//! The node id of a pull request that a GraphQL mutation names, read with the
//! head the write must still find.
//!
//! Ports `packages/experimental/forge-github/src/pull-request-node.ts`.

use dsh_forge::{ActionFailureCode, ChangeRequestRef, ForgeActionFailure};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commits::GraphqlReader;
use crate::{GitHubUrlError, checked_repository};

/// Node id and head of one pull request.
pub const PULL_REQUEST_NODE_QUERY: &str = r"query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id headRefOid } }
}";

/// The node lookup's outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeResult {
    /// The pull request node id.
    Id(String),
    /// The write must not proceed.
    Failure(ForgeActionFailure),
}

/// Read a pull request's node id before a write, refusing once its head is not
/// `head_sha`.
///
/// # Errors
///
/// The repository or number is not valid for inlining.
pub async fn pull_request_node(
    read: &dyn GraphqlReader,
    reference: &ChangeRequestRef,
    head_sha: Option<&str>,
    cancellation: &CancellationToken,
) -> Result<NodeResult, GitHubUrlError> {
    let repository = checked_repository(reference)?;
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        "-f".to_owned(),
        format!("query={PULL_REQUEST_NODE_QUERY}"),
        "-f".to_owned(),
        format!("owner={}", repository.owner),
        "-f".to_owned(),
        format!("name={}", repository.name),
        "-F".to_owned(),
        format!("number={}", reference.number),
    ];
    let body = match read.read(&args, cancellation).await {
        Ok(body) => body,
        Err(failure) => {
            return Ok(NodeResult::Failure(ForgeActionFailure {
                code: if failure.code == "unauthenticated" {
                    ActionFailureCode::Unauthenticated
                } else {
                    ActionFailureCode::Failed
                },
                message: failure.message,
            }));
        }
    };
    let (id, head) = match node_of(&body) {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Ok(NodeResult::Failure(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: format!("pull request {} was not found", reference.number),
            }));
        }
        Err(()) => {
            return Ok(NodeResult::Failure(ForgeActionFailure {
                code: ActionFailureCode::Failed,
                message: "unexpected GitHub response to the pull request read".to_owned(),
            }));
        }
    };
    if let Some(head_sha) = head_sha
        && !head.eq_ignore_ascii_case(head_sha)
    {
        return Ok(NodeResult::Failure(ForgeActionFailure {
            code: ActionFailureCode::Stale,
            message: format!("the pull request head moved from {head_sha} to {head}"),
        }));
    }
    Ok(NodeResult::Id(id))
}

fn node_of(body: &Value) -> Result<Option<(String, String)>, ()> {
    let data = body.get("data").ok_or(())?;
    let repository = data.get("repository").ok_or(())?;
    if repository.is_null() {
        return Ok(None);
    }
    let pull = repository.get("pullRequest").ok_or(())?;
    if pull.is_null() {
        return Ok(None);
    }
    let id = pull.get("id").and_then(Value::as_str).ok_or(())?;
    let head = pull.get("headRefOid").and_then(Value::as_str).ok_or(())?;
    Ok(Some((id.to_owned(), head.to_owned())))
}
