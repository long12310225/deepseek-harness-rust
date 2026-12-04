//! The GitHub provider over the `gh` CLI.
//!
//! Ports the wiring of `packages/experimental/forge-github/src/provider.ts`:
//! host admission, readiness, URL methods, batched snapshots and briefs,
//! head-branch lookup, diffs, and commit listing.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use dsh_forge::{
    ActionFailureCode, AutoMergeRequest, BranchUpdateRequest, ChangeRequestActivity,
    ChangeRequestBrief, ChangeRequestDescription, ChangeRequestNoun, ChangeRequestRef,
    ChangeRequestSnapshot, Forge, ForgeAction, ForgeActionFailure, ForgeCommitList, ForgeError,
    ForgeFailure, ForgeProvider, ForgeReadiness, ForgeRegistration, ForgeRerunRequest,
    ForgeReviewData, ForgeReviewRequest, ForgeReviewResult, ForgeReviewWrite,
    ForgeReviewWriteResult, ForgeReviewerCandidate, ForgeReviewersRequest, ForgeService,
    ForgeSignIn, ForgeViewedFiles, ForgeViewedRequest, ForgeViewerFilter, ForgeViewerList,
    ForgeViewerQuery, MergeMethod, MergeRequest, ReadinessState, RepositoryRef,
    ReviewWriteFailureCode,
};
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::activity::read_activity;
use crate::checks::{CHECKS_QUERY, CheckPage, CheckPageError, map_check_page_response};
use crate::commits::{GraphqlReader, list_commits};
use crate::compare::{GhTextReader, read_comparison};
use crate::config::{GitHubConfig, GitHubConfigError};
use crate::description::read_description;
use crate::gh::{GhError, GhOutput};
use crate::head::{
    HEAD_QUERY, PULL_REQUEST_COMMITS_QUERY, map_head_response, map_pull_request_commits_response,
};
use crate::mutation::GhRunner;
use crate::mutation::{GraphqlMutation, MutationResult, send_mutation};
use crate::overview::{
    git_hub_reviewer_candidates, request_github_reviews, set_github_auto_merge,
    update_github_branch,
};
use crate::queries::{
    CheckPages, ThreadCountPage, ThreadPages, brief_query, map_brief_response,
    map_snapshot_response_with_pages, snapshot_query,
};
use crate::review::submit_github_review;
use crate::review_writes::write_github_review;
use crate::threads::{REVIEW_THREADS_QUERY, ReviewLimits, ReviewReadError, read_review_threads};
use crate::viewed::{GraphqlWriter, ViewedReadError, read_viewed, write_viewed};
use crate::{GitHubUrls, is_commit};

static AUTHENTICATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)authentication|HTTP 401|gh auth login|could not read username").expect("auth")
});
static RATE_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)rate limit|secondary rate").expect("rate"));
static TOO_LARGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)too large|payload too large|maximum size").expect("large"));
static STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(HTTP (\d{3})\)").expect("status"));

fn message_of(output: &GhOutput) -> String {
    let stderr = output.stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_owned();
    }
    let stdout = output.stdout.trim();
    if !stdout.is_empty() {
        return stdout.to_owned();
    }
    format!("gh exited with {}", output.exit_code)
}

fn status_of(output: &GhOutput) -> Option<&str> {
    STATUS
        .captures(&output.stderr)
        .and_then(|captures| captures.get(1))
        .map(|digits| digits.as_str())
}

/// Map a failed or malformed `gh` run to a coded failure.
fn read_failure(error: GhError) -> ForgeFailure {
    match error {
        GhError::Unavailable(message) => failure("unavailable", message),
        GhError::Timeout { .. } | GhError::Cancelled => failure("unavailable", error.to_string()),
        GhError::OutputLimit { .. } => failure("too-large", error.to_string()),
        GhError::Failed { .. } => failure("unavailable", error.to_string()),
    }
}

fn failure(code: &str, message: impl Into<String>) -> ForgeFailure {
    ForgeFailure {
        code: code.to_owned(),
        message: message.into(),
    }
}

fn output_failure(output: &GhOutput) -> ForgeFailure {
    let message = message_of(output);
    if AUTHENTICATION.is_match(&output.stderr) {
        return failure("unauthenticated", message);
    }
    if status_of(output) == Some("406")
        || TOO_LARGE.is_match(&output.stderr)
        || TOO_LARGE.is_match(&output.stdout)
    {
        return failure("too-large", message);
    }
    if status_of(output) == Some("429") || RATE_LIMIT.is_match(&message) {
        return failure("rate-limited", message);
    }
    if status_of(output) == Some("404")
        || output
            .stderr
            .to_ascii_lowercase()
            .contains("could not resolve to a pullrequest")
    {
        return failure("not-found", message);
    }
    failure("unavailable", message)
}

/// A GraphQL reader and writer over the `gh` runner.
pub struct GitHubGraphql {
    gh: Arc<dyn GhRunner>,
}

impl GitHubGraphql {
    /// Build the transport over one runner.
    #[must_use]
    pub fn new(gh: Arc<dyn GhRunner>) -> Self {
        Self { gh }
    }

    async fn run(
        &self,
        args: &[String],
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        match self.gh.run(args, None, cancellation).await {
            Err(error) => Err(read_failure(error)),
            Ok(output) if output.exit_code == 0 => Ok(output.stdout),
            Ok(output) => Err(output_failure(&output)),
        }
    }
}

#[async_trait]
impl GraphqlReader for GitHubGraphql {
    async fn read(
        &self,
        args: &[String],
        cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure> {
        let stdout = self.run(args, cancellation).await?;
        let body: Value = serde_json::from_str(&stdout)
            .map_err(|_| failure("unavailable", "unexpected GitHub response"))?;
        if body.get("data").is_none() && body.get("errors").is_none() {
            return Err(failure("unavailable", "unexpected GitHub response"));
        }
        let errors = body.get("errors").and_then(Value::as_array);
        if let Some(errors) = errors.filter(|errors| !errors.is_empty()) {
            let error = &errors[0];
            let code = match error.get("type").and_then(Value::as_str) {
                Some("NOT_FOUND") => "not-found",
                Some("RATE_LIMITED") => "rate-limited",
                _ => "unavailable",
            };
            return Err(failure(
                code,
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ));
        }
        Ok(body)
    }
}

#[async_trait]
impl GraphqlWriter for GitHubGraphql {
    async fn write(
        &self,
        host: &str,
        mutation: &GraphqlMutation,
        cancellation: &CancellationToken,
    ) -> MutationResult {
        send_mutation(self.gh.as_ref(), host, mutation, cancellation).await
    }
}

#[async_trait]
impl GhTextReader for GitHubGraphql {
    async fn read(
        &self,
        args: &[String],
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        self.run(args, cancellation).await
    }
}

/// Continuation pages over the provider's GraphQL transport.
struct ProviderPages {
    graphql: Arc<GitHubGraphql>,
}

#[async_trait]
impl ThreadPages for ProviderPages {
    async fn threads(
        &self,
        id: &str,
        cursor: &str,
        first: u64,
        cancellation: &CancellationToken,
    ) -> Result<ThreadCountPage, ForgeFailure> {
        let args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={REVIEW_THREADS_QUERY}"),
            "-f".to_owned(),
            format!("id={id}"),
            "-f".to_owned(),
            format!("cursor={cursor}"),
            "-F".to_owned(),
            format!("first={first}"),
        ];
        let body = GraphqlReader::read(self.graphql.as_ref(), &args, cancellation).await?;
        thread_count_page(&body).ok_or_else(|| {
            failure(
                "unavailable",
                "unexpected GitHub response to the review thread read",
            )
        })
    }
}

fn thread_count_page(body: &Value) -> Option<ThreadCountPage> {
    let node = body
        .get("data")?
        .get("node")
        .filter(|node| !node.is_null())?;
    let threads = node.get("reviewThreads")?;
    let nodes = threads.get("nodes")?.as_array()?;
    let unresolved = nodes
        .iter()
        .filter(|thread| thread.get("isResolved").and_then(Value::as_bool) != Some(true))
        .count() as u64;
    let page = threads.get("pageInfo")?;
    let truncated = page.get("hasNextPage")?.as_bool()?;
    let end_cursor = match page.get("endCursor")? {
        Value::Null => None,
        Value::String(cursor) => Some(cursor.clone()),
        _ => return None,
    };
    Some(ThreadCountPage {
        nodes: nodes.len() as u64,
        unresolved,
        truncated,
        end_cursor,
    })
}

#[async_trait]
impl CheckPages for ProviderPages {
    async fn checks(
        &self,
        id: &str,
        cursor: &str,
        cancellation: &CancellationToken,
    ) -> Result<CheckPage, ForgeFailure> {
        let args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={CHECKS_QUERY}"),
            "-f".to_owned(),
            format!("id={id}"),
            "-f".to_owned(),
            format!("cursor={cursor}"),
        ];
        let body = GraphqlReader::read(self.graphql.as_ref(), &args, cancellation).await?;
        map_check_page_response(&body).map_err(|CheckPageError::Failure(failure)| failure)
    }
}

/// The GitHub provider.
pub struct GitHubProvider {
    hosts: Vec<String>,
    urls: GitHubUrls,
    config: GitHubConfig,
    graphql: Arc<GitHubGraphql>,
    gh: Arc<dyn GhRunner>,
}

impl std::fmt::Debug for GitHubProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GitHubProvider")
            .field("hosts", &self.hosts)
            .finish_non_exhaustive()
    }
}

impl GitHubProvider {
    /// Build the provider over one `gh` runner.
    ///
    /// # Errors
    ///
    /// The configuration is invalid.
    pub fn new(gh: Arc<dyn GhRunner>, config: GitHubConfig) -> Result<Self, GitHubConfigError> {
        config.validate()?;
        let mut hosts: Vec<String> = Vec::new();
        for host in &config.hosts {
            let host = host.to_ascii_lowercase();
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        let urls = GitHubUrls::new(hosts.clone());
        Ok(Self {
            hosts,
            urls,
            config,
            graphql: Arc::new(GitHubGraphql::new(Arc::clone(&gh))),
            gh,
        })
    }

    fn host_failure(&self, host: &str) -> Option<ForgeFailure> {
        (!self
            .hosts
            .iter()
            .any(|served| served == &host.to_ascii_lowercase()))
        .then(|| {
            failure(
                "unavailable",
                format!("forge-github: host \"{host}\" is not configured"),
            )
        })
    }

    async fn act(
        &self,
        args: Vec<String>,
        cancellation: &CancellationToken,
    ) -> Option<ForgeActionFailure> {
        match self.gh.run(&args, None, cancellation).await {
            Err(GhError::Unavailable(message)) => {
                Some(action_failure(ActionFailureCode::Failed, message))
            }
            Err(error) => Some(action_failure(
                ActionFailureCode::Unknown,
                error.to_string(),
            )),
            Ok(output) if output.exit_code == 0 => None,
            Ok(output) => {
                let message = message_of(&output);
                if status_of(&output) == Some("409") {
                    return Some(action_failure(ActionFailureCode::Stale, message));
                }
                if AUTHENTICATION.is_match(&output.stderr) {
                    return Some(action_failure(ActionFailureCode::Unauthenticated, message));
                }
                Some(action_failure(ActionFailureCode::Failed, message))
            }
        }
    }

    /// Register the provider with a forge service.
    ///
    /// # Errors
    ///
    /// A duplicate family or a host another family already serves.
    pub fn register(
        self: &Arc<Self>,
        service: &Arc<ForgeService>,
    ) -> Result<ForgeRegistration, ForgeError> {
        let provider: Arc<dyn ForgeProvider> = self.clone();
        service.register(provider)
    }

    fn limits(&self) -> ReviewLimits {
        ReviewLimits {
            max_review_threads: self.config.max_review_threads,
            max_output_bytes: usize::try_from(self.config.max_output_bytes).unwrap_or(usize::MAX),
        }
    }
}

fn batches(references: &[ChangeRequestRef], size: usize) -> Vec<(&str, Vec<&ChangeRequestRef>)> {
    let size = size.max(1);
    let mut hosts: Vec<&str> = Vec::new();
    let mut grouped: Vec<Vec<&ChangeRequestRef>> = Vec::new();
    for reference in references {
        let host = reference.repository.host.as_str();
        match hosts.iter().position(|known| *known == host) {
            Some(index) => grouped[index].push(reference),
            None => {
                hosts.push(host);
                grouped.push(vec![reference]);
            }
        }
    }
    let mut batches = Vec::new();
    for (host, group) in hosts.into_iter().zip(grouped) {
        for chunk in group.chunks(size) {
            batches.push((host, chunk.to_vec()));
        }
    }
    batches
}

fn action_failure(code: ActionFailureCode, message: impl Into<String>) -> ForgeActionFailure {
    ForgeActionFailure {
        code,
        message: message.into(),
    }
}

fn merge_method(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Squash => "squash",
        MergeMethod::Merge => "merge",
        MergeMethod::Rebase => "rebase",
    }
}

#[async_trait]
impl ForgeProvider for GitHubProvider {
    fn forge(&self) -> Forge {
        Forge::GitHub
    }

    fn hosts(&self) -> &[String] {
        &self.hosts
    }

    fn label(&self) -> &str {
        "GitHub"
    }

    fn change_request_noun(&self) -> ChangeRequestNoun {
        ChangeRequestNoun::PullRequest
    }

    fn snapshot_batch_size(&self) -> Option<usize> {
        Some(usize::try_from(self.config.snapshot_batch_size).unwrap_or(usize::MAX))
    }

    fn brief_batch_size(&self) -> Option<usize> {
        Some(usize::try_from(self.config.brief_batch_size).unwrap_or(usize::MAX))
    }

    fn fetches_briefs(&self) -> bool {
        true
    }

    fn viewer(&self) -> Option<dsh_forge::ForgeViewerCapability> {
        Some(dsh_forge::ForgeViewerCapability {
            hosts: self.hosts.clone(),
            filters: crate::viewer::VIEWER_FILTERS.into_iter().collect(),
            max_items: usize::try_from(self.config.max_viewer_items).unwrap_or(usize::MAX),
        })
    }

    fn repository_from_remote(&self, url: &str) -> Option<RepositoryRef> {
        self.urls.repository_from_remote(url)
    }

    fn change_request_from_url(&self, url: &str) -> Option<ChangeRequestRef> {
        self.urls.change_request_from_url(url)
    }

    fn change_request_url(&self, reference: &ChangeRequestRef) -> String {
        self.urls.change_request_url(reference)
    }

    fn file_url(&self, reference: &ChangeRequestRef, commit: &str, path: &str) -> String {
        self.urls.file_url(reference, commit, path)
    }

    async fn readiness(
        &self,
        host: &str,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeFailure> {
        if let Some(failure) = self.host_failure(host) {
            return Ok(ForgeReadiness {
                state: ReadinessState::Unavailable,
                message: Some(failure.message),
                sign_in: None,
            });
        }
        let args = vec![
            "auth".to_owned(),
            "status".to_owned(),
            "--hostname".to_owned(),
            host.to_owned(),
        ];
        match self.gh.run(&args, None, cancellation).await {
            Ok(output) if output.exit_code == 0 => Ok(ForgeReadiness {
                state: ReadinessState::Ready,
                message: None,
                sign_in: None,
            }),
            Ok(output) => Ok(ForgeReadiness {
                state: ReadinessState::Unauthenticated,
                message: Some(message_of(&output)),
                sign_in: Some(ForgeSignIn {
                    command: format!("gh auth login --hostname {host}"),
                }),
            }),
            Err(error) => Ok(ForgeReadiness {
                state: ReadinessState::Unavailable,
                message: Some(error.to_string()),
                sign_in: None,
            }),
        }
    }

    async fn find_by_head(
        &self,
        repository: &RepositoryRef,
        branch: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeFailure> {
        if let Some(failure) = self.host_failure(&repository.host) {
            return Err(failure);
        }
        let args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "--hostname".to_owned(),
            repository.host.clone(),
            "-f".to_owned(),
            format!("query={HEAD_QUERY}"),
            "-f".to_owned(),
            format!("owner={}", repository.owner),
            "-f".to_owned(),
            format!("name={}", repository.name),
            "-f".to_owned(),
            format!("branch={branch}"),
        ];
        let body = GraphqlReader::read(self.graphql.as_ref(), &args, cancellation).await?;
        map_head_response(&body, repository, branch)
            .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn fetch(
        &self,
        references: &[ChangeRequestRef],
        cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>, ForgeFailure> {
        for reference in references {
            if let Some(failure) = self.host_failure(&reference.repository.host) {
                return Err(failure);
            }
        }
        let size = usize::try_from(self.config.snapshot_batch_size).unwrap_or(usize::MAX);
        let mut built = Vec::new();
        for (host, refs) in batches(references, size) {
            let query = snapshot_query(
                &refs
                    .iter()
                    .map(|reference| (*reference).clone())
                    .collect::<Vec<_>>(),
                self.config.max_review_threads,
            )
            .map_err(|error| failure("unavailable", error.to_string()))?;
            built.push((
                host.to_owned(),
                refs.into_iter().cloned().collect::<Vec<_>>(),
                query,
            ));
        }
        let mut results = HashMap::new();
        let pages = ProviderPages {
            graphql: Arc::clone(&self.graphql),
        };
        for (host, refs, query) in built {
            let args = vec![
                "api".to_owned(),
                "graphql".to_owned(),
                "--hostname".to_owned(),
                host,
                "-f".to_owned(),
                format!("query={}", query.query.document),
            ];
            let mapped = match GraphqlReader::read(self.graphql.as_ref(), &args, cancellation).await
            {
                Ok(body) => {
                    map_snapshot_response_with_pages(
                        &body,
                        &query,
                        &pages,
                        Some(&pages),
                        cancellation,
                    )
                    .await
                }
                Err(error) => {
                    for reference in &refs {
                        results
                            .insert(dsh_forge::change_request_key(reference), Err(error.clone()));
                    }
                    continue;
                }
            };
            for reference in &refs {
                let key = dsh_forge::change_request_key(reference);
                let result = mapped
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| Err(failure("not-found", "pull request not found")));
                results.insert(key, result);
            }
        }
        Ok(results)
    }

    async fn fetch_briefs(
        &self,
        references: &[ChangeRequestRef],
        cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestBrief, ForgeFailure>>, ForgeFailure> {
        for reference in references {
            if let Some(failure) = self.host_failure(&reference.repository.host) {
                return Err(failure);
            }
        }
        let size = usize::try_from(self.config.brief_batch_size).unwrap_or(usize::MAX);
        let mut built = Vec::new();
        for (host, refs) in batches(references, size) {
            let refs: Vec<ChangeRequestRef> = refs.into_iter().cloned().collect();
            let query =
                brief_query(&refs).map_err(|error| failure("unavailable", error.to_string()))?;
            built.push((host.to_owned(), refs, query));
        }
        let mut results = HashMap::new();
        for (host, refs, query) in built {
            let args = vec![
                "api".to_owned(),
                "graphql".to_owned(),
                "--hostname".to_owned(),
                host,
                "-f".to_owned(),
                format!("query={}", query.document),
            ];
            match GraphqlReader::read(self.graphql.as_ref(), &args, cancellation).await {
                Ok(body) => {
                    let mapped = map_brief_response(&body, &query);
                    for reference in &refs {
                        let key = dsh_forge::change_request_key(reference);
                        let result = mapped
                            .get(&key)
                            .cloned()
                            .unwrap_or_else(|| Err(failure("not-found", "pull request not found")));
                        results.insert(key, result);
                    }
                }
                Err(error) => {
                    for reference in &refs {
                        results
                            .insert(dsh_forge::change_request_key(reference), Err(error.clone()));
                    }
                }
            }
        }
        Ok(results)
    }

    async fn fetch_checks(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ChangeRequestSnapshot, ForgeFailure> {
        let mut results = self
            .fetch(std::slice::from_ref(reference), cancellation)
            .await?;
        results
            .remove(&dsh_forge::change_request_key(reference))
            .unwrap_or_else(|| Err(failure("not-found", "pull request not found")))
    }

    async fn diff(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
        base: Option<&str>,
    ) -> Result<String, ForgeFailure> {
        let base = match base {
            Some(base) => base.to_owned(),
            None => {
                let args = vec![
                    "api".to_owned(),
                    "graphql".to_owned(),
                    "--hostname".to_owned(),
                    reference.repository.host.clone(),
                    "-f".to_owned(),
                    format!("query={PULL_REQUEST_COMMITS_QUERY}"),
                    "-f".to_owned(),
                    format!("owner={}", reference.repository.owner),
                    "-f".to_owned(),
                    format!("name={}", reference.repository.name),
                    "-F".to_owned(),
                    format!("number={}", reference.number),
                ];
                let body = GraphqlReader::read(self.graphql.as_ref(), &args, cancellation).await?;
                map_pull_request_commits_response(&body)
                    .ok_or_else(|| {
                        failure(
                            "unavailable",
                            "unexpected GitHub response to the commit read",
                        )
                    })?
                    .base
            }
        };
        read_comparison(
            self.graphql.as_ref(),
            &reference.repository,
            &base,
            head_sha,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    fn supports(&self, _action: ForgeAction) -> bool {
        true
    }

    async fn mark_ready(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        if let Some(failure) = self.host_failure(&reference.repository.host) {
            return Err(failure);
        }
        let args = vec![
            "pr".to_owned(),
            "ready".to_owned(),
            reference.number.to_string(),
            "--repo".to_owned(),
            format!(
                "{}/{}/{}",
                reference.repository.host, reference.repository.owner, reference.repository.name
            ),
        ];
        Ok(self.act(args, cancellation).await)
    }

    async fn merge(
        &self,
        reference: &ChangeRequestRef,
        request: &MergeRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        if let Some(failure) = self.host_failure(&reference.repository.host) {
            return Err(failure);
        }
        if !is_commit(&request.head_sha) {
            return Err(failure(
                "unavailable",
                format!("forge-github: invalid head commit \"{}\"", request.head_sha),
            ));
        }
        let args = vec![
            "api".to_owned(),
            "--hostname".to_owned(),
            reference.repository.host.clone(),
            "--method".to_owned(),
            "PUT".to_owned(),
            format!(
                "repos/{}/{}/pulls/{}/merge",
                reference.repository.owner, reference.repository.name, reference.number
            ),
            "-f".to_owned(),
            format!("merge_method={}", merge_method(request.method)),
            "-f".to_owned(),
            format!("sha={}", request.head_sha),
        ];
        Ok(self.act(args, cancellation).await)
    }

    async fn add_comment(
        &self,
        reference: &ChangeRequestRef,
        body: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        if let Some(failure) = self.host_failure(&reference.repository.host) {
            return Err(failure);
        }
        if cancellation.is_cancelled() {
            return Err(failure("unavailable", "gh invocation cancelled"));
        }
        let args = vec![
            "api".to_owned(),
            "--hostname".to_owned(),
            reference.repository.host.clone(),
            "--method".to_owned(),
            "POST".to_owned(),
            format!(
                "repos/{}/{}/issues/{}/comments",
                reference.repository.owner, reference.repository.name, reference.number
            ),
            "--input".to_owned(),
            "-".to_owned(),
        ];
        let input = serde_json::json!({"body": body}).to_string();
        match self
            .gh
            .run(&args, Some(input.into_bytes()), cancellation)
            .await
        {
            Err(GhError::Unavailable(message)) => {
                Ok(Some(action_failure(ActionFailureCode::Failed, message)))
            }
            Err(error) => Ok(Some(action_failure(
                ActionFailureCode::Unknown,
                error.to_string(),
            ))),
            Ok(output) if output.exit_code == 0 => {
                let saved = serde_json::from_str::<Value>(&output.stdout)
                    .ok()
                    .and_then(|value| value.get("id").filter(|id| !id.is_null()).cloned());
                if saved.is_some() {
                    Ok(None)
                } else {
                    Ok(Some(action_failure(
                        ActionFailureCode::Unknown,
                        "unexpected GitHub response to the comment",
                    )))
                }
            }
            Ok(output) => {
                let message = message_of(&output);
                if AUTHENTICATION.is_match(&output.stderr) {
                    return Ok(Some(action_failure(
                        ActionFailureCode::Unauthenticated,
                        message,
                    )));
                }
                if status_of(&output).is_some() {
                    Ok(Some(action_failure(ActionFailureCode::Failed, message)))
                } else {
                    Ok(Some(action_failure(ActionFailureCode::Unknown, message)))
                }
            }
        }
    }

    async fn rerun_checks(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeRerunRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        if let Some(failure) = self.host_failure(&reference.repository.host) {
            return Err(failure);
        }
        if !is_commit(&request.head_sha) {
            return Err(failure("unavailable", "invalid head commit"));
        }
        let snapshot = self.fetch_checks(reference, cancellation).await?;
        if !snapshot.head_sha.eq_ignore_ascii_case(&request.head_sha) {
            return Ok(Some(action_failure(
                ActionFailureCode::Stale,
                format!(
                    "the pull request head moved from {} to {}",
                    request.head_sha, snapshot.head_sha
                ),
            )));
        }
        let mut failed = std::collections::BTreeSet::new();
        let mut running = std::collections::BTreeSet::new();
        for check in &snapshot.checks {
            let Some(rerun) = &check.rerun else {
                continue;
            };
            match check.state {
                dsh_forge::CheckState::Failure => {
                    failed.insert(rerun.database_id);
                }
                dsh_forge::CheckState::Pending => {
                    running.insert(rerun.database_id);
                }
                _ => {}
            }
        }
        let runs: Vec<u64> = failed.difference(&running).copied().collect();
        if runs.is_empty() {
            return Ok(Some(action_failure(
                ActionFailureCode::Failed,
                if failed.is_empty() {
                    "No failed GitHub Actions job of the head commit can be rerun"
                } else {
                    "Every workflow run with a failed job is still running; rerun it once it finishes"
                },
            )));
        }
        let mut refusals = Vec::new();
        for run in runs {
            let args = vec![
                "api".to_owned(),
                "--hostname".to_owned(),
                reference.repository.host.clone(),
                "--method".to_owned(),
                "POST".to_owned(),
                format!(
                    "repos/{}/{}/actions/runs/{run}/rerun-failed-jobs",
                    reference.repository.owner, reference.repository.name
                ),
            ];
            if let Some(refused) = self.act(args, cancellation).await {
                if refused.code == ActionFailureCode::Unauthenticated {
                    return Ok(Some(refused));
                }
                refusals.push(format!("run {run}: {}", refused.message));
            }
        }
        Ok(if refusals.is_empty() {
            None
        } else {
            Some(action_failure(
                ActionFailureCode::Failed,
                format!(
                    "GitHub refused to rerun {} of {} workflow runs: {}",
                    refusals.len(),
                    failed.len(),
                    refusals.join("; ")
                ),
            ))
        })
    }

    async fn submit_review(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeReviewRequest,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReviewResult, ForgeFailure> {
        if let Some(failure) = self.host_failure(&reference.repository.host) {
            return Ok(ForgeReviewResult {
                ok: false,
                url: None,
                code: Some(ReviewWriteFailureCode::Failed),
                message: Some(failure.message),
            });
        }
        submit_github_review(self.gh.as_ref(), reference, request, cancellation)
            .await
            .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn write_review(
        &self,
        reference: &ChangeRequestRef,
        write: &ForgeReviewWrite,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReviewWriteResult, ForgeFailure> {
        if let Some(failure) = self.host_failure(&reference.repository.host) {
            return Ok(ForgeReviewWriteResult {
                ok: false,
                code: Some(ReviewWriteFailureCode::Failed),
                message: Some(failure.message),
            });
        }
        write_github_review(
            self.graphql.as_ref(),
            self.gh.as_ref(),
            reference,
            write,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn read_description(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ChangeRequestDescription, ForgeFailure> {
        read_description(self.graphql.as_ref(), reference, cancellation)
            .await
            .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn read_activity(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ChangeRequestActivity, ForgeFailure> {
        read_activity(self.graphql.as_ref(), reference, cancellation)
            .await
            .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn viewed_files(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
    ) -> Result<ForgeViewedFiles, ForgeFailure> {
        read_viewed(
            self.graphql.as_ref(),
            reference,
            head_sha,
            self.config.max_viewed_files,
            cancellation,
        )
        .await
        .map_err(|error| match error {
            ViewedReadError::Failure(message) => failure("unavailable", message),
            ViewedReadError::InvalidRepository(error) => failure("unavailable", error.to_string()),
            ViewedReadError::InvalidHead(head) => {
                failure("unavailable", format!("invalid head commit {head}"))
            }
        })
    }

    async fn set_viewed(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeViewedRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        write_viewed(
            self.graphql.as_ref(),
            self.graphql.as_ref(),
            reference,
            request,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn list_for_viewer(
        &self,
        query: &ForgeViewerQuery,
        cancellation: &CancellationToken,
    ) -> Result<ForgeViewerList, ForgeFailure> {
        if let Some(failure) = self.host_failure(&query.host) {
            return Err(failure);
        }
        if query.limit == 0 || query.limit as u64 > self.config.max_viewer_items {
            return Err(failure(
                "unavailable",
                format!(
                    "forge-github: viewer list limit must be a positive integer no greater than {}",
                    self.config.max_viewer_items
                ),
            ));
        }
        crate::viewer::read_viewer_list(self.graphql.as_ref(), query, cancellation)
            .await
            .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn count_for_viewer(
        &self,
        host: &str,
        cancellation: &CancellationToken,
    ) -> Result<std::collections::BTreeMap<ForgeViewerFilter, usize>, ForgeFailure> {
        if let Some(failure) = self.host_failure(host) {
            return Err(failure);
        }
        crate::viewer::count_viewer_lists(self.graphql.as_ref(), host, cancellation)
            .await
            .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn request_reviews(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeReviewersRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        request_github_reviews(
            self.graphql.as_ref(),
            self.graphql.as_ref(),
            reference,
            request,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn reviewer_candidates(
        &self,
        reference: &ChangeRequestRef,
        query: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ForgeReviewerCandidate>, ForgeFailure> {
        git_hub_reviewer_candidates(self.graphql.as_ref(), reference, query, cancellation)
            .await
            .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn update_branch(
        &self,
        reference: &ChangeRequestRef,
        request: &BranchUpdateRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        update_github_branch(
            self.graphql.as_ref(),
            self.graphql.as_ref(),
            reference,
            request,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn set_auto_merge(
        &self,
        reference: &ChangeRequestRef,
        request: &AutoMergeRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        set_github_auto_merge(
            self.graphql.as_ref(),
            self.graphql.as_ref(),
            reference,
            request,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn compare(
        &self,
        reference: &ChangeRequestRef,
        base: &str,
        head: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        read_comparison(
            self.graphql.as_ref(),
            &reference.repository,
            base,
            head,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    async fn merge_base(
        &self,
        reference: &ChangeRequestRef,
        base: &str,
        head: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        if !is_commit(base) || !is_commit(head) {
            return Err(failure("unavailable", "invalid commit"));
        }
        let args = vec![
            "api".to_owned(),
            "--hostname".to_owned(),
            reference.repository.host.clone(),
            "--jq".to_owned(),
            ".merge_base_commit.sha".to_owned(),
            format!(
                "repos/{}/{}/compare/{base}...{head}?page=2&per_page=1",
                reference.repository.owner, reference.repository.name
            ),
        ];
        let output = GhTextReader::read(self.graphql.as_ref(), &args, cancellation).await?;
        let commit = output.trim();
        if is_commit(commit) {
            Ok(commit.to_ascii_lowercase())
        } else {
            Err(failure(
                "unavailable",
                "unexpected GitHub response to the merge base read",
            ))
        }
    }

    async fn read_review(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReviewData, ForgeFailure> {
        if let Some(failure) = self.host_failure(&reference.repository.host) {
            return Err(failure);
        }
        if !is_commit(head_sha) {
            return Err(failure(
                "unavailable",
                format!("forge-github: invalid head commit \"{head_sha}\""),
            ));
        }
        read_review_threads(
            self.graphql.as_ref(),
            reference,
            head_sha,
            self.limits(),
            cancellation,
        )
        .await
        .map_err(|error| match error {
            ReviewReadError::Failure(failure) => failure,
            ReviewReadError::InvalidRepository(error) => failure("unavailable", error.to_string()),
        })
    }

    async fn commits(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ForgeCommitList, ForgeFailure> {
        list_commits(
            self.graphql.as_ref(),
            reference,
            self.config.max_commits,
            cancellation,
        )
        .await
        .map_err(|error| failure("unavailable", error.to_string()))
    }

    // The methods below are wired once the review, viewed, viewer, and overview
    // host methods are invoked by the service; they use the same graphql/gh
    // transport and are added with the provider registration unit.
}
