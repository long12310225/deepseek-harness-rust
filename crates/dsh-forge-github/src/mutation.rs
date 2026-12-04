//! GitHub GraphQL mutations sent once through `gh`, with the document and
//! variables as JSON on standard input.
//!
//! Ports `packages/experimental/forge-github/src/mutation.ts`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::gh::{GhError, GhOutput};

/// HTTP statuses that mean GitHub refused the request, as `gh api` names them.
pub static REFUSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(HTTP (?:400|401|403|404|409|422)\)").expect("refused"));

/// GraphQL error types that mean GitHub refused a mutation before applying it.
pub const REFUSALS: [&str; 5] = [
    "FORBIDDEN",
    "INSUFFICIENT_SCOPES",
    "NOT_FOUND",
    "RATE_LIMITED",
    "UNPROCESSABLE",
];

/// One mutation and the payload field that holds its result.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphqlMutation {
    /// GraphQL document with one mutation field.
    pub query: String,
    /// Name of the mutation field.
    pub field: String,
    /// Variables of the document.
    pub variables: BTreeMap<String, Value>,
}

/// A mutation's result.
#[derive(Clone, Debug, PartialEq)]
pub enum MutationResult {
    /// GitHub applied the mutation; the payload of its field.
    Applied(Value),
    /// GitHub refused it or `gh` could not start, so nothing changed.
    Failed(String),
    /// The mutation may have been applied and must be checked on GitHub.
    Unknown(String),
}

/// Runs one `gh` invocation with stdin.
#[async_trait]
pub trait GhRunner: Send + Sync {
    /// Run `gh`.
    ///
    /// # Errors
    ///
    /// The invocation did not reach an exit code.
    async fn run(
        &self,
        args: &[String],
        input: Option<Vec<u8>>,
        cancellation: &CancellationToken,
    ) -> Result<GhOutput, GhError>;
}

/// Send one mutation with its query and variables as JSON on stdin. The
/// mutation is never retried.
pub async fn send_mutation(
    gh: &dyn GhRunner,
    host: &str,
    mutation: &GraphqlMutation,
    cancellation: &CancellationToken,
) -> MutationResult {
    let args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        host.to_owned(),
        "--input".to_owned(),
        "-".to_owned(),
    ];
    let input = serde_json::json!({
        "query": mutation.query,
        "variables": mutation.variables,
    })
    .to_string();
    let output = match gh.run(&args, Some(input.into_bytes()), cancellation).await {
        Ok(output) => output,
        Err(error) => {
            return match error {
                GhError::Unavailable(message) => MutationResult::Failed(message),
                other => MutationResult::Unknown(other.to_string()),
            };
        }
    };
    let body = serde_json::from_str::<Value>(&output.stdout).ok();
    if let Some(value) = body
        .as_ref()
        .and_then(|body| body.get("data"))
        .and_then(|data| data.get(&mutation.field))
        && !value.is_null()
    {
        return MutationResult::Applied(value.clone());
    }
    if let Some(errors) = body
        .as_ref()
        .and_then(|body| body.get("errors"))
        .and_then(Value::as_array)
        .filter(|errors| !errors.is_empty())
    {
        let refused = errors.iter().all(|error| {
            error
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| REFUSALS.contains(&kind))
        });
        let message = errors
            .iter()
            .filter_map(|error| error.get("message").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("; ");
        return if refused {
            MutationResult::Failed(message)
        } else {
            MutationResult::Unknown(message)
        };
    }
    if output.exit_code != 0 {
        let stderr = output.stderr.trim();
        let stdout = output.stdout.trim();
        let message = if !stderr.is_empty() {
            stderr.to_owned()
        } else if !stdout.is_empty() {
            stdout.to_owned()
        } else {
            format!("gh exited with {}", output.exit_code)
        };
        return if REFUSED.is_match(&output.stderr) {
            MutationResult::Failed(message)
        } else {
            MutationResult::Unknown(message)
        };
    }
    MutationResult::Unknown(format!("unexpected GitHub response to {}", mutation.field))
}
