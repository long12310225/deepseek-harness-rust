//! Reading a GitHub comparison patch through the CLI.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{Forge, ForgeFailure, RepositoryRef};
use dsh_forge_github::{ComparisonError, GhTextReader, UNKNOWN_ALLOW_ESCAPES, read_comparison};
use tokio_util::sync::CancellationToken;

struct FakeReader {
    calls: Mutex<Vec<Vec<String>>>,
    responses: Mutex<VecDeque<Result<String, ForgeFailure>>>,
}

impl FakeReader {
    fn new(responses: Vec<Result<String, ForgeFailure>>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.into()),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("calls").clone()
    }
}

#[async_trait]
impl GhTextReader for FakeReader {
    async fn read(
        &self,
        args: &[String],
        _cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        self.calls.lock().expect("calls").push(args.to_vec());
        self.responses
            .lock()
            .expect("responses")
            .pop_front()
            .expect("response")
    }
}

fn repository() -> RepositoryRef {
    RepositoryRef {
        forge: Forge::GitHub,
        host: "ghe.example".to_owned(),
        owner: "octo".to_owned(),
        name: "demo".to_owned(),
    }
}

const BASE: &str = "0123456789abcdef0123456789abcdef01234567";
const HEAD: &str = "89abcdef0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn reads_the_patch_with_escape_sequences_allowed() {
    let reader = FakeReader::new(vec![Ok("diff --git a/x b/x\n".to_owned())]);
    let patch = read_comparison(
        &reader,
        &repository(),
        BASE,
        HEAD,
        &CancellationToken::new(),
    )
    .await
    .expect("patch");
    assert_eq!(patch, "diff --git a/x b/x\n");
    assert_eq!(
        reader.calls(),
        vec![vec![
            "api".to_owned(),
            "--hostname".to_owned(),
            "ghe.example".to_owned(),
            "--allow-escape-sequences".to_owned(),
            "-H".to_owned(),
            "Accept: application/vnd.github.diff".to_owned(),
            format!("repos/octo/demo/compare/{BASE}...{HEAD}"),
        ]]
    );
}

#[tokio::test]
async fn retries_without_the_option_a_gh_before_2_97_rejects() {
    let reader = FakeReader::new(vec![
        Err(ForgeFailure {
            code: "failed".to_owned(),
            message: UNKNOWN_ALLOW_ESCAPES.to_owned(),
        }),
        Ok("patch".to_owned()),
    ]);
    let patch = read_comparison(
        &reader,
        &repository(),
        BASE,
        HEAD,
        &CancellationToken::new(),
    )
    .await
    .expect("patch");
    assert_eq!(patch, "patch");
    let calls = reader.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].contains(&"--allow-escape-sequences".to_owned()));
    assert!(!calls[1].contains(&"--allow-escape-sequences".to_owned()));
    assert_eq!(calls[1][0], "api");
}

#[tokio::test]
async fn propagates_other_failures_and_refuses_non_commits() {
    let reader = FakeReader::new(vec![Err(ForgeFailure {
        code: "unavailable".to_owned(),
        message: "rate limited".to_owned(),
    })]);
    assert_eq!(
        read_comparison(
            &reader,
            &repository(),
            BASE,
            HEAD,
            &CancellationToken::new()
        )
        .await,
        Err(ComparisonError::Failure("rate limited".to_owned()))
    );
    assert_eq!(
        read_comparison(
            &reader,
            &repository(),
            "abc",
            HEAD,
            &CancellationToken::new()
        )
        .await,
        Err(ComparisonError::InvalidCommit("abc".to_owned()))
    );
    assert_eq!(
        read_comparison(
            &reader,
            &repository(),
            BASE,
            "xyz",
            &CancellationToken::new()
        )
        .await,
        Err(ComparisonError::InvalidCommit("xyz".to_owned()))
    );
}

#[test]
fn the_unknown_flag_text_matches_gh() {
    assert_eq!(
        UNKNOWN_ALLOW_ESCAPES,
        "unknown flag: --allow-escape-sequences"
    );
}
