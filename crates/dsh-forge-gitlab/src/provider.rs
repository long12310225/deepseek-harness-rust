//! The GitLab provider over the `glab` CLI.
//!
//! Ports the wiring of `packages/experimental/forge-gitlab/src/provider.ts`
//! for host admission, readiness, status snapshots, head lookup, URLs, diffs,
//! commits, descriptions, activity, viewer lists, and the overview writes.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use dsh_forge::{
    AutoMergeRequest, BranchUpdateRequest, ChangeRequestActivity, ChangeRequestDescription,
    ChangeRequestNoun, ChangeRequestRef, ChangeRequestSnapshot, Forge, ForgeAction,
    ForgeActionFailure, ForgeCommitList, ForgeError, ForgeFailure, ForgeProvider, ForgeReadiness,
    ForgeRegistration, ForgeRerunRequest, ForgeReviewData, ForgeReviewRequest, ForgeReviewResult,
    ForgeReviewWrite, ForgeReviewWriteResult, ForgeReviewerCandidate, ForgeReviewersRequest,
    ForgeService, ForgeSignIn, ForgeViewerFilter, ForgeViewerList, ForgeViewerQuery,
    ReadinessState, RepositoryRef,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::activity::read_activity;
use crate::api::GitLabApi;
use crate::config::{GitLabConfig, GitLabConfigError};
use crate::description::read_description;
use crate::diff::{compare_patch, is_commit, merge_base_of, newest_version, version_patch};
use crate::glab::GlabRunner;
use crate::overview::{
    git_lab_reviewer_candidates, request_gitlab_reviews, rerun_gitlab_checks,
    set_gitlab_auto_merge, update_gitlab_branch,
};
use crate::review::{ReviewLimits, read_review_threads};
use crate::status::{
    JOB_PAGE, JOBS_QUERY, JobNode, POLL_JOBS, StatusParts, needs_merge_check, snapshot_of,
    status_query, status_viewer,
};
use crate::viewer::{
    VIEWER_FILTERS, count_viewer_lists, read_involved_list, read_viewer_list, read_viewer_name,
};
use crate::writes::{VersionFiles, submit_gitlab_review, write_gitlab_review};
use crate::{GitLabUrls, checked_project, merge_request_path};

/// Closing issues one snapshot lists.
pub const CLOSING_ISSUES: usize = 25;
/// Open merge requests a head lookup returns.
pub const HEAD_LOOKUP: u64 = 20;

/// The GitLab provider.
pub struct GitLabProvider {
    hosts: Vec<String>,
    urls: GitLabUrls,
    config: GitLabConfig,
    api: Arc<GitLabApi>,
}

impl std::fmt::Debug for GitLabProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GitLabProvider")
            .field("hosts", &self.hosts)
            .finish_non_exhaustive()
    }
}

impl GitLabProvider {
    /// Build the provider over one CLI runner.
    ///
    /// # Errors
    ///
    /// The configuration is invalid.
    pub fn new(glab: Arc<dyn GlabRunner>, config: GitLabConfig) -> Result<Self, GitLabConfigError> {
        config.validate()?;
        let mut hosts: Vec<String> = Vec::new();
        for host in &config.hosts {
            let host = host.to_ascii_lowercase();
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        let urls = GitLabUrls::new(hosts.clone());
        let api = Arc::new(GitLabApi::new(glab));
        Ok(Self {
            hosts,
            urls,
            config,
            api,
        })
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

    fn host_failure(&self, host: &str) -> Option<ForgeFailure> {
        (!self
            .hosts
            .iter()
            .any(|served| served.eq_ignore_ascii_case(host)))
        .then(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: format!("forge-gitlab: host \"{host}\" is not configured"),
        })
    }

    fn host(&self, reference: &ChangeRequestRef) -> Result<(), ForgeFailure> {
        match self.host_failure(&reference.repository.host) {
            Some(failure) => Err(failure),
            None => Ok(()),
        }
    }

    fn action_failure(
        code: dsh_forge::ActionFailureCode,
        message: impl Into<String>,
    ) -> ForgeActionFailure {
        ForgeActionFailure {
            code,
            message: message.into(),
        }
    }

    async fn status(
        &self,
        references: &[ChangeRequestRef],
        jobs: u64,
        all_jobs: bool,
        cancellation: &CancellationToken,
    ) -> HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>> {
        let mut results = HashMap::new();
        let host = references
            .first()
            .map(|reference| reference.repository.host.clone())
            .unwrap_or_default();
        let mut variables = json!({"jobs": jobs});
        for (index, reference) in references.iter().enumerate() {
            let path = match checked_project(reference) {
                Ok(path) => path,
                Err(error) => {
                    results.insert(
                        dsh_forge::change_request_key(reference),
                        Err(ForgeFailure {
                            code: "unavailable".to_owned(),
                            message: error.to_string(),
                        }),
                    );
                    continue;
                }
            };
            variables[format!("p{index}")] = json!(path);
            variables[format!("i{index}")] = json!(reference.number.to_string());
        }
        let data = match self
            .api
            .graphql(
                &host,
                &status_query(references.len()),
                &variables,
                cancellation,
            )
            .await
        {
            Ok(data) => data,
            Err(failure) => {
                for reference in references {
                    results.insert(
                        dsh_forge::change_request_key(reference),
                        Err(failure.clone()),
                    );
                }
                return results;
            }
        };
        let viewer = status_viewer(&data);
        for (index, reference) in references.iter().enumerate() {
            let key = dsh_forge::change_request_key(reference);
            let project = data
                .get(format!("m{index}"))
                .filter(|value| !value.is_null());
            let Some(project) = project else {
                results.insert(
                    key,
                    Err(ForgeFailure {
                        code: "not-found".to_owned(),
                        message: format!("merge request {} was not found", reference.number),
                    }),
                );
                continue;
            };
            let node = project.get("mergeRequest").filter(|value| !value.is_null());
            let Some(node) = node else {
                results.insert(
                    key,
                    Err(ForgeFailure {
                        code: "not-found".to_owned(),
                        message: format!("merge request {} was not found", reference.number),
                    }),
                );
                continue;
            };
            let fast_forward_only = project
                .get("mergeRequestsFfOnlyEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let first = jobs_of(node);
            let mut jobs_list = first.0;
            let mut jobs_truncated = first.1;
            let mut cursor = first.2;
            let mut bytes = serde_json::to_string(node).map_or(0, |text| text.len());
            let mut cursors = std::collections::BTreeSet::new();
            while all_jobs && jobs_truncated {
                let Some(cursor_value) = cursor.clone() else {
                    results.insert(
                        key.clone(),
                        Err(ForgeFailure {
                            code: "unavailable".to_owned(),
                            message: "GitLab job pagination did not advance".to_owned(),
                        }),
                    );
                    break;
                };
                if !cursors.insert(cursor_value.clone()) {
                    results.insert(
                        key.clone(),
                        Err(ForgeFailure {
                            code: "unavailable".to_owned(),
                            message: "GitLab job pagination did not advance".to_owned(),
                        }),
                    );
                    break;
                }
                let path = match checked_project(reference) {
                    Ok(path) => path,
                    Err(error) => {
                        results.insert(
                            key.clone(),
                            Err(ForgeFailure {
                                code: "unavailable".to_owned(),
                                message: error.to_string(),
                            }),
                        );
                        break;
                    }
                };
                let page = self
                    .api
                    .graphql(
                        &host,
                        JOBS_QUERY,
                        &json!({
                            "path": path,
                            "iid": reference.number.to_string(),
                            "cursor": cursor_value
                        }),
                        cancellation,
                    )
                    .await;
                let page = match page {
                    Ok(page) => page,
                    Err(failure) => {
                        results.insert(key.clone(), Err(failure));
                        break;
                    }
                };
                bytes += serde_json::to_string(&page).map_or(0, |text| text.len());
                if bytes > usize::try_from(self.config.max_output_bytes).unwrap_or(usize::MAX) {
                    results.insert(
                        key.clone(),
                        Err(ForgeFailure {
                            code: "too-large".to_owned(),
                            message: format!(
                                "the checks of merge request {} exceed maxOutputBytes",
                                reference.number
                            ),
                        }),
                    );
                    break;
                }
                let Some(pull) = page
                    .get("project")
                    .filter(|value| !value.is_null())
                    .and_then(|project| project.get("mergeRequest"))
                    .filter(|value| !value.is_null())
                else {
                    results.insert(
                        key.clone(),
                        Err(ForgeFailure {
                            code: "unavailable".to_owned(),
                            message: "unexpected GitLab response to the job read".to_owned(),
                        }),
                    );
                    break;
                };
                let head = pull
                    .get("diffRefs")
                    .filter(|value| !value.is_null())
                    .and_then(|diff| diff.get("headSha"))
                    .and_then(Value::as_str);
                let node_head = node
                    .get("diffRefs")
                    .filter(|value| !value.is_null())
                    .and_then(|diff| diff.get("headSha"))
                    .and_then(Value::as_str);
                if head != node_head {
                    results.insert(
                        key.clone(),
                        Err(ForgeFailure {
                            code: "unavailable".to_owned(),
                            message: "the merge request head moved while its checks were read"
                                .to_owned(),
                        }),
                    );
                    break;
                }
                let pipeline = pull.get("headPipeline").filter(|value| !value.is_null());
                let Some(listing) = pipeline.and_then(|pipeline| pipeline.get("jobs")) else {
                    results.insert(
                        key.clone(),
                        Err(ForgeFailure {
                            code: "unavailable".to_owned(),
                            message: "unexpected GitLab response to the job read".to_owned(),
                        }),
                    );
                    break;
                };
                let (next_jobs, next_truncated, next_cursor) = jobs_of_listing(listing);
                jobs_list.extend(next_jobs);
                jobs_truncated = next_truncated;
                cursor = next_cursor;
            }
            if results.contains_key(&key) {
                continue;
            }
            let (closing_issues, closing_issues_truncated) =
                self.closing_issues(reference, cancellation).await;
            if needs_merge_check(node) == Some(true)
                && let Ok(path) = merge_request_path(reference)
            {
                let _ = self.api.rest(&host, &path, cancellation).await;
            }
            let result = snapshot_of(StatusParts {
                reference,
                fast_forward_only,
                viewer: viewer.as_deref(),
                node,
                jobs: jobs_list,
                jobs_truncated,
                closing_issues,
                closing_issues_truncated,
            });
            results.insert(key, result);
        }
        results
    }

    async fn closing_issues(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> (Vec<dsh_forge::ClosingIssue>, bool) {
        let Ok(path) = merge_request_path(reference) else {
            return (Vec::new(), true);
        };
        let body = match self
            .api
            .rest(
                &reference.repository.host,
                &format!("{path}/closes_issues?per_page={}", CLOSING_ISSUES + 1),
                cancellation,
            )
            .await
        {
            Ok(body) => body,
            Err(_) => return (Vec::new(), true),
        };
        category_closing(&body)
    }

    async fn read_checks(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ChangeRequestSnapshot, ForgeFailure> {
        self.host(reference)?;
        let mut results = self
            .status(
                std::slice::from_ref(reference),
                JOB_PAGE,
                true,
                cancellation,
            )
            .await;
        results
            .remove(&dsh_forge::change_request_key(reference))
            .unwrap_or_else(|| {
                Err(ForgeFailure {
                    code: "not-found".to_owned(),
                    message: "merge request not found".to_owned(),
                })
            })
    }
}

fn category_closing(body: &Value) -> (Vec<dsh_forge::ClosingIssue>, bool) {
    match crate::status::closing_issues_of(body, CLOSING_ISSUES) {
        Some((issues, truncated)) => (issues, truncated),
        None => (Vec::new(), true),
    }
}

fn jobs_of(node: &Value) -> (Vec<JobNode>, bool, Option<String>) {
    let Some(pipeline) = node.get("headPipeline").filter(|value| !value.is_null()) else {
        return (Vec::new(), false, None);
    };
    let Some(listing) = pipeline.get("jobs").filter(|value| !value.is_null()) else {
        return (Vec::new(), false, None);
    };
    jobs_of_listing(listing)
}

fn jobs_of_listing(listing: &Value) -> (Vec<JobNode>, bool, Option<String>) {
    let nodes = listing.get("nodes").and_then(Value::as_array);
    let mut jobs = Vec::new();
    for job in nodes.into_iter().flatten() {
        let Some(job) = job_of(job) else {
            continue;
        };
        jobs.push(job);
    }
    let page = listing.get("pageInfo");
    let truncated = page
        .and_then(|page| page.get("hasNextPage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cursor = page
        .and_then(|page| page.get("endCursor"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    (jobs, truncated, cursor)
}

fn job_of(job: &Value) -> Option<JobNode> {
    Some(JobNode {
        name: job.get("name")?.as_str()?.to_owned(),
        status: job.get("status")?.as_str()?.to_owned(),
        allow_failure: job.get("allowFailure")?.as_bool()?,
        web_path: job
            .get("webPath")
            .and_then(Value::as_str)
            .map(str::to_owned),
        stage_name: job
            .get("stage")
            .filter(|value| !value.is_null())
            .and_then(|stage| stage.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        started_at: job
            .get("startedAt")
            .and_then(Value::as_str)
            .map(str::to_owned),
        finished_at: job
            .get("finishedAt")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

#[async_trait]
impl ForgeProvider for GitLabProvider {
    fn forge(&self) -> Forge {
        Forge::GitLab
    }

    fn hosts(&self) -> &[String] {
        &self.hosts
    }

    fn label(&self) -> &str {
        "GitLab"
    }

    fn change_request_noun(&self) -> ChangeRequestNoun {
        ChangeRequestNoun::MergeRequest
    }

    fn snapshot_batch_size(&self) -> Option<usize> {
        Some(usize::try_from(self.config.status_batch_size).unwrap_or(usize::MAX))
    }

    fn supports(&self, action: ForgeAction) -> bool {
        matches!(
            action,
            ForgeAction::RequestReviews
                | ForgeAction::UpdateBranch
                | ForgeAction::SetAutoMerge
                | ForgeAction::RerunChecks
                | ForgeAction::AddComment
        )
    }

    fn viewer(&self) -> Option<dsh_forge::ForgeViewerCapability> {
        Some(dsh_forge::ForgeViewerCapability {
            hosts: self.hosts.clone(),
            filters: VIEWER_FILTERS.into_iter().collect(),
            max_items: 100,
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
        match self.api.rest(host, "user", cancellation).await {
            Ok(_) => Ok(ForgeReadiness {
                state: ReadinessState::Ready,
                message: None,
                sign_in: None,
            }),
            Err(failure) if failure.code == "unauthenticated" => Ok(ForgeReadiness {
                state: ReadinessState::Unauthenticated,
                message: Some(failure.message),
                sign_in: Some(ForgeSignIn {
                    command: format!("glab auth login --hostname {host}"),
                }),
            }),
            Err(failure) => Ok(ForgeReadiness {
                state: ReadinessState::Unavailable,
                message: Some(failure.message),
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
        self.host_failure(&repository.host).map_or(Ok(()), Err)?;
        let project = encode_component(
            &checked_project(&ChangeRequestRef {
                repository: repository.clone(),
                number: 1,
            })
            .map_err(|error| ForgeFailure {
                code: "unavailable".to_owned(),
                message: error.to_string(),
            })?,
        );
        let settings = self
            .api
            .rest(
                &repository.host,
                &format!("projects/{project}"),
                cancellation,
            )
            .await;
        let listing = self
            .api
            .rest(
                &repository.host,
                &format!(
                    "projects/{project}/merge_requests?state=opened&source_branch={}&order_by=created_at&sort=desc&per_page={HEAD_LOOKUP}",
                    encode_component(branch)
                ),
                cancellation,
            )
            .await;
        let (settings, listing) = match (settings, listing) {
            (Ok(settings), Ok(listing)) => (settings, listing),
            (Err(failure), _) | (_, Err(failure)) => {
                return Err(ForgeFailure {
                    code: "unavailable".to_owned(),
                    message: format!(
                        "forge-gitlab: head branch lookup failed: {}",
                        failure.message
                    ),
                });
            }
        };
        let default = settings.get("default_branch").and_then(Value::as_str);
        if default == Some(branch) {
            return Ok(Vec::new());
        }
        let entries = listing.as_array().ok_or_else(|| ForgeFailure {
            code: "unavailable".to_owned(),
            message: "forge-gitlab: unexpected GitLab response to the head branch lookup"
                .to_owned(),
        })?;
        let mut references = Vec::new();
        for entry in entries {
            let iid = entry.get("iid").and_then(Value::as_u64);
            let source = entry.get("source_project_id").and_then(Value::as_u64);
            let target = entry.get("target_project_id").and_then(Value::as_u64);
            if let (Some(iid), Some(source), Some(target)) = (iid, source, target)
                && source == target
            {
                references.push(ChangeRequestRef {
                    repository: repository.clone(),
                    number: iid,
                });
            }
        }
        Ok(references)
    }

    async fn fetch(
        &self,
        references: &[ChangeRequestRef],
        cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>, ForgeFailure> {
        let mut results = HashMap::new();
        let mut hosts: Vec<String> = Vec::new();
        let mut grouped: Vec<Vec<&ChangeRequestRef>> = Vec::new();
        for reference in references {
            if let Some(failure) = self.host_failure(&reference.repository.host) {
                results.insert(dsh_forge::change_request_key(reference), Err(failure));
                continue;
            }
            match hosts
                .iter()
                .position(|host| *host == reference.repository.host)
            {
                Some(index) => grouped[index].push(reference),
                None => {
                    hosts.push(reference.repository.host.clone());
                    grouped.push(vec![reference]);
                }
            }
        }
        let size = usize::try_from(self.config.status_batch_size)
            .unwrap_or(usize::MAX)
            .max(1);
        let mut pending: Vec<Vec<ChangeRequestRef>> = Vec::new();
        for group in grouped {
            for chunk in group.chunks(size) {
                pending.push(chunk.iter().map(|reference| (*reference).clone()).collect());
            }
        }
        while let Some(refs) = pending.pop() {
            let mapped = self.status(&refs, POLL_JOBS, false, cancellation).await;
            let oversize = refs.len() > 1
                && !mapped.is_empty()
                && mapped
                    .values()
                    .all(|result| matches!(result, Err(failure) if failure.code == "too-large"));
            if oversize {
                let half = refs.len().div_ceil(2);
                pending.push(refs[half..].to_vec());
                pending.push(refs[..half].to_vec());
                continue;
            }
            for (key, result) in mapped {
                results.insert(key, result);
            }
        }
        Ok(results)
    }

    async fn fetch_checks(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ChangeRequestSnapshot, ForgeFailure> {
        self.read_checks(reference, cancellation).await
    }

    async fn read_description(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ChangeRequestDescription, ForgeFailure> {
        self.host(reference)?;
        read_description(&self.api, reference, cancellation).await
    }

    async fn read_activity(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ChangeRequestActivity, ForgeFailure> {
        self.host(reference)?;
        read_activity(&self.api, reference, cancellation).await
    }

    async fn list_for_viewer(
        &self,
        query: &ForgeViewerQuery,
        cancellation: &CancellationToken,
    ) -> Result<ForgeViewerList, ForgeFailure> {
        if let Some(failure) = self.host_failure(&query.host) {
            return Err(failure);
        }
        if query.filter == ForgeViewerFilter::Involved {
            let me = read_viewer_name(&self.api, &query.host, cancellation).await?;
            return read_involved_list(&self.api, query, &me, cancellation).await;
        }
        read_viewer_list(&self.api, query.filter, query, cancellation).await
    }

    async fn count_for_viewer(
        &self,
        host: &str,
        cancellation: &CancellationToken,
    ) -> Result<BTreeMap<ForgeViewerFilter, usize>, ForgeFailure> {
        if let Some(failure) = self.host_failure(host) {
            return Err(failure);
        }
        let me = read_viewer_name(&self.api, host, cancellation).await?;
        Ok(count_viewer_lists(&self.api, host, &me, cancellation)
            .await?
            .counts)
    }

    async fn diff(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
        _base: Option<&str>,
    ) -> Result<String, ForgeFailure> {
        self.host(reference)?;
        if !is_commit(head_sha) {
            return Err(ForgeFailure {
                code: "unavailable".to_owned(),
                message: format!("forge-gitlab: invalid head commit \"{head_sha}\""),
            });
        }
        let version = newest_version(&self.api, reference, head_sha, cancellation).await?;
        version_patch(&self.api, reference, &version, cancellation).await
    }

    async fn compare(
        &self,
        reference: &ChangeRequestRef,
        base: &str,
        head: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        self.host(reference)?;
        if !is_commit(base) || !is_commit(head) {
            return Err(ForgeFailure {
                code: "unavailable".to_owned(),
                message: "invalid commit".to_owned(),
            });
        }
        compare_patch(&self.api, reference, base, head, cancellation).await
    }

    async fn merge_base(
        &self,
        reference: &ChangeRequestRef,
        base: &str,
        head: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        self.host(reference)?;
        merge_base_of(&self.api, reference, base, head, cancellation).await
    }

    async fn commits(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<ForgeCommitList, ForgeFailure> {
        self.host(reference)?;
        crate::commits::read_commits(&self.api, reference, self.config.max_commits, cancellation)
            .await
    }

    async fn rerun_checks(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeRerunRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        self.host(reference)?;
        let snapshot = self.read_checks(reference, cancellation).await;
        Ok(match snapshot {
            Ok(snapshot) => {
                rerun_gitlab_checks(
                    &self.api,
                    reference,
                    request,
                    &snapshot.head_sha,
                    &snapshot.checks,
                    cancellation,
                )
                .await
            }
            Err(failure) => Some(ForgeActionFailure {
                code: if failure.code == "unauthenticated" {
                    dsh_forge::ActionFailureCode::Unauthenticated
                } else {
                    dsh_forge::ActionFailureCode::Failed
                },
                message: failure.message,
            }),
        })
    }

    async fn add_comment(
        &self,
        reference: &ChangeRequestRef,
        body: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        self.host(reference)?;
        let path = merge_request_path(reference).map_err(|error| ForgeFailure {
            code: "unavailable".to_owned(),
            message: error.to_string(),
        })?;
        match self
            .api
            .write(
                &reference.repository.host,
                &[
                    "-X".to_owned(),
                    "POST".to_owned(),
                    format!("{path}/notes"),
                    "--input".to_owned(),
                    "-".to_owned(),
                    "-H".to_owned(),
                    "Content-Type: application/json".to_owned(),
                ],
                cancellation,
                Some(json!({"body": body}).to_string()),
            )
            .await
        {
            crate::api::WriteResult::Accepted(body) => {
                if body.get("id").and_then(Value::as_u64).is_some() {
                    Ok(None)
                } else {
                    Ok(Some(ForgeActionFailure {
                        code: dsh_forge::ActionFailureCode::Unknown,
                        message: "unexpected GitLab response to the comment".to_owned(),
                    }))
                }
            }
            crate::api::WriteResult::Refused { failure, .. } => Ok(Some(failure)),
        }
    }

    async fn request_reviews(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeReviewersRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        self.host(reference)?;
        request_gitlab_reviews(&self.api, reference, request, cancellation).await
    }

    async fn reviewer_candidates(
        &self,
        reference: &ChangeRequestRef,
        query: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ForgeReviewerCandidate>, ForgeFailure> {
        self.host(reference)?;
        git_lab_reviewer_candidates(&self.api, reference, query, cancellation).await
    }

    async fn update_branch(
        &self,
        reference: &ChangeRequestRef,
        request: &BranchUpdateRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        self.host(reference)?;
        update_gitlab_branch(&self.api, reference, request, cancellation).await
    }

    async fn set_auto_merge(
        &self,
        reference: &ChangeRequestRef,
        request: &AutoMergeRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        self.host(reference)?;
        set_gitlab_auto_merge(&self.api, reference, request, cancellation).await
    }

    async fn read_review(
        &self,
        reference: &ChangeRequestRef,
        head_sha: &str,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReviewData, ForgeFailure> {
        self.host(reference)?;
        if !is_commit(head_sha) {
            return Err(ForgeFailure {
                code: "unavailable".to_owned(),
                message: format!("forge-gitlab: invalid head commit \"{head_sha}\""),
            });
        }
        let patch = version_patch_reader(&self.api, reference, cancellation);
        read_review_threads(
            &self.api,
            reference,
            head_sha,
            ReviewLimits {
                max_review_threads: usize::try_from(self.config.max_review_threads)
                    .unwrap_or(usize::MAX),
                max_output_bytes: usize::try_from(self.config.max_output_bytes)
                    .unwrap_or(usize::MAX),
                max_concurrent_requests: usize::try_from(self.config.max_concurrent_requests)
                    .unwrap_or(usize::MAX),
            },
            &patch,
            cancellation,
        )
        .await
    }

    async fn submit_review(
        &self,
        reference: &ChangeRequestRef,
        request: &ForgeReviewRequest,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReviewResult, ForgeFailure> {
        self.host(reference)?;
        let files = version_files_reader(&self.api, reference, cancellation);
        Ok(submit_gitlab_review(&self.api, &files, reference, request, cancellation).await)
    }

    async fn write_review(
        &self,
        reference: &ChangeRequestRef,
        write: &ForgeReviewWrite,
        cancellation: &CancellationToken,
    ) -> Result<ForgeReviewWriteResult, ForgeFailure> {
        self.host(reference)?;
        let files = version_files_reader(&self.api, reference, cancellation);
        Ok(write_gitlab_review(&self.api, &files, reference, write, cancellation).await)
    }

    async fn mark_ready(
        &self,
        reference: &ChangeRequestRef,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        self.host(reference)?;
        let query = "mutation($path: ID!, $iid: String!) { mergeRequestSetDraft(input: { projectPath: $path, iid: $iid, draft: false }) { errors } }";
        let path = checked_project(reference).map_err(|error| ForgeFailure {
            code: "unavailable".to_owned(),
            message: error.to_string(),
        })?;
        let written = self
            .api
            .mutate(
                &reference.repository.host,
                query,
                &json!({"path": path, "iid": reference.number.to_string()}),
                "mergeRequestSetDraft",
                cancellation,
            )
            .await;
        Ok(match written {
            crate::api::MutationOutcome::Applied(_) => None,
            crate::api::MutationOutcome::Failure(failure) => Some(failure),
        })
    }

    async fn merge(
        &self,
        reference: &ChangeRequestRef,
        request: &dsh_forge::MergeRequest,
        cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        self.host(reference)?;
        if !is_commit(&request.head_sha) {
            return Err(ForgeFailure {
                code: "unavailable".to_owned(),
                message: "invalid head commit".to_owned(),
            });
        }
        let path = merge_request_path(reference).map_err(|error| ForgeFailure {
            code: "unavailable".to_owned(),
            message: error.to_string(),
        })?;
        let written = self
            .api
            .write(
                &reference.repository.host,
                &[
                    "-X".to_owned(),
                    "PUT".to_owned(),
                    format!("{path}/merge"),
                    "-f".to_owned(),
                    format!("sha={}", request.head_sha),
                    "-F".to_owned(),
                    format!(
                        "squash={}",
                        request.method == dsh_forge::MergeMethod::Squash
                    ),
                ],
                cancellation,
                None,
            )
            .await;
        Ok(match written {
            crate::api::WriteResult::Accepted(_) => None,
            crate::api::WriteResult::Refused {
                status: Some(409),
                failure,
                ..
            } => Some(Self::action_failure(
                dsh_forge::ActionFailureCode::Stale,
                failure.message,
            )),
            crate::api::WriteResult::Refused { failure, .. } => Some(failure),
        })
    }
}

fn version_files_reader(
    api: &Arc<GitLabApi>,
    reference: &ChangeRequestRef,
    cancellation: &CancellationToken,
) -> VersionFiles {
    let api = Arc::clone(api);
    let reference = reference.clone();
    let cancellation = cancellation.clone();
    Arc::new(move |version| {
        let api = Arc::clone(&api);
        let reference = reference.clone();
        let cancellation = cancellation.clone();
        Box::pin(async move {
            let files = crate::diff::version_files(&api, &reference, version, &cancellation)
                .await
                .ok()?;
            let mut map = BTreeMap::new();
            for file in files {
                map.entry(file.old_path.clone())
                    .or_insert_with(|| file.clone());
                map.entry(file.new_path.clone()).or_insert(file);
            }
            Some(map)
        })
    })
}

fn version_patch_reader(
    api: &Arc<GitLabApi>,
    reference: &ChangeRequestRef,
    cancellation: &CancellationToken,
) -> crate::review::VersionFilePatch {
    let api = Arc::clone(api);
    let reference = reference.clone();
    let cancellation = cancellation.clone();
    Arc::new(move |file| {
        let api = Arc::clone(&api);
        let reference = reference.clone();
        let cancellation = cancellation.clone();
        Box::pin(async move {
            let version = file.version?;
            let files = crate::diff::version_files(&api, &reference, version, &cancellation)
                .await
                .ok()?;
            files
                .into_iter()
                .find(|entry| entry.new_path == file.new_path || entry.old_path == file.old_path)
                .map(|entry| entry.diff)
                .filter(|diff| !diff.is_empty())
        })
    })
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}
