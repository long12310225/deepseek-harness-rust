//! Reads GitHub's patch between two commits through the REST compare endpoint.
//!
//! Ports `packages/experimental/forge-github/src/compare.ts`.

use async_trait::async_trait;
use dsh_forge::{ForgeFailure, RepositoryRef};
use tokio_util::sync::CancellationToken;

use crate::is_commit;

/// `gh` option that prints a response containing terminal escape sequences;
/// `gh` 2.97 added it.
pub const ALLOW_ESCAPES: &str = "--allow-escape-sequences";
/// What a `gh` older than 2.97 reports for [`ALLOW_ESCAPES`] before sending any
/// request.
pub const UNKNOWN_ALLOW_ESCAPES: &str = "unknown flag: --allow-escape-sequences";

/// Runs one reading `gh` command and maps a refusal to a failure.
#[async_trait]
pub trait GhTextReader: Send + Sync {
    /// Run `gh` with the provider's output limit.
    ///
    /// # Errors
    ///
    /// The read's coded failure.
    async fn read(
        &self,
        args: &[String],
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure>;
}

/// Why a comparison was not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ComparisonError {
    /// One end is not a full commit object name.
    #[error("forge-github: invalid commit \"{0}\"")]
    InvalidCommit(String),
    /// GitHub did not provide the patch.
    #[error("{0}")]
    Failure(String),
}

/// Read the unified patch from the merge base of `base` and `head` to `head`,
/// as GitHub computes the diff of a pull request with that base and head.
///
/// The patch keeps terminal escape sequences: `gh` 2.97+ refuses without
/// `--allow-escape-sequences`, while an older `gh` rejects that option and
/// prints them unchanged, so an `unknown flag` rejection alone repeats the read
/// without it.
///
/// # Errors
///
/// A non-commit `base` or `head`, or GitHub's coded refusal.
pub async fn read_comparison(
    read: &dyn GhTextReader,
    repository: &RepositoryRef,
    base: &str,
    head: &str,
    cancellation: &CancellationToken,
) -> Result<String, ComparisonError> {
    for commit in [base, head] {
        if !is_commit(commit) {
            return Err(ComparisonError::InvalidCommit(commit.to_owned()));
        }
    }
    let request = vec![
        "-H".to_owned(),
        "Accept: application/vnd.github.diff".to_owned(),
        format!(
            "repos/{}/{}/compare/{base}...{head}",
            repository.owner, repository.name
        ),
    ];
    let mut args = vec![
        "api".to_owned(),
        "--hostname".to_owned(),
        repository.host.clone(),
        ALLOW_ESCAPES.to_owned(),
    ];
    args.extend(request.iter().cloned());
    match read.read(&args, cancellation).await {
        Ok(patch) => Ok(patch),
        Err(failure) if failure.message.starts_with(UNKNOWN_ALLOW_ESCAPES) => {
            let mut args = vec![
                "api".to_owned(),
                "--hostname".to_owned(),
                repository.host.clone(),
            ];
            args.extend(request);
            read.read(&args, cancellation)
                .await
                .map_err(|failure| ComparisonError::Failure(failure.message))
        }
        Err(failure) => Err(ComparisonError::Failure(failure.message)),
    }
}
