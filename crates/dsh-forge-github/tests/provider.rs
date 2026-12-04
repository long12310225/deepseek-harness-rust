//! The GitHub provider over a fake CLI runner.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{
    ChangeRequestRef, Forge, ForgeProvider, ForgeReadiness, ReadinessState, RepositoryRef,
};
use dsh_forge_github::{GhError, GhOutput, GhRunner, GitHubConfig, GitHubProvider};
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct FakeRunner {
    outputs: Mutex<VecDeque<Result<GhOutput, GhError>>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl FakeRunner {
    fn new(outputs: Vec<Result<GhOutput, GhError>>) -> Arc<Self> {
        Arc::new(Self {
            outputs: Mutex::new(outputs.into()),
            calls: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl GhRunner for FakeRunner {
    async fn run(
        &self,
        args: &[String],
        _input: Option<Vec<u8>>,
        _cancellation: &CancellationToken,
    ) -> Result<GhOutput, GhError> {
        self.calls.lock().expect("calls").push(args.to_vec());
        self.outputs
            .lock()
            .expect("outputs")
            .pop_front()
            .expect("output")
    }
}

fn build(runner: Arc<FakeRunner>) -> GitHubProvider {
    GitHubProvider::new(runner, GitHubConfig::default()).expect("provider")
}

fn output(stdout: &str, code: i32) -> GhOutput {
    GhOutput {
        exit_code: code,
        stdout: stdout.to_owned(),
        stderr: String::new(),
    }
}

fn reference() -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: "github.com".to_owned(),
            owner: "octo".to_owned(),
            name: "demo".to_owned(),
        },
        number: 7,
    }
}

#[tokio::test]
async fn reports_readiness_from_gh_auth_status() {
    let runner = FakeRunner::new(vec![Ok(output("", 0))]);
    let provider = build(Arc::clone(&runner));
    assert_eq!(
        provider
            .readiness("github.com", &CancellationToken::new())
            .await
            .expect("ready"),
        ForgeReadiness {
            state: ReadinessState::Ready,
            message: None,
            sign_in: None
        }
    );
    assert_eq!(runner.calls.lock().expect("calls")[0][0], "auth");

    let runner = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "You are not logged into any GitHub hosts. Run gh auth login".to_owned(),
    })]);
    let provider = build(runner);
    let readiness = provider
        .readiness("github.com", &CancellationToken::new())
        .await
        .expect("unauthorized");
    assert_eq!(readiness.state, ReadinessState::Unauthenticated);
    assert_eq!(
        readiness.sign_in.as_ref().expect("sign in").command,
        "gh auth login --hostname github.com"
    );

    let runner = FakeRunner::new(vec![Err(GhError::Unavailable("not installed".to_owned()))]);
    let provider = build(runner);
    let readiness = provider
        .readiness("github.com", &CancellationToken::new())
        .await
        .expect("unavailable");
    assert_eq!(readiness.state, ReadinessState::Unavailable);
    assert_eq!(
        readiness.message.as_deref(),
        Some("gh could not start: not installed")
    );

    let readiness = provider
        .readiness("ghe.example", &CancellationToken::new())
        .await
        .expect("unconfigured");
    assert_eq!(readiness.state, ReadinessState::Unavailable);
    assert_eq!(
        readiness.message.as_deref(),
        Some("forge-github: host \"ghe.example\" is not configured")
    );
}

#[test]
fn serves_urls_for_configured_hosts_only() {
    let provider = std::sync::Arc::new(build(FakeRunner::new(Vec::new())));
    assert_eq!(provider.forge(), Forge::GitHub);
    assert_eq!(provider.label(), "GitHub");
    let repository = provider
        .repository_from_remote("git@github.com:octo/demo.git")
        .expect("repository");
    assert_eq!(repository.name, "demo");
    assert!(
        provider
            .repository_from_remote("git@ghe.example:octo/demo.git")
            .is_none()
    );
    let reference = reference();
    assert_eq!(
        provider.change_request_url(&reference),
        "https://github.com/octo/demo/pull/7"
    );
    assert_eq!(
        provider.file_url(&reference, "abc", "src/a b.rs"),
        "https://github.com/octo/demo/blob/abc/src/a%20b.rs"
    );
    assert_eq!(
        provider
            .change_request_from_url("https://github.com/octo/demo/pull/7/files")
            .expect("change"),
        reference
    );
}

#[tokio::test]
async fn maps_a_brief_response() {
    let body = json!({"data": {"r0": {"p0": {
        "url": "https://github.com/octo/demo/pull/7",
        "title": "Title",
        "state": "OPEN",
        "isDraft": false,
        "mergeable": "MERGEABLE",
        "reviewDecision": null,
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}
    }}}});
    let runner = FakeRunner::new(vec![Ok(output(&body.to_string(), 0))]);
    let provider = build(runner);
    let results = provider
        .fetch_briefs(&[reference()], &CancellationToken::new())
        .await
        .expect("briefs");
    let brief = results
        .get(&dsh_forge::change_request_key(&reference()))
        .expect("brief")
        .as_ref()
        .expect("ok");
    assert_eq!(brief.state, dsh_forge::ChangeRequestState::Open);
    assert_eq!(brief.checks_rollup, dsh_forge::ChecksRollup::Success);
}

#[tokio::test]
async fn looks_up_a_head_branch() {
    let body = json!({"data": {"repository": {
        "defaultBranchRef": {"name": "main"},
        "pullRequests": {"nodes": [{"number": 7, "isCrossRepository": false}]}
    }}});
    let runner = FakeRunner::new(vec![
        Ok(output(&body.to_string(), 0)),
        Ok(output(&body.to_string(), 0)),
    ]);
    let provider = build(runner);
    let repository = reference().repository;
    assert_eq!(
        provider
            .find_by_head(&repository, "feature", &CancellationToken::new())
            .await
            .expect("head"),
        vec![reference()]
    );
    assert!(
        provider
            .find_by_head(&repository, "main", &CancellationToken::new())
            .await
            .expect("default branch")
            .is_empty()
    );
}

#[tokio::test]
async fn refuses_an_unconfigured_host_for_a_fetch() {
    let provider = std::sync::Arc::new(build(FakeRunner::new(Vec::new())));
    let mut reference = reference();
    reference.repository.host = "ghe.example".to_owned();
    assert_eq!(
        provider
            .fetch_briefs(&[reference], &CancellationToken::new())
            .await
            .expect_err("host")
            .message,
        "forge-github: host \"ghe.example\" is not configured"
    );
}

#[tokio::test]
async fn performs_github_actions() {
    let runner = FakeRunner::new(vec![Ok(output("", 0))]);
    let provider = build(Arc::clone(&runner));
    assert_eq!(
        provider
            .mark_ready(&reference(), &CancellationToken::new())
            .await
            .expect("mark ready"),
        None
    );
    assert_eq!(
        runner.calls.lock().expect("calls")[0],
        vec!["pr", "ready", "7", "--repo", "github.com/octo/demo"]
    );

    let runner = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "gh: Merge conflict (HTTP 409)".to_owned(),
    })]);
    let provider = build(runner);
    let failure = provider
        .merge(
            &reference(),
            &dsh_forge::MergeRequest {
                method: dsh_forge::MergeMethod::Squash,
                head_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            },
            &CancellationToken::new(),
        )
        .await
        .expect("merge")
        .expect("failure");
    assert_eq!(failure.code, dsh_forge::ActionFailureCode::Stale);
}

#[tokio::test]
async fn adds_a_comment_with_json_on_stdin() {
    let runner = FakeRunner::new(vec![Ok(output("{\"id\": 1, \"body\": \"Thanks\"}", 0))]);
    let provider = build(runner);
    assert_eq!(
        provider
            .add_comment(&reference(), "Thanks", &CancellationToken::new())
            .await
            .expect("comment"),
        None
    );

    let runner = FakeRunner::new(vec![Ok(output("{\"body\": \"Thanks\"}", 0))]);
    let provider = build(runner);
    let failure = provider
        .add_comment(&reference(), "Thanks", &CancellationToken::new())
        .await
        .expect("comment")
        .expect("failure");
    assert_eq!(failure.code, dsh_forge::ActionFailureCode::Unknown);
    assert_eq!(failure.message, "unexpected GitHub response to the comment");

    let runner = FakeRunner::new(vec![Ok(GhOutput {
        exit_code: 1,
        stdout: String::new(),
        stderr: "gh: Validation Failed (HTTP 422)".to_owned(),
    })]);
    let provider = build(runner);
    let failure = provider
        .add_comment(&reference(), "Thanks", &CancellationToken::new())
        .await
        .expect("comment")
        .expect("failure");
    assert_eq!(failure.code, dsh_forge::ActionFailureCode::Failed);
}

fn brief_body() -> String {
    json!({"data": {"r0": {"p0": {
        "url": "https://github.com/octo/demo/pull/7",
        "title": "Title",
        "state": "OPEN",
        "isDraft": false,
        "mergeable": "MERGEABLE",
        "reviewDecision": null,
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}
    }}}})
    .to_string()
}

fn other(host: &str, number: u64) -> ChangeRequestRef {
    let mut reference = reference();
    reference.repository.host = host.to_owned();
    reference.number = number;
    reference
}

#[tokio::test]
async fn batches_briefs_by_host_and_size() {
    let config = GitHubConfig {
        hosts: vec!["github.com".to_owned(), "ghe.example".to_owned()],
        brief_batch_size: 1,
        ..GitHubConfig::default()
    };
    let runner = FakeRunner::new(vec![
        Ok(output(&brief_body(), 0)),
        Ok(output(&brief_body(), 0)),
        Ok(output(&brief_body(), 0)),
    ]);
    let provider = GitHubProvider::new(runner.clone(), config).expect("provider");
    let refs = vec![reference(), other("github.com", 8), other("ghe.example", 9)];
    let results = provider
        .fetch_briefs(&refs, &CancellationToken::new())
        .await
        .expect("briefs");
    assert_eq!(results.len(), 3);
    assert!(results.values().all(|result| result.is_ok()));
    let calls = runner.calls.lock().expect("calls");
    assert_eq!(calls.len(), 3);
    assert!(calls[0].iter().any(|arg| arg == "github.com"));
    assert!(calls[2].iter().any(|arg| arg == "ghe.example"));
}

#[tokio::test]
async fn a_failed_brief_batch_fails_only_its_references() {
    let config = GitHubConfig {
        brief_batch_size: 1,
        ..GitHubConfig::default()
    };
    let runner = FakeRunner::new(vec![
        Ok(GhOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "gh: Not Found (HTTP 404)".to_owned(),
        }),
        Ok(output(&brief_body(), 0)),
    ]);
    let provider = GitHubProvider::new(runner, config).expect("provider");
    let first = reference();
    let second = other("github.com", 8);
    let results = provider
        .fetch_briefs(&[first.clone(), second.clone()], &CancellationToken::new())
        .await
        .expect("briefs");
    assert_eq!(
        results[&dsh_forge::change_request_key(&first)]
            .as_ref()
            .expect_err("failed")
            .code,
        "not-found"
    );
    assert!(results[&dsh_forge::change_request_key(&second)].is_ok());
}

#[test]
fn registers_with_a_forge_service() {
    let service = std::sync::Arc::new(
        dsh_forge::ForgeService::new(dsh_forge::ForgeConfig::default()).expect("service"),
    );
    let provider = std::sync::Arc::new(build(FakeRunner::new(Vec::new())));
    let registration = provider.register(&service).expect("register");
    let description = service.describe(Forge::GitHub).expect("described");
    assert_eq!(description.label, "GitHub");
    registration.dispose();
    assert!(service.describe(Forge::GitHub).is_none());
}
