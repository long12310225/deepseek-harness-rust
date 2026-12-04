use std::collections::HashMap;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::*;

fn reference() -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: "GitHub.com".to_owned(),
            owner: "Owner".to_owned(),
            name: "Repo".to_owned(),
        },
        number: 42,
    }
}

fn brief(
    state: ChangeRequestState,
    mergeability: Mergeability,
    checks: ChecksRollup,
) -> ChangeRequestBrief {
    ChangeRequestBrief {
        state,
        mergeability,
        checks_rollup: checks,
    }
}

const INTERVALS: PollIntervals = PollIntervals {
    active_interval_ms: 1_000,
    idle_interval_ms: 4_000,
    max_backoff_ms: 16_000,
};

#[test]
fn lowercases_the_canonical_change_request_key() {
    assert_eq!(
        change_request_key(&reference()),
        "github:github.com/owner/repo#42"
    );
}

#[test]
fn chooses_the_active_or_idle_interval_and_stops_after_merge() {
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Open,
                Mergeability::Mergeable,
                ChecksRollup::Pending
            ),
            INTERVALS,
            false
        ),
        Some(1_000)
    );
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Open,
                Mergeability::Mergeable,
                ChecksRollup::Success
            ),
            INTERVALS,
            false
        ),
        Some(4_000)
    );
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Closed,
                Mergeability::Conflicting,
                ChecksRollup::Failure
            ),
            INTERVALS,
            false
        ),
        Some(4_000)
    );
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Merged,
                Mergeability::Mergeable,
                ChecksRollup::Success
            ),
            INTERVALS,
            false
        ),
        None
    );
}

#[test]
fn gives_an_unknown_mergeability_one_active_poll() {
    let unknown = brief(
        ChangeRequestState::Open,
        Mergeability::Unknown,
        ChecksRollup::Success,
    );
    assert_eq!(next_poll_delay(unknown, INTERVALS, false), Some(1_000));
    assert_eq!(next_poll_delay(unknown, INTERVALS, true), Some(4_000));
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Open,
                Mergeability::Mergeable,
                ChecksRollup::Success
            ),
            INTERVALS,
            false
        ),
        Some(4_000)
    );
}

#[test]
fn doubles_failure_backoff_up_to_the_maximum() {
    for (failures, expected) in [
        (0, 1_000),
        (1, 2_000),
        (2, 4_000),
        (3, 8_000),
        (4, 16_000),
        (9, 16_000),
    ] {
        assert_eq!(backoff_delay(failures, INTERVALS), expected, "{failures}");
    }
}

fn intervals() -> PollIntervals {
    PollIntervals {
        active_interval_ms: 15_000,
        idle_interval_ms: 60_000,
        max_backoff_ms: 600_000,
    }
}

fn brief_of(
    state: ChangeRequestState,
    mergeability: Mergeability,
    checks_rollup: ChecksRollup,
) -> ChangeRequestBrief {
    ChangeRequestBrief {
        state,
        mergeability,
        checks_rollup,
    }
}

#[test]
fn settles_a_brief_onto_the_active_or_idle_cadence() {
    let mut watch = WatchState::default();
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Pending,
        ),
        1_000,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, Some(16_000));
    assert_eq!(watch.join_at, Some(8_500));

    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        20_000,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, Some(80_000));

    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Failure,
        ),
        80_000,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, Some(140_000));

    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Closed,
            Mergeability::Unknown,
            ChecksRollup::Success,
        ),
        140_000,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, Some(200_000));

    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Merged,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        200_000,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, None);
    assert_eq!(watch.join_at, None);
}

#[test]
fn polls_once_for_a_first_unknown_mergeability() {
    let mut watch = WatchState::default();
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Unknown,
            ChecksRollup::Success,
        ),
        0,
        intervals(),
        None,
    );
    assert!(watch.unknown_mergeability);
    assert_eq!(watch.due_at, Some(15_000));
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Unknown,
            ChecksRollup::Success,
        ),
        15_000,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, Some(75_000));
}

#[test]
fn an_announced_change_keeps_the_active_interval_until_it_is_read() {
    let mut watch = WatchState {
        expecting_until: Some(100_000),
        ..WatchState::default()
    };
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        0,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, Some(15_000));
    assert_eq!(watch.expecting_until, Some(100_000));
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        15_000,
        intervals(),
        None,
    );
    assert_eq!(watch.due_at, Some(30_000));
    assert_eq!(watch.expecting_until, Some(100_000));
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        100_000,
        intervals(),
        None,
    );
    assert_eq!(watch.expecting_until, None);

    let mut watch = WatchState {
        expecting_until: Some(100_000),
        ..WatchState::default()
    };
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Merged,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        0,
        intervals(),
        None,
    );
    assert_eq!(watch.expecting_until, None);
    assert_eq!(watch.due_at, None);
}

#[test]
fn backs_off_after_failures_and_resets_on_a_status() {
    let mut watch = WatchState::default();
    let _ = settle_failure(
        "k",
        &mut watch,
        ForgeFailure {
            code: "unavailable".to_owned(),
            message: "boom".to_owned(),
        },
        0,
        intervals(),
        None,
    );
    assert_eq!(watch.failures, 1);
    assert_eq!(watch.due_at, Some(30_000));
    assert_eq!(watch.join_at, None);
    let _ = settle_failure(
        "k",
        &mut watch,
        ForgeFailure {
            code: "unavailable".to_owned(),
            message: "boom".to_owned(),
        },
        30_000,
        intervals(),
        None,
    );
    assert_eq!(watch.failures, 2);
    assert_eq!(watch.due_at, Some(90_000));
    let _ = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        90_000,
        intervals(),
        None,
    );
    assert_eq!(watch.failures, 0);
    assert_eq!(watch.due_at, Some(150_000));
}

#[test]
fn a_refresh_after_the_fetch_starts_sets_the_next_due_time_without_a_join() {
    let mut watch = WatchState {
        due_at: Some(1),
        join_at: Some(2),
        ..WatchState::default()
    };
    let update = settle_brief(
        "k",
        &mut watch,
        brief_of(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        ),
        1_000,
        intervals(),
        Some(1_250),
    );
    assert_eq!(watch.due_at, Some(1_250));
    assert_eq!(watch.join_at, None);
    assert_eq!(update.key, "k");
    assert_eq!(update.fetched_at, 1_000);
    assert_eq!(update.failure, None);
    let _ = settle_failure(
        "k",
        &mut watch,
        ForgeFailure {
            code: "unavailable".to_owned(),
            message: "boom".to_owned(),
        },
        1_500,
        intervals(),
        Some(1_600),
    );
    assert_eq!(watch.due_at, Some(1_600));
    assert_eq!(watch.join_at, None);
}

struct FakeProvider {
    forge: Forge,
    hosts: Vec<String>,
    label: String,
    noun: ChangeRequestNoun,
    snapshot_batch_size: Option<usize>,
    brief_batch_size: Option<usize>,
}

impl FakeProvider {
    fn new(forge: Forge, host: &str, label: &str) -> Arc<Self> {
        Arc::new(Self {
            forge,
            hosts: vec![host.to_owned()],
            label: label.to_owned(),
            noun: if forge == Forge::GitLab {
                ChangeRequestNoun::MergeRequest
            } else {
                ChangeRequestNoun::PullRequest
            },
            snapshot_batch_size: None,
            brief_batch_size: None,
        })
    }
}

#[async_trait::async_trait]
impl ForgeProvider for FakeProvider {
    fn forge(&self) -> Forge {
        self.forge
    }

    fn hosts(&self) -> &[String] {
        &self.hosts
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn change_request_noun(&self) -> ChangeRequestNoun {
        self.noun
    }

    fn snapshot_batch_size(&self) -> Option<usize> {
        self.snapshot_batch_size
    }

    fn brief_batch_size(&self) -> Option<usize> {
        self.brief_batch_size
    }

    fn repository_from_remote(&self, url: &str) -> Option<RepositoryRef> {
        let host = self.hosts.first()?;
        let prefix = format!("https://{host}/");
        let rest = url.strip_prefix(&prefix)?;
        let (owner, name) = rest.split_once('/')?;
        Some(RepositoryRef {
            forge: self.forge,
            host: host.clone(),
            owner: owner.to_owned(),
            name: name.trim_end_matches(".git").to_owned(),
        })
    }

    fn change_request_from_url(&self, url: &str) -> Option<ChangeRequestRef> {
        let host = self.hosts.first()?;
        let rest = url.strip_prefix(&format!("https://{host}/"))?;
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() < 4 {
            return None;
        }
        let number = parts.last()?.parse().ok()?;
        Some(ChangeRequestRef {
            repository: RepositoryRef {
                forge: self.forge,
                host: host.clone(),
                owner: parts[0].to_owned(),
                name: parts[1].to_owned(),
            },
            number,
        })
    }

    fn change_request_url(&self, reference: &ChangeRequestRef) -> String {
        let host = &reference.repository.host;
        format!(
            "https://{host}/{}/{}/{}/{}",
            reference.repository.owner,
            reference.repository.name,
            if self.forge == Forge::GitLab {
                "merge_requests"
            } else {
                "pull"
            },
            reference.number
        )
    }

    async fn readiness(
        &self,
        _host: &str,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeFailure> {
        Ok(ForgeReadiness {
            state: ReadinessState::Ready,
            message: None,
            sign_in: None,
        })
    }

    async fn find_by_head(
        &self,
        repository: &RepositoryRef,
        branch: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeFailure> {
        if branch == "missing" {
            return Err(ForgeFailure {
                code: "unavailable".to_owned(),
                message: "lookup failed".to_owned(),
            });
        }
        Ok(vec![ChangeRequestRef {
            repository: repository.clone(),
            number: 7,
        }])
    }
    async fn fetch(
        &self,
        _references: &[ChangeRequestRef],
        _cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>, ForgeFailure> {
        Ok(HashMap::new())
    }
}

#[test]
fn validates_forge_config_bounds() {
    let valid = ForgeConfig::default();
    assert_eq!(valid.validate(), Ok(()));
    let zero = ForgeConfig {
        fetch_timeout_ms: 0,
        ..valid
    };
    assert!(matches!(
        zero.validate(),
        Err(ForgeConfigError::Interval {
            key: "fetchTimeoutMs"
        })
    ));
    let short = ForgeConfig {
        max_backoff_ms: 1,
        ..valid
    };
    assert_eq!(short.validate(), Err(ForgeConfigError::BackoffBelowActive));
    let oversized = ForgeConfig {
        active_interval_ms: MAX_TIMER_DELAY_MS + 1,
        ..valid
    };
    assert!(matches!(
        oversized.validate(),
        Err(ForgeConfigError::Interval {
            key: "activeIntervalMs"
        })
    ));
}

#[test]
fn refuses_duplicate_hosts_and_bad_batch_sizes() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let github = service
        .register(FakeProvider::new(Forge::GitHub, "github.com", "GitHub"))
        .expect("github");
    assert_eq!(
        service
            .register(FakeProvider::new(Forge::GitHub, "github.test", "Other"))
            .expect_err("duplicate")
            .0,
        "forge: a provider for \"github\" is already registered"
    );
    assert_eq!(
        service
            .register(FakeProvider::new(Forge::GitLab, "GitHub.COM", "GitLab"))
            .expect_err("host conflict")
            .0,
        "forge: host \"GitHub.COM\" is already served by the \"github\" provider"
    );
    let mut zeroed = FakeProvider::new(Forge::Gitea, "gitea.test", "Gitea");
    Arc::get_mut(&mut zeroed)
        .expect("unique")
        .snapshot_batch_size = Some(0);
    assert_eq!(
        service.register(zeroed).expect_err("batch size").0,
        "forge: snapshotBatchSize of the \"gitea\" provider must be a positive safe integer"
    );
    drop(github);
}

#[tokio::test]
async fn describes_and_maps_urls_through_registered_providers() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let registration = service
        .register(FakeProvider::new(Forge::GitHub, "github.com", "GitHub"))
        .expect("github");
    let description = service.describe(Forge::GitHub).expect("description");
    assert_eq!(description.label, "GitHub");
    assert_eq!(
        description.change_request_noun,
        ChangeRequestNoun::PullRequest
    );
    assert_eq!(service.describe(Forge::GitLab), None);
    let repository = service
        .repository_from_remote("https://github.com/Acme/Repo.git")
        .expect("repository");
    assert_eq!(repository.owner, "Acme");
    assert_eq!(repository.name, "Repo");
    assert!(
        service
            .repository_from_remote("https://unknown.test/a/b")
            .is_none()
    );
    let reference = service
        .change_request_from_url("https://github.com/Acme/Repo/pull/42")
        .expect("reference");
    assert_eq!(reference.number, 42);
    assert_eq!(
        service.change_request_url(&reference).expect("url"),
        "https://github.com/Acme/Repo/pull/42"
    );
    let absent = ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitLab,
            host: "gitlab.com".to_owned(),
            owner: "a".to_owned(),
            name: "b".to_owned(),
        },
        number: 1,
    };
    assert_eq!(
        service.change_request_url(&absent).expect_err("missing").0,
        "forge: no provider is registered for \"gitlab\""
    );
    registration.dispose();
    assert!(service.describe(Forge::GitHub).is_none());
}

#[tokio::test]
async fn replaces_and_withdraws_a_registration() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let registration = service
        .register(FakeProvider::new(Forge::GitHub, "github.com", "GitHub"))
        .expect("github");
    registration
        .replace(FakeProvider::new(Forge::GitHub, "github.com", "GitHub v2"))
        .expect("replace");
    assert_eq!(
        service.describe(Forge::GitHub).expect("description").label,
        "GitHub v2"
    );
    assert_eq!(
        registration
            .replace(FakeProvider::new(Forge::GitLab, "github.com", "GitLab"))
            .expect_err("family")
            .0,
        "forge: the registration of \"github\" cannot serve \"gitlab\""
    );
    registration.dispose();
    assert!(service.describe(Forge::GitHub).is_none());
    assert_eq!(
        registration
            .replace(FakeProvider::new(Forge::GitHub, "github.com", "Again"))
            .expect_err("withdrawn")
            .0,
        "forge: the withdrawn registration of \"github\" cannot replace its provider"
    );
    service
        .register(FakeProvider::new(Forge::GitHub, "github.com", "Fresh"))
        .expect("register after dispose");
}

#[tokio::test]
async fn dispatches_readiness_and_head_lookups() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service
        .register(FakeProvider::new(Forge::GitHub, "github.com", "GitHub"))
        .expect("github");
    let repository = RepositoryRef {
        forge: Forge::GitHub,
        host: "github.com".to_owned(),
        owner: "Acme".to_owned(),
        name: "Repo".to_owned(),
    };
    let cancellation = CancellationToken::new();
    let readiness = service
        .readiness(&repository, &cancellation)
        .await
        .expect("readiness");
    assert_eq!(readiness.state, ReadinessState::Ready);
    assert_eq!(
        service
            .find_by_head(&repository, "feature", &cancellation)
            .await
            .expect("head")[0]
            .number,
        7
    );
    assert_eq!(
        service
            .find_by_head(&repository, "missing", &cancellation)
            .await
            .expect_err("failure")
            .0,
        "lookup failed"
    );
}

struct SizedProvider {
    fetches_briefs: bool,
    snapshot: Option<usize>,
    brief: Option<usize>,
}

#[async_trait::async_trait]
impl ForgeProvider for SizedProvider {
    fn forge(&self) -> Forge {
        Forge::GitHub
    }
    fn hosts(&self) -> &[String] {
        &[]
    }
    fn label(&self) -> &str {
        "Sized"
    }
    fn change_request_noun(&self) -> ChangeRequestNoun {
        ChangeRequestNoun::PullRequest
    }
    fn snapshot_batch_size(&self) -> Option<usize> {
        self.snapshot
    }
    fn brief_batch_size(&self) -> Option<usize> {
        self.brief
    }
    fn fetches_briefs(&self) -> bool {
        self.fetches_briefs
    }
    fn repository_from_remote(&self, _url: &str) -> Option<RepositoryRef> {
        None
    }
    fn change_request_from_url(&self, _url: &str) -> Option<ChangeRequestRef> {
        None
    }
    fn change_request_url(&self, _reference: &ChangeRequestRef) -> String {
        String::new()
    }
    async fn request_reviews(
        &self,
        _reference: &ChangeRequestRef,
        _request: &ForgeReviewersRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn reviewer_candidates(
        &self,
        _reference: &ChangeRequestRef,
        query: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ForgeReviewerCandidate>, ForgeFailure> {
        Ok(vec![ForgeReviewerCandidate {
            login: format!("candidate-{query}"),
            name: None,
            avatar_url: None,
            suggested: true,
        }])
    }
    async fn update_branch(
        &self,
        _reference: &ChangeRequestRef,
        _request: &BranchUpdateRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn set_auto_merge(
        &self,
        _reference: &ChangeRequestRef,
        _request: &AutoMergeRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn readiness(
        &self,
        _host: &str,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeFailure> {
        Ok(ForgeReadiness {
            state: ReadinessState::Ready,
            message: None,
            sign_in: None,
        })
    }
    async fn find_by_head(
        &self,
        _repository: &RepositoryRef,
        _branch: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeFailure> {
        Ok(Vec::new())
    }
    async fn fetch(
        &self,
        _references: &[ChangeRequestRef],
        _cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>, ForgeFailure> {
        Ok(HashMap::new())
    }
}

fn parts(
    hosts: &[&str],
    provider: Option<&dyn ForgeProvider>,
    level: StatusLevel,
) -> Vec<Vec<usize>> {
    parts_of(hosts, |host| host, provider, level)
}

#[test]
fn groups_a_batch_by_host_without_case_and_in_first_appearance_order() {
    let providers = SizedProvider {
        fetches_briefs: false,
        snapshot: Some(2),
        brief: None,
    };
    let hosts = [
        "fake.test",
        "second.test",
        "FAKE.test",
        "fake.test",
        "second.test",
        "second.test",
    ];
    assert_eq!(
        parts(&hosts, Some(&providers), StatusLevel::Snapshot),
        vec![vec![0, 2], vec![3], vec![1, 4], vec![5]]
    );
    assert_eq!(
        parts(&[], Some(&providers), StatusLevel::Snapshot),
        Vec::<Vec<usize>>::new()
    );
    assert_eq!(
        parts(&hosts, None, StatusLevel::Snapshot),
        vec![vec![0, 1, 2, 3, 4, 5]]
    );
}

#[test]
fn chooses_the_brief_bound_only_when_the_provider_reads_briefs() {
    let brief = SizedProvider {
        fetches_briefs: true,
        snapshot: Some(5),
        brief: Some(2),
    };
    let hosts = ["a", "a", "a"];
    assert_eq!(
        parts(&hosts, Some(&brief), StatusLevel::Brief),
        vec![vec![0, 1], vec![2]]
    );
    let unnamed = SizedProvider {
        fetches_briefs: true,
        snapshot: Some(2),
        brief: None,
    };
    assert_eq!(
        parts(&hosts, Some(&unnamed), StatusLevel::Brief),
        vec![vec![0, 1, 2]]
    );
    let no_brief_fetch = SizedProvider {
        fetches_briefs: false,
        snapshot: Some(2),
        brief: Some(1),
    };
    assert_eq!(
        parts(&hosts, Some(&no_brief_fetch), StatusLevel::Brief),
        vec![vec![0, 1], vec![2]]
    );
}

#[test]
fn names_levels_lanes_and_waits() {
    assert_eq!(level_of(1), StatusLevel::Snapshot);
    assert_eq!(level_of(0), StatusLevel::Brief);
    assert_eq!(
        lane_of(Forge::GitHub, StatusLevel::Snapshot),
        "snapshot:github"
    );
    assert_eq!(lane_of(Forge::GitLab, StatusLevel::Brief), "brief:gitlab");
    assert_eq!(wait_of(1_000, Some(15_000)), (Some(16_000), Some(8_500)));
    assert_eq!(wait_of(1_000, None), (None, None));
}

fn snapshot(
    state: ChangeRequestState,
    mergeability: Mergeability,
    checks_rollup: ChecksRollup,
) -> ChangeRequestSnapshot {
    ChangeRequestSnapshot {
        reference: reference(),
        url: "https://github.com/Owner/Repo/pull/42".to_owned(),
        title: "Title".to_owned(),
        state,
        draft: false,
        author: Some("Owner".to_owned()),
        head_branch: "feature".to_owned(),
        head_sha: "abc".to_owned(),
        base_branch: "main".to_owned(),
        base_sha: None,
        additions: 3,
        deletions: 1,
        mergeability,
        review_decision: ReviewDecision::None,
        checks_rollup,
        unresolved_threads: 0,
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
        closed_at: None,
        merge_ready: false,
        merge_methods: Vec::new(),
        auto_merge: None,
        branch_updates: Vec::new(),
        reviewers: Vec::new(),
        reviewers_truncated: false,
        can_request_reviews: false,
        checks: Vec::new(),
        checks_truncated: false,
        can_rerun_checks: false,
        threads_truncated: false,
        closing_issues: Vec::new(),
        closing_issues_truncated: false,
    }
}

#[test]
fn settles_a_snapshot_into_both_deliveries() {
    let mut watch = WatchState::default();
    let (snapshot_update, brief_update) = settle_snapshot(
        "k",
        &mut watch,
        snapshot(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Pending,
        ),
        1_000,
        intervals(),
        None,
    );
    assert_eq!(snapshot_update.key, "k");
    assert_eq!(snapshot_update.fetched_at, 1_000);
    assert_eq!(
        snapshot_update.snapshot.as_ref().expect("snapshot").title,
        "Title"
    );
    assert_eq!(snapshot_update.failure, None);
    assert_eq!(
        brief_update.brief.expect("brief"),
        ChangeRequestBrief {
            state: ChangeRequestState::Open,
            mergeability: Mergeability::Mergeable,
            checks_rollup: ChecksRollup::Pending,
        }
    );
    assert_eq!(watch.due_at, Some(16_000));
    assert_eq!(
        snapshot(
            ChangeRequestState::Merged,
            Mergeability::Unknown,
            ChecksRollup::Success
        )
        .brief(),
        ChangeRequestBrief {
            state: ChangeRequestState::Merged,
            mergeability: Mergeability::Unknown,
            checks_rollup: ChecksRollup::Success,
        }
    );
}

#[test]
fn delivers_a_snapshot_failure_to_both_and_a_brief_failure_to_brief_only() {
    let mut watch = WatchState::default();
    let failure = ForgeFailure {
        code: "unavailable".to_owned(),
        message: "boom".to_owned(),
    };
    let (snapshot_update, brief_update) = settle_failure_at(
        "k",
        &mut watch,
        failure.clone(),
        StatusLevel::Snapshot,
        0,
        intervals(),
        None,
    );
    assert_eq!(
        snapshot_update.expect("snapshot update").failure,
        Some(failure.clone())
    );
    assert_eq!(brief_update.failure, Some(failure.clone()));
    assert_eq!(watch.failures, 1);

    let (snapshot_update, brief_update) = settle_failure_at(
        "k",
        &mut watch,
        failure.clone(),
        StatusLevel::Brief,
        30_000,
        intervals(),
        None,
    );
    assert!(snapshot_update.is_none());
    assert_eq!(brief_update.failure, Some(failure));
    assert_eq!(watch.failures, 2);
    assert_eq!(watch.due_at, Some(90_000));
}

fn intervals_registry() -> WatchRegistry {
    WatchRegistry::new(intervals())
}

fn snapshot_at(state: ChangeRequestState, fetched_at: u64) -> ChangeRequestSnapshot {
    let mut value = snapshot(state, Mergeability::Mergeable, ChecksRollup::Success);
    value.updated_at = format!("{fetched_at}");
    value
}

#[test]
fn watches_the_first_snapshot_at_once_and_later_ones_by_age() {
    let registry = intervals_registry();
    let key = change_request_key(&reference());
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let first = registry.watch(
        &reference(),
        Arc::new(move |update| sink.lock().expect("received").push(update.clone())),
        WatchOptions::default(),
        1_000,
    );
    assert_eq!(registry.due_at(&key), Some(1_000));
    assert_eq!(registry.reference(&key), Some(reference()));
    assert!(registry.begin_poll(&key, StatusLevel::Snapshot, 1_000));
    assert!(registry.due_keys(1_000).is_empty());
    registry.settle_snapshot(&key, snapshot_at(ChangeRequestState::Open, 1_050), 1_050);
    assert_eq!(received.lock().expect("received").len(), 1);
    assert_eq!(
        registry.latest(&reference()).expect("latest").fetched_at,
        1_050
    );

    let _second = registry.watch(
        &reference(),
        Arc::new(|_| {}),
        WatchOptions {
            max_age_ms: Some(1_000),
        },
        1_100,
    );
    assert_eq!(registry.due_at(&key), Some(61_050));
    let _stale = registry.watch(
        &reference(),
        Arc::new(|_| {}),
        WatchOptions {
            max_age_ms: Some(10),
        },
        2_500,
    );
    assert_eq!(registry.due_at(&key), Some(2_500));
    drop(first);
    assert!(!registry.is_empty());
}

#[test]
fn closes_a_watch_when_its_last_listener_leaves() {
    let registry = intervals_registry();
    let key = change_request_key(&reference());
    let subscription = registry.watch(&reference(), Arc::new(|_| {}), WatchOptions::default(), 0);
    assert_eq!(registry.len(), 1);
    drop(subscription);
    assert!(registry.is_empty());
    assert_eq!(registry.due_at(&key), None);
    assert!(registry.latest(&reference()).is_none());
}

#[test]
fn times_a_brief_watch_from_the_state_the_caller_knew() {
    let registry = intervals_registry();
    let key = change_request_key(&reference());
    let success = known_state(
        ChangeRequestState::Open,
        Mergeability::Mergeable,
        ChecksRollup::Success,
        1_000,
    );
    let subscription = registry.watch_brief(&reference(), Arc::new(|_| {}), Some(success), 2_000);
    assert_eq!(registry.due_at(&key), Some(61_000));
    drop(subscription);
    let unknown = known_state(
        ChangeRequestState::Open,
        Mergeability::Unknown,
        ChecksRollup::Success,
        1_000,
    );
    let _subscription = registry.watch_brief(&reference(), Arc::new(|_| {}), Some(unknown), 2_000);
    assert_eq!(registry.due_at(&key), Some(16_000));
}

#[test]
fn refreshes_announces_and_wakes_only_the_first_stale_read() {
    let registry = intervals_registry();
    let key = change_request_key(&reference());
    let _subscription = registry.watch_brief(&reference(), Arc::new(|_| {}), None, 0);
    assert_eq!(registry.due_at(&key), Some(0));
    registry.refresh(
        &reference(),
        WatchOptions {
            max_age_ms: Some(1_000),
        },
        1_500,
    );
    assert_eq!(registry.due_at(&key), Some(1_500));
    registry.expect_change(&reference(), 2_000);
    assert_eq!(registry.due_at(&key), Some(2_000));
    registry.stale_read(&reference(), "abc", "stale", 3_000);
    assert_eq!(registry.due_at(&key), Some(3_000));
    registry.stale_read(&reference(), "abc", "stale", 4_000);
    assert_eq!(registry.due_at(&key), Some(3_000));
    registry.stale_read(&reference(), "def", "failed", 5_000);
    assert_eq!(registry.due_at(&key), Some(3_000));
}

#[test]
fn delivers_each_failure_level_to_its_watchers_and_contains_panics() {
    let registry = intervals_registry();
    let key = change_request_key(&reference());
    let snapshots = Arc::new(std::sync::Mutex::new(Vec::new()));
    let briefs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let snapshot_sink = Arc::clone(&snapshots);
    let brief_sink = Arc::clone(&briefs);
    let _named = registry.watch(
        &reference(),
        Arc::new(move |update| {
            snapshot_sink
                .lock()
                .expect("snapshots")
                .push(update.clone())
        }),
        WatchOptions::default(),
        0,
    );
    let _brief = registry.watch_brief(
        &reference(),
        Arc::new(move |update| brief_sink.lock().expect("briefs").push(update.clone())),
        None,
        0,
    );
    let _panicking = registry.watch(
        &reference(),
        Arc::new(|_| panic!("listener blew up")),
        WatchOptions::default(),
        0,
    );
    registry.begin_poll(&key, StatusLevel::Snapshot, 0);
    registry.settle_failure(
        &key,
        ForgeFailure {
            code: "unavailable".to_owned(),
            message: "boom".to_owned(),
        },
        StatusLevel::Snapshot,
        10,
    );
    assert_eq!(snapshots.lock().expect("snapshots").len(), 1);
    assert_eq!(briefs.lock().expect("briefs").len(), 1);
    registry.begin_poll(&key, StatusLevel::Brief, 20);
    registry.settle_failure(
        &key,
        ForgeFailure {
            code: "unavailable".to_owned(),
            message: "again".to_owned(),
        },
        StatusLevel::Brief,
        30,
    );
    assert_eq!(snapshots.lock().expect("snapshots").len(), 1);
    assert_eq!(briefs.lock().expect("briefs").len(), 2);
}

struct PollProvider {
    snapshot_batch_size: Option<usize>,
    brief_batch_size: Option<usize>,
    fetches_briefs: bool,
    snapshot_calls: Arc<std::sync::Mutex<Vec<Vec<u64>>>>,
    brief_calls: Arc<std::sync::Mutex<Vec<Vec<u64>>>>,
    stall: Vec<u64>,
}

impl PollProvider {
    fn new(snapshot_batch_size: usize) -> Arc<Self> {
        Arc::new(Self {
            snapshot_batch_size: Some(snapshot_batch_size),
            brief_batch_size: None,
            fetches_briefs: false,
            snapshot_calls: Arc::new(std::sync::Mutex::new(Vec::new())),
            brief_calls: Arc::new(std::sync::Mutex::new(Vec::new())),
            stall: Vec::new(),
        })
    }

    fn numbers(references: &[ChangeRequestRef]) -> Vec<u64> {
        references
            .iter()
            .map(|reference| reference.number)
            .collect()
    }
}

#[async_trait::async_trait]
impl ForgeProvider for PollProvider {
    fn forge(&self) -> Forge {
        Forge::GitHub
    }
    fn hosts(&self) -> &[String] {
        &[]
    }
    fn label(&self) -> &str {
        "Poll"
    }
    fn change_request_noun(&self) -> ChangeRequestNoun {
        ChangeRequestNoun::PullRequest
    }
    fn snapshot_batch_size(&self) -> Option<usize> {
        self.snapshot_batch_size
    }
    fn brief_batch_size(&self) -> Option<usize> {
        self.brief_batch_size
    }
    fn fetches_briefs(&self) -> bool {
        self.fetches_briefs
    }
    fn repository_from_remote(&self, _url: &str) -> Option<RepositoryRef> {
        None
    }
    fn change_request_from_url(&self, _url: &str) -> Option<ChangeRequestRef> {
        None
    }
    fn change_request_url(&self, _reference: &ChangeRequestRef) -> String {
        String::new()
    }
    async fn readiness(
        &self,
        _host: &str,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeFailure> {
        Ok(ForgeReadiness {
            state: ReadinessState::Ready,
            message: None,
            sign_in: None,
        })
    }
    async fn find_by_head(
        &self,
        _repository: &RepositoryRef,
        _branch: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeFailure> {
        Ok(Vec::new())
    }
    async fn fetch(
        &self,
        references: &[ChangeRequestRef],
        _cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>, ForgeFailure> {
        self.snapshot_calls
            .lock()
            .expect("calls")
            .push(Self::numbers(references));
        if references
            .iter()
            .any(|reference| self.stall.contains(&reference.number))
        {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
        Ok(references
            .iter()
            .map(|reference| {
                (
                    change_request_key(reference),
                    if reference.number == 99 {
                        Err(ForgeFailure {
                            code: "unavailable".to_owned(),
                            message: "read failed".to_owned(),
                        })
                    } else {
                        Ok(ChangeRequestSnapshot {
                            ..snapshot_at(ChangeRequestState::Open, 0)
                        }
                        .with_reference(reference))
                    },
                )
            })
            .collect())
    }
    async fn fetch_briefs(
        &self,
        references: &[ChangeRequestRef],
        _cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestBrief, ForgeFailure>>, ForgeFailure> {
        self.brief_calls
            .lock()
            .expect("calls")
            .push(Self::numbers(references));
        Ok(references
            .iter()
            .map(|reference| {
                (
                    change_request_key(reference),
                    Ok(ChangeRequestBrief {
                        state: ChangeRequestState::Open,
                        mergeability: Mergeability::Mergeable,
                        checks_rollup: ChecksRollup::Success,
                    }),
                )
            })
            .collect())
    }
}

impl ChangeRequestSnapshot {
    fn with_reference(mut self, reference: &ChangeRequestRef) -> Self {
        self.reference = reference.clone();
        self
    }
}

fn reference_at(number: u64, host: &str) -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: host.to_owned(),
            owner: "Owner".to_owned(),
            name: "Repo".to_owned(),
        },
        number,
    }
}

fn providers(provider: Arc<dyn ForgeProvider>) -> HashMap<Forge, Arc<dyn ForgeProvider>> {
    HashMap::from([(Forge::GitHub, provider)])
}

#[tokio::test]
async fn polls_due_lanes_in_parts_and_settles_each_part() {
    let registry = intervals_registry();
    let provider = PollProvider::new(2);
    let hosts = [
        "fake.test",
        "second.test",
        "FAKE.test",
        "fake.test",
        "second.test",
        "second.test",
    ];
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut subscriptions = Vec::new();
    for (index, host) in hosts.iter().enumerate() {
        let sink = Arc::clone(&received);
        subscriptions.push(registry.watch(
            &reference_at(index as u64 + 1, host),
            Arc::new(move |update| sink.lock().expect("received").push(update.fetched_at)),
            WatchOptions::default(),
            0,
        ));
    }
    let settled = poll_once(
        &registry,
        &providers(provider.clone()),
        &ForgeConfig::default(),
        &CancellationToken::new(),
        0,
        &|_| 0,
    )
    .await;
    assert_eq!(settled, 6);
    assert_eq!(
        *provider.snapshot_calls.lock().expect("calls"),
        vec![vec![1, 3], vec![4], vec![2, 5], vec![6]]
    );
    assert_eq!(received.lock().expect("received").len(), 6);
    assert_eq!(
        registry.due_at(&change_request_key(&reference_at(1, "fake.test"))),
        Some(60_000)
    );
}

#[tokio::test]
async fn a_timed_out_part_fails_only_its_own_watches() {
    let registry = intervals_registry();
    let mut provider = PollProvider::new(2);
    Arc::get_mut(&mut provider).expect("unique").stall = vec![1];
    let failed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let succeeded = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut subscriptions = Vec::new();
    for number in 1..=4 {
        let sink = if number <= 2 {
            Arc::clone(&failed)
        } else {
            Arc::clone(&succeeded)
        };
        subscriptions.push(registry.watch(
            &reference_at(number, "fake.test"),
            Arc::new(move |update| sink.lock().expect("received").push(update.clone())),
            WatchOptions::default(),
            0,
        ));
    }
    let config = ForgeConfig {
        fetch_timeout_ms: 40,
        ..ForgeConfig::default()
    };
    poll_once(
        &registry,
        &providers(provider.clone()),
        &config,
        &CancellationToken::new(),
        0,
        &|_| 0,
    )
    .await;
    assert_eq!(
        *provider.snapshot_calls.lock().expect("calls"),
        vec![vec![1, 2], vec![3, 4]]
    );
    assert_eq!(failed.lock().expect("failed").len(), 2);
    assert!(failed.lock().expect("failed").iter().all(|update| {
        update
            .failure
            .as_ref()
            .is_some_and(|failure| failure.message == "FORGE_FETCH_TIMEOUT after 40ms")
    }));
    assert_eq!(succeeded.lock().expect("succeeded").len(), 2);
    assert!(
        succeeded
            .lock()
            .expect("succeeded")
            .iter()
            .all(|update| update.snapshot.is_some())
    );
}

#[tokio::test]
async fn briefs_use_the_brief_fetch_and_bound() {
    let registry = intervals_registry();
    let provider = Arc::new(PollProvider {
        snapshot_batch_size: Some(5),
        brief_batch_size: Some(2),
        fetches_briefs: true,
        snapshot_calls: Arc::new(std::sync::Mutex::new(Vec::new())),
        brief_calls: Arc::new(std::sync::Mutex::new(Vec::new())),
        stall: Vec::new(),
    });
    let briefs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut subscriptions = Vec::new();
    for number in 1..=3 {
        let sink = Arc::clone(&briefs);
        subscriptions.push(registry.watch_brief(
            &reference_at(number, "fake.test"),
            Arc::new(move |update| sink.lock().expect("briefs").push(update.clone())),
            None,
            0,
        ));
    }
    poll_once(
        &registry,
        &providers(provider.clone()),
        &ForgeConfig::default(),
        &CancellationToken::new(),
        0,
        &|_| 0,
    )
    .await;
    assert_eq!(
        *provider.brief_calls.lock().expect("calls"),
        vec![vec![1, 2], vec![3]]
    );
    assert!(provider.snapshot_calls.lock().expect("calls").is_empty());
    assert_eq!(briefs.lock().expect("briefs").len(), 3);
}

#[tokio::test]
async fn a_missing_provider_and_a_cancelled_poll_fail_the_batch() {
    let registry = intervals_registry();
    let failures = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&failures);
    let _subscription = registry.watch(
        &reference_at(1, "fake.test"),
        Arc::new(move |update| sink.lock().expect("failures").push(update.clone())),
        WatchOptions::default(),
        0,
    );
    poll_once(
        &registry,
        &HashMap::new(),
        &ForgeConfig::default(),
        &CancellationToken::new(),
        0,
        &|_| 0,
    )
    .await;
    assert_eq!(
        failures.lock().expect("failures")[0]
            .failure
            .as_ref()
            .expect("failure")
            .message,
        "no provider is registered for \"github\""
    );

    let registry = intervals_registry();
    let provider = PollProvider::new(5);
    let cancelled = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&cancelled);
    let _subscription = registry.watch(
        &reference_at(1, "fake.test"),
        Arc::new(move |update| sink.lock().expect("cancelled").push(update.clone())),
        WatchOptions::default(),
        0,
    );
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    poll_once(
        &registry,
        &providers(provider),
        &ForgeConfig::default(),
        &cancellation,
        0,
        &|_| 0,
    )
    .await;
    assert_eq!(
        cancelled.lock().expect("cancelled")[0]
            .failure
            .as_ref()
            .expect("failure")
            .message,
        "cancelled"
    );
}

#[tokio::test]
async fn watches_and_polls_through_the_service() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let provider = PollProvider::new(5);
    let _registration = service.register(provider.clone()).expect("register");
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut subscriptions = Vec::new();
    for number in 1..=2 {
        let sink = Arc::clone(&received);
        subscriptions.push(service.watch(
            &reference_at(number, "fake.test"),
            Arc::new(move |update| sink.lock().expect("received").push(update.clone())),
            WatchOptions::default(),
            0,
        ));
    }
    assert_eq!(service.next_due(), Some(0));
    assert_eq!(service.poll_due(&CancellationToken::new(), 0).await, 2);
    assert_eq!(received.lock().expect("received").len(), 2);
    assert!(
        service
            .latest(&reference_at(1, "fake.test"))
            .expect("latest")
            .snapshot
            .is_some()
    );
    assert_eq!(service.next_due(), Some(60_000));
}

#[tokio::test]
async fn a_provider_change_wakes_and_unregistration_fails_watches() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let _subscription = service.watch(
        &reference_at(1, "fake.test"),
        Arc::new(move |update| sink.lock().expect("received").push(update.clone())),
        WatchOptions::default(),
        0,
    );
    let registration = service.register(PollProvider::new(5)).expect("register");
    assert_eq!(service.next_due(), Some(0));
    service.poll_due(&CancellationToken::new(), 0).await;
    assert!(received.lock().expect("received")[0].snapshot.is_some());

    registration.replace(PollProvider::new(5)).expect("replace");
    assert_eq!(service.next_due(), Some(0));
    service.poll_due(&CancellationToken::new(), 0).await;
    registration.dispose();
    assert_eq!(service.next_due(), Some(0));
    service.poll_due(&CancellationToken::new(), 0).await;
    assert_eq!(
        received.lock().expect("received")[2]
            .failure
            .as_ref()
            .expect("failure")
            .message,
        "no provider is registered for \"github\""
    );
}

#[tokio::test]
async fn runs_on_its_own_timer_until_cancelled() {
    let service = Arc::new(
        ForgeService::new(ForgeConfig {
            active_interval_ms: 20,
            idle_interval_ms: 40,
            max_backoff_ms: 100,
            fetch_timeout_ms: 200,
        })
        .expect("service"),
    );
    let provider = PollProvider::new(5);
    let _registration = service.register(provider.clone()).expect("register");
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let cancellation = CancellationToken::new();
    let task = tokio::spawn({
        let service = Arc::clone(&service);
        let cancellation = cancellation.clone();
        async move { service.run(cancellation).await }
    });
    let _subscription = service.watch(
        &reference_at(1, "fake.test"),
        Arc::new(move |update| {
            let _ = sender.send(update.clone());
        }),
        WatchOptions::default(),
        0,
    );
    let update = tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
        .await
        .expect("poll happens")
        .expect("update");
    assert!(update.snapshot.is_some());
    assert_eq!(
        *provider.snapshot_calls.lock().expect("calls"),
        vec![vec![1]]
    );
    cancellation.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(1), task)
        .await
        .expect("loop stops")
        .expect("join");
}

#[tokio::test]
async fn discards_a_call_whose_provider_was_replaced() {
    let service = Arc::new(
        ForgeService::new(ForgeConfig {
            fetch_timeout_ms: 40,
            ..ForgeConfig::default()
        })
        .expect("service"),
    );
    let mut stalled = PollProvider::new(5);
    Arc::get_mut(&mut stalled).expect("unique").stall = vec![1];
    let registration = service.register(stalled.clone()).expect("register");
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let _subscription = service.watch(
        &reference_at(1, "fake.test"),
        Arc::new(move |update| sink.lock().expect("received").push(update.clone())),
        WatchOptions::default(),
        0,
    );
    let cancellation = CancellationToken::new();
    let polling = tokio::spawn({
        let service = Arc::clone(&service);
        let cancellation = cancellation.clone();
        async move { service.poll_due(&cancellation, 0).await }
    });
    for _ in 0..1_000 {
        if !stalled.snapshot_calls.lock().expect("calls").is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(!stalled.snapshot_calls.lock().expect("calls").is_empty());
    let replacement = PollProvider::new(5);
    registration.replace(replacement.clone()).expect("replace");
    assert_eq!(polling.await.expect("join"), 0);
    assert!(received.lock().expect("received").is_empty());
    assert_eq!(service.poll_due(&CancellationToken::new(), 0).await, 1);
    assert_eq!(
        *replacement.snapshot_calls.lock().expect("calls"),
        vec![vec![1]]
    );
    assert!(received.lock().expect("received")[0].snapshot.is_some());
}

struct ActionProvider {
    supports_rerun: bool,
}

#[async_trait::async_trait]
impl ForgeProvider for ActionProvider {
    fn forge(&self) -> Forge {
        Forge::GitHub
    }
    fn hosts(&self) -> &[String] {
        &[]
    }
    fn label(&self) -> &str {
        "Action"
    }
    fn change_request_noun(&self) -> ChangeRequestNoun {
        ChangeRequestNoun::PullRequest
    }
    fn supports(&self, _action: ForgeAction) -> bool {
        self.supports_rerun
    }
    fn repository_from_remote(&self, _url: &str) -> Option<RepositoryRef> {
        None
    }
    fn change_request_from_url(&self, _url: &str) -> Option<ChangeRequestRef> {
        None
    }
    fn change_request_url(&self, _reference: &ChangeRequestRef) -> String {
        String::new()
    }
    async fn mark_ready(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(Some(ForgeActionFailure {
            code: ActionFailureCode::Failed,
            message: "still a draft".to_owned(),
        }))
    }
    async fn merge(
        &self,
        _reference: &ChangeRequestRef,
        _request: &MergeRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn rerun_checks(
        &self,
        _reference: &ChangeRequestRef,
        _request: &ForgeRerunRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn request_reviews(
        &self,
        _reference: &ChangeRequestRef,
        _request: &ForgeReviewersRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn reviewer_candidates(
        &self,
        _reference: &ChangeRequestRef,
        query: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ForgeReviewerCandidate>, ForgeFailure> {
        Ok(vec![ForgeReviewerCandidate {
            login: format!("candidate-{query}"),
            name: None,
            avatar_url: None,
            suggested: true,
        }])
    }
    async fn update_branch(
        &self,
        _reference: &ChangeRequestRef,
        _request: &BranchUpdateRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn set_auto_merge(
        &self,
        _reference: &ChangeRequestRef,
        _request: &AutoMergeRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn readiness(
        &self,
        _host: &str,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeFailure> {
        Ok(ForgeReadiness {
            state: ReadinessState::Ready,
            message: None,
            sign_in: None,
        })
    }
    async fn find_by_head(
        &self,
        _repository: &RepositoryRef,
        _branch: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeFailure> {
        Ok(Vec::new())
    }
    async fn fetch(
        &self,
        _references: &[ChangeRequestRef],
        _cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>, ForgeFailure> {
        Ok(HashMap::new())
    }
}

#[tokio::test]
async fn dispatches_actions_refreshes_watches_and_refuses_unsupported_actions() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service
        .register(Arc::new(ActionProvider {
            supports_rerun: true,
        }))
        .expect("register");
    let _subscription = service.watch(
        &reference_at(1, "fake.test"),
        Arc::new(|_| {}),
        WatchOptions::default(),
        0,
    );
    let cancellation = CancellationToken::new();
    let failure = service
        .mark_ready(&reference_at(1, "fake.test"), &cancellation)
        .await
        .expect("mark ready")
        .expect("failure");
    assert_eq!(failure.message, "still a draft");
    let merge = service
        .merge(
            &reference_at(1, "fake.test"),
            &MergeRequest {
                method: MergeMethod::Squash,
                head_sha: "abc".to_owned(),
            },
            &cancellation,
        )
        .await
        .expect("merge");
    assert_eq!(merge, None);
    assert_eq!(
        service
            .rerun_checks(
                &reference_at(1, "fake.test"),
                &ForgeRerunRequest {
                    head_sha: "abc".to_owned(),
                },
                &cancellation,
            )
            .await
            .expect("rerun"),
        None
    );

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    assert_eq!(
        service
            .rerun_checks(
                &reference_at(1, "fake.test"),
                &ForgeRerunRequest {
                    head_sha: "abc".to_owned(),
                },
                &cancellation,
            )
            .await
            .expect("unsupported")
            .expect("failure")
            .message,
        "This provider reruns no checks"
    );
}

#[tokio::test]
async fn dispatches_review_branch_and_auto_merge_actions() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service
        .register(Arc::new(ActionProvider {
            supports_rerun: true,
        }))
        .expect("register");
    let cancellation = CancellationToken::new();
    let reference = reference_at(1, "fake.test");
    assert_eq!(
        service
            .request_reviews(
                &reference,
                &ForgeReviewersRequest {
                    reviewers: vec![ReviewerRef {
                        kind: ReviewerKind::User,
                        login: "alice".to_owned(),
                    }],
                },
                &cancellation,
            )
            .await
            .expect("request reviews"),
        None
    );
    let ReviewerCandidates::Listed(candidates) = service
        .reviewer_candidates(&reference, "ali", &cancellation)
        .await
        .expect("candidates")
    else {
        panic!("listed");
    };
    assert_eq!(candidates[0].login, "candidate-ali");
    assert_eq!(
        service
            .update_branch(
                &reference,
                &BranchUpdateRequest {
                    method: BranchUpdateMethod::Merge,
                    head_sha: "abc".to_owned(),
                },
                &cancellation,
            )
            .await
            .expect("update branch"),
        None
    );
    assert_eq!(
        service
            .set_auto_merge(
                &reference,
                &AutoMergeRequest {
                    enabled: false,
                    method: None,
                    head_sha: None,
                },
                &cancellation,
            )
            .await
            .expect("auto merge"),
        None
    );
}

#[tokio::test]
async fn unsupported_actions_report_the_oracle_texts() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    let cancellation = CancellationToken::new();
    let reference = reference_at(1, "fake.test");
    assert_eq!(
        service
            .request_reviews(
                &reference,
                &ForgeReviewersRequest {
                    reviewers: Vec::new(),
                },
                &cancellation,
            )
            .await
            .expect("request reviews")
            .expect("failure")
            .message,
        "This provider requests no reviews"
    );
    let ReviewerCandidates::Failure(failure) = service
        .reviewer_candidates(&reference, "", &cancellation)
        .await
        .expect("candidates")
    else {
        panic!("failure");
    };
    assert_eq!(failure.code, "unsupported");
    assert_eq!(failure.message, "This provider requests no reviews");
    assert_eq!(
        service
            .update_branch(
                &reference,
                &BranchUpdateRequest {
                    method: BranchUpdateMethod::Rebase,
                    head_sha: "abc".to_owned(),
                },
                &cancellation,
            )
            .await
            .expect("update branch")
            .expect("failure")
            .message,
        "This provider updates no branches"
    );
    assert_eq!(
        service
            .set_auto_merge(
                &reference,
                &AutoMergeRequest {
                    enabled: true,
                    method: Some(MergeMethod::Merge),
                    head_sha: Some("abc".to_owned()),
                },
                &cancellation,
            )
            .await
            .expect("auto merge")
            .expect("failure")
            .message,
        "This provider sets no automatic merge"
    );
}

struct ReadProvider {
    checks_delay: std::time::Duration,
    diff_failure: Option<ForgeFailure>,
    viewed_stale: bool,
    review_write_stale: bool,
    base_seen: Arc<std::sync::Mutex<Option<String>>>,
}

impl ReadProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            checks_delay: std::time::Duration::ZERO,
            diff_failure: None,
            viewed_stale: false,
            review_write_stale: false,
            base_seen: Arc::new(std::sync::Mutex::new(None)),
        })
    }

    fn head_snapshot() -> ChangeRequestSnapshot {
        let mut value = snapshot(
            ChangeRequestState::Open,
            Mergeability::Mergeable,
            ChecksRollup::Success,
        );
        value.head_sha = "abc".to_owned();
        value.base_sha = Some("base".to_owned());
        value
    }
}

#[async_trait::async_trait]
impl ForgeProvider for ReadProvider {
    fn forge(&self) -> Forge {
        Forge::GitHub
    }
    fn hosts(&self) -> &[String] {
        &[]
    }
    fn label(&self) -> &str {
        "Read"
    }
    fn change_request_noun(&self) -> ChangeRequestNoun {
        ChangeRequestNoun::PullRequest
    }
    fn repository_from_remote(&self, _url: &str) -> Option<RepositoryRef> {
        None
    }
    fn change_request_from_url(&self, _url: &str) -> Option<ChangeRequestRef> {
        None
    }
    fn change_request_url(&self, _reference: &ChangeRequestRef) -> String {
        String::new()
    }
    async fn readiness(
        &self,
        _host: &str,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReadiness, ForgeFailure> {
        Ok(ForgeReadiness {
            state: ReadinessState::Ready,
            message: None,
            sign_in: None,
        })
    }
    async fn find_by_head(
        &self,
        _repository: &RepositoryRef,
        _branch: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Vec<ChangeRequestRef>, ForgeFailure> {
        Ok(Vec::new())
    }
    async fn fetch(
        &self,
        references: &[ChangeRequestRef],
        _cancellation: &CancellationToken,
    ) -> Result<HashMap<String, Result<ChangeRequestSnapshot, ForgeFailure>>, ForgeFailure> {
        Ok(references
            .iter()
            .map(|reference| {
                let mut value = Self::head_snapshot();
                value.reference = reference.clone();
                (change_request_key(reference), Ok(value))
            })
            .collect())
    }
    async fn fetch_checks(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<ChangeRequestSnapshot, ForgeFailure> {
        if !self.checks_delay.is_zero() {
            tokio::time::sleep(self.checks_delay).await;
        }
        Ok(Self::head_snapshot())
    }
    fn reads_commits(&self) -> bool {
        true
    }
    fn supports(&self, action: ForgeAction) -> bool {
        action == ForgeAction::AddComment
    }
    async fn add_comment(
        &self,
        _reference: &ChangeRequestRef,
        _body: &str,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        Ok(None)
    }
    async fn compare(
        &self,
        _reference: &ChangeRequestRef,
        _base: &str,
        _head: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        Ok("compare-patch".to_owned())
    }
    async fn merge_base(
        &self,
        _reference: &ChangeRequestRef,
        _base: &str,
        _head: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        Ok("base0".to_owned())
    }
    fn keeps_viewed_marks(&self) -> bool {
        true
    }
    fn reads_description(&self) -> bool {
        true
    }
    fn reads_activity(&self) -> bool {
        true
    }
    fn reads_reviews(&self) -> bool {
        true
    }
    fn submits_reviews(&self) -> bool {
        true
    }
    async fn submit_review(
        &self,
        _reference: &ChangeRequestRef,
        _request: &ForgeReviewRequest,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReviewResult, ForgeFailure> {
        Ok(ForgeReviewResult {
            ok: true,
            url: Some("https://fake.test/review/1".to_owned()),
            code: None,
            message: None,
        })
    }
    fn writes_reviews(&self) -> bool {
        true
    }
    async fn read_review(
        &self,
        _reference: &ChangeRequestRef,
        head_sha: &str,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReviewData, ForgeFailure> {
        Ok(ForgeReviewData {
            head_sha: head_sha.to_owned(),
            viewer: Some("me".to_owned()),
            threads: vec![ForgeReviewThread {
                id: "t1".to_owned(),
                path: "src/lib.rs".to_owned(),
                side: DiffSide::Right,
                subject: ReviewSubject::Line,
                current: Some(ForgeAnchor {
                    commit: head_sha.to_owned(),
                    start_line: 1,
                    end_line: 1,
                }),
                original: None,
                diff_hunk: None,
                resolved: false,
                viewer_can_reply: true,
                viewer_can_resolve: true,
                comments: vec![ForgeReviewComment {
                    id: "c1".to_owned(),
                    author: None,
                    body: "Please change this".to_owned(),
                    created_at: "2026-01-01T00:00:00Z".to_owned(),
                    pending: false,
                    url: None,
                    viewer_can_edit: true,
                    viewer_can_delete: true,
                }],
            }],
            truncated: false,
            pending_review: None,
            viewer_can_review: true,
            review_events: vec![ForgeReviewEvent::Comment, ForgeReviewEvent::Approve],
        })
    }
    async fn write_review(
        &self,
        _reference: &ChangeRequestRef,
        _write: &ForgeReviewWrite,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeReviewWriteResult, ForgeFailure> {
        if self.review_write_stale {
            return Ok(ForgeReviewWriteResult {
                ok: false,
                code: Some(ReviewWriteFailureCode::Stale),
                message: Some("head moved".to_owned()),
            });
        }
        Ok(ForgeReviewWriteResult {
            ok: true,
            code: None,
            message: None,
        })
    }
    async fn read_activity(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<ChangeRequestActivity, ForgeFailure> {
        Ok(ChangeRequestActivity {
            items: vec![
                ChangeRequestActivityItem {
                    at: "2026-01-01T00:00:00Z".to_owned(),
                    actor: Some(ForgeCommentAuthor {
                        login: "Owner".to_owned(),
                        avatar_url: None,
                        bot: false,
                    }),
                    kind: ChangeRequestActivityKind::Comment {
                        body: "Looks good".to_owned(),
                        url: None,
                    },
                },
                ChangeRequestActivityItem {
                    at: "2026-01-01T00:01:00Z".to_owned(),
                    actor: None,
                    kind: ChangeRequestActivityKind::Commit {
                        sha: "abc".to_owned(),
                        title: "Initial".to_owned(),
                    },
                },
            ],
            truncated: false,
            viewer_can_comment: true,
        })
    }
    async fn read_description(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<ChangeRequestDescription, ForgeFailure> {
        Ok(ChangeRequestDescription {
            body: "Changes things.".to_owned(),
            labels: vec![ChangeRequestLabel {
                name: "ready".to_owned(),
                color: Some("00ff00".to_owned()),
            }],
            labels_truncated: false,
            images: [(
                "attachment://a".to_owned(),
                "https://fake.test/a".to_owned(),
            )]
            .into_iter()
            .collect(),
            images_expire_at: None,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        })
    }
    async fn viewed_files(
        &self,
        _reference: &ChangeRequestRef,
        head_sha: &str,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeViewedFiles, ForgeFailure> {
        Ok(ForgeViewedFiles {
            head_sha: head_sha.to_owned(),
            files: [("src/lib.rs".to_owned(), ForgeViewedState::Viewed)]
                .into_iter()
                .collect(),
            truncated: false,
        })
    }
    async fn set_viewed(
        &self,
        _reference: &ChangeRequestRef,
        _request: &ForgeViewedRequest,
        _cancellation: &CancellationToken,
    ) -> Result<Option<ForgeActionFailure>, ForgeFailure> {
        if self.viewed_stale {
            return Ok(Some(ForgeActionFailure {
                code: ActionFailureCode::Stale,
                message: "head moved".to_owned(),
            }));
        }
        Ok(None)
    }
    fn viewer(&self) -> Option<ForgeViewerCapability> {
        Some(ForgeViewerCapability {
            hosts: vec!["fake.test".to_owned()],
            filters: [ForgeViewerFilter::Authored].into_iter().collect(),
            max_items: 5,
        })
    }
    async fn list_for_viewer(
        &self,
        query: &ForgeViewerQuery,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeViewerList, ForgeFailure> {
        Ok(ForgeViewerList {
            viewer: "me".to_owned(),
            items: vec![ChangeRequestSummary {
                reference: reference_at(1, "fake.test"),
                url: "https://fake.test/Owner/Repo/pull/1".to_owned(),
                title: "Title".to_owned(),
                draft: false,
                author: Some(ForgeCommentAuthor {
                    login: "Owner".to_owned(),
                    avatar_url: None,
                    bot: false,
                }),
                head_sha: "abc".to_owned(),
                checks_rollup: ChecksRollup::Success,
                review_decision: ReviewDecision::Approved,
                viewer_review: Some(ChangeRequestViewerReview {
                    verdict: ReviewVerdict::Approved,
                    reviewed_sha: Some("abc".to_owned()),
                }),
                viewer_request: None,
                updated_at: "2026-01-01T00:00:00Z".to_owned(),
            }],
            total: query.limit.min(1),
        })
    }
    async fn count_for_viewer(
        &self,
        _host: &str,
        _cancellation: &CancellationToken,
    ) -> Result<std::collections::BTreeMap<ForgeViewerFilter, usize>, ForgeFailure> {
        Ok([(ForgeViewerFilter::Authored, 2)].into_iter().collect())
    }
    async fn commits(
        &self,
        _reference: &ChangeRequestRef,
        _cancellation: &CancellationToken,
    ) -> Result<ForgeCommitList, ForgeFailure> {
        Ok(ForgeCommitList {
            head_sha: "abc".to_owned(),
            commits: vec![ForgeCommit {
                sha: "abc".to_owned(),
                parent: None,
                title: "Initial".to_owned(),
                author: Some("Owner".to_owned()),
                authored_at: "2026-01-01T00:00:00Z".to_owned(),
            }],
            truncated: false,
        })
    }
    async fn diff(
        &self,
        _reference: &ChangeRequestRef,
        _head_sha: &str,
        _cancellation: &CancellationToken,
        base: Option<&str>,
    ) -> Result<String, ForgeFailure> {
        *self.base_seen.lock().expect("base") = base.map(str::to_owned);
        match &self.diff_failure {
            Some(failure) => Err(failure.clone()),
            None => Ok("patch".to_owned()),
        }
    }
    fn file_url(&self, reference: &ChangeRequestRef, commit: &str, path: &str) -> String {
        format!(
            "https://{}/{}/{}/blob/{commit}/{path}",
            reference.repository.host, reference.repository.owner, reference.repository.name
        )
    }
}

#[tokio::test]
async fn reads_checks_a_diff_with_the_latest_base_and_a_file_url() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let provider = ReadProvider::new();
    let _registration = service.register(provider.clone()).expect("register");
    let _subscription = service.watch(
        &reference_at(1, "fake.test"),
        Arc::new(|_| {}),
        WatchOptions::default(),
        0,
    );
    service.poll_due(&CancellationToken::new(), 0).await;
    let checks = service
        .fetch_checks(&reference_at(1, "fake.test"), &CancellationToken::new())
        .await
        .expect("checks");
    assert!(matches!(checks, ReadResult::Value(_)));
    let diff = service
        .diff(
            &reference_at(1, "fake.test"),
            "abc",
            &CancellationToken::new(),
        )
        .await
        .expect("diff");
    assert_eq!(diff, ReadResult::Value("patch".to_owned()));
    assert_eq!(
        *provider.base_seen.lock().expect("base"),
        Some("base".to_owned())
    );
    assert_eq!(
        service
            .file_url(&reference_at(1, "fake.test"), "abc", "src/lib.rs")
            .expect("file url"),
        "https://fake.test/Owner/Repo/blob/abc/src/lib.rs"
    );
}

#[tokio::test]
async fn times_out_check_reads_and_nudges_on_a_stale_diff() {
    let service = Arc::new(
        ForgeService::new(ForgeConfig {
            fetch_timeout_ms: 40,
            ..ForgeConfig::default()
        })
        .expect("service"),
    );
    let mut provider = ReadProvider::new();
    Arc::get_mut(&mut provider).expect("unique").checks_delay = std::time::Duration::from_secs(5);
    Arc::get_mut(&mut provider).expect("unique").diff_failure = Some(ForgeFailure {
        code: "stale".to_owned(),
        message: "head moved".to_owned(),
    });
    let _registration = service.register(provider).expect("register");
    let _subscription = service.watch(
        &reference_at(1, "fake.test"),
        Arc::new(|_| {}),
        WatchOptions::default(),
        0,
    );
    service.poll_due(&CancellationToken::new(), 0).await;
    let checks = service
        .fetch_checks(&reference_at(1, "fake.test"), &CancellationToken::new())
        .await
        .expect("checks");
    let ReadResult::Failure(failure) = checks else {
        panic!("timeout");
    };
    assert_eq!(failure.message, "FORGE_FETCH_TIMEOUT after 40ms");
    let diff = service
        .diff(
            &reference_at(1, "fake.test"),
            "abc",
            &CancellationToken::new(),
        )
        .await
        .expect("diff");
    assert_eq!(
        diff,
        ReadResult::Failure(ForgeFailure {
            code: "stale".to_owned(),
            message: "head moved".to_owned(),
        })
    );
    assert!(service.next_due().is_some_and(|due| due > 1_000_000));
}

#[tokio::test]
async fn reads_commits_only_from_a_provider_that_supports_them() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let commits = service
        .commits(&reference_at(1, "fake.test"), &CancellationToken::new())
        .await
        .expect("commits")
        .expect("supported");
    let ReadResult::Value(list) = commits else {
        panic!("value");
    };
    assert_eq!(list.head_sha, "abc");
    assert_eq!(list.commits[0].title, "Initial");

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    assert_eq!(
        service
            .commits(&reference_at(1, "fake.test"), &CancellationToken::new())
            .await
            .expect("commits"),
        None
    );
}

#[tokio::test]
async fn lists_and_counts_viewer_change_requests() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let sources = service.viewer_sources();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].forge, Forge::GitHub);
    assert_eq!(sources[0].hosts, vec!["fake.test"]);
    assert!(sources[0].filters.contains(&ForgeViewerFilter::Authored));
    assert_eq!(sources[0].max_items, 5);

    let list = service
        .list_for_viewer(
            Forge::GitHub,
            &ForgeViewerQuery {
                host: "fake.test".to_owned(),
                filter: ForgeViewerFilter::Authored,
                repository: None,
                limit: 1,
            },
            &CancellationToken::new(),
        )
        .await
        .expect("list");
    let ReadResult::Value(list) = list else {
        panic!("value");
    };
    assert_eq!(list.viewer, "me");
    assert_eq!(list.items[0].review_decision, ReviewDecision::Approved);
    assert_eq!(list.total, 1);
    let counts = service
        .count_for_viewer(Forge::GitHub, "fake.test", &CancellationToken::new())
        .await
        .expect("counts");
    let ReadResult::Value(counts) = counts else {
        panic!("counts");
    };
    assert_eq!(counts[&ForgeViewerFilter::Authored], 2);
}

#[tokio::test]
async fn refuses_an_unsupported_viewer_host_list_or_provider() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let query = |host: &str, filter: ForgeViewerFilter| ForgeViewerQuery {
        host: host.to_owned(),
        filter,
        repository: None,
        limit: 1,
    };
    let host = service
        .list_for_viewer(
            Forge::GitHub,
            &query("other.test", ForgeViewerFilter::Authored),
            &CancellationToken::new(),
        )
        .await
        .expect("host");
    let ReadResult::Failure(host) = host else {
        panic!("host");
    };
    assert_eq!(
        host.message,
        "This provider does not list change requests on other.test"
    );
    let filter = service
        .list_for_viewer(
            Forge::GitHub,
            &query("fake.test", ForgeViewerFilter::Involved),
            &CancellationToken::new(),
        )
        .await
        .expect("filter");
    let ReadResult::Failure(filter) = filter else {
        panic!("filter");
    };
    assert_eq!(
        filter.message,
        "This provider does not read the involved list"
    );

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    assert!(service.viewer_sources().is_empty());
    let refused = service
        .count_for_viewer(Forge::GitHub, "fake.test", &CancellationToken::new())
        .await
        .expect("counts");
    let ReadResult::Failure(refused) = refused else {
        panic!("refused");
    };
    assert_eq!(refused.code, "unsupported");
    assert_eq!(refused.message, "This provider does not read viewer lists");
}

#[tokio::test]
async fn reads_and_sets_viewed_marks_with_the_stale_nudge() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let reference = reference_at(1, "fake.test");
    let files = service
        .viewed_files(&reference, "abc", &CancellationToken::new())
        .await
        .expect("viewed files")
        .expect("supported");
    let ReadResult::Value(files) = files else {
        panic!("value");
    };
    assert_eq!(files.head_sha, "abc");
    assert_eq!(files.files["src/lib.rs"], ForgeViewedState::Viewed);
    assert_eq!(
        service
            .set_viewed(
                &reference,
                &ForgeViewedRequest {
                    path: "src/lib.rs".to_owned(),
                    viewed: true,
                    head_sha: "abc".to_owned(),
                },
                &CancellationToken::new(),
            )
            .await
            .expect("set viewed"),
        None
    );

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let mut provider = ReadProvider::new();
    Arc::get_mut(&mut provider).expect("unique").viewed_stale = true;
    let _registration = service.register(provider).expect("register");
    let _subscription = service.watch(&reference, Arc::new(|_| {}), WatchOptions::default(), 0);
    service.poll_due(&CancellationToken::new(), 0).await;
    let failure = service
        .set_viewed(
            &reference,
            &ForgeViewedRequest {
                path: "src/lib.rs".to_owned(),
                viewed: false,
                head_sha: "abc".to_owned(),
            },
            &CancellationToken::new(),
        )
        .await
        .expect("set viewed")
        .expect("failure");
    assert_eq!(failure.code, ActionFailureCode::Stale);
    assert!(service.next_due().is_some_and(|due| due > 1_000_000));
}

#[tokio::test]
async fn a_provider_without_viewed_marks_refuses() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    let reference = reference_at(1, "fake.test");
    assert_eq!(
        service
            .viewed_files(&reference, "abc", &CancellationToken::new())
            .await
            .expect("viewed files"),
        None
    );
    assert_eq!(
        service
            .set_viewed(
                &reference,
                &ForgeViewedRequest {
                    path: "src/lib.rs".to_owned(),
                    viewed: true,
                    head_sha: "abc".to_owned(),
                },
                &CancellationToken::new(),
            )
            .await
            .expect("set viewed")
            .expect("failure")
            .message,
        "This provider keeps no viewed marks"
    );
}

#[tokio::test]
async fn reads_a_change_request_description() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let description = service
        .read_description(&reference_at(1, "fake.test"), &CancellationToken::new())
        .await
        .expect("description");
    let ReadResult::Value(description) = description else {
        panic!("value");
    };
    assert_eq!(description.body, "Changes things.");
    assert_eq!(description.labels[0].name, "ready");
    assert_eq!(description.images["attachment://a"], "https://fake.test/a");

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    let refused = service
        .read_description(&reference_at(1, "fake.test"), &CancellationToken::new())
        .await
        .expect("description");
    let ReadResult::Failure(refused) = refused else {
        panic!("failure");
    };
    assert_eq!(refused.code, "unsupported");
    assert_eq!(refused.message, "This provider does not read descriptions");
}

#[tokio::test]
async fn reads_change_request_activity() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let activity = service
        .read_activity(&reference_at(1, "fake.test"), &CancellationToken::new())
        .await
        .expect("activity");
    let ReadResult::Value(activity) = activity else {
        panic!("value");
    };
    assert_eq!(activity.items.len(), 2);
    assert!(activity.viewer_can_comment);
    assert_eq!(
        activity.items[0].kind,
        ChangeRequestActivityKind::Comment {
            body: "Looks good".to_owned(),
            url: None,
        }
    );
    let wire = serde_json::to_value(&activity.items[0]).expect("wire");
    assert_eq!(wire["kind"], "comment");
    assert_eq!(wire["body"], "Looks good");
    assert_eq!(wire["actor"]["login"], "Owner");

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    let refused = service
        .read_activity(&reference_at(1, "fake.test"), &CancellationToken::new())
        .await
        .expect("activity");
    let ReadResult::Failure(refused) = refused else {
        panic!("failure");
    };
    assert_eq!(refused.message, "This provider does not read activity");
}

#[tokio::test]
async fn reads_and_writes_review_threads() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let reference = reference_at(1, "fake.test");
    let data = service
        .read_review(&reference, "abc", &CancellationToken::new())
        .await
        .expect("read review");
    let ReadResult::Value(data) = data else {
        panic!("value");
    };
    assert_eq!(data.head_sha, "abc");
    assert_eq!(data.threads[0].path, "src/lib.rs");
    assert_eq!(data.threads[0].comments[0].body, "Please change this");
    assert_eq!(
        data.threads[0].current.as_ref().expect("anchor").commit,
        "abc"
    );
    let write = ForgeReviewWrite {
        head_sha: "abc".to_owned(),
        kind: ForgeReviewWriteKind::Reply {
            thread: "t1".to_owned(),
            body: "Done".to_owned(),
            pending: false,
        },
    };
    let result = service
        .write_review(&reference, &write, &CancellationToken::new())
        .await
        .expect("write review");
    assert!(result.ok);
    let wire = serde_json::to_value(&write).expect("wire");
    assert_eq!(wire["kind"], "reply");
    assert_eq!(wire["headSha"], "abc");
    assert_eq!(wire["thread"], "t1");

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let mut provider = ReadProvider::new();
    Arc::get_mut(&mut provider)
        .expect("unique")
        .review_write_stale = true;
    let _registration = service.register(provider).expect("register");
    let _subscription = service.watch(&reference, Arc::new(|_| {}), WatchOptions::default(), 0);
    service.poll_due(&CancellationToken::new(), 0).await;
    let result = service
        .write_review(&reference, &write, &CancellationToken::new())
        .await
        .expect("write review");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Stale));
    assert!(service.next_due().is_some_and(|due| due > 1_000_000));
}

#[tokio::test]
async fn a_provider_without_review_support_refuses() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    let reference = reference_at(1, "fake.test");
    let read = service
        .read_review(&reference, "abc", &CancellationToken::new())
        .await
        .expect("read review");
    let ReadResult::Failure(read) = read else {
        panic!("read");
    };
    assert_eq!(read.message, "This provider does not support review reads");
    let result = service
        .write_review(
            &reference,
            &ForgeReviewWrite {
                head_sha: "abc".to_owned(),
                kind: ForgeReviewWriteKind::DeleteComment {
                    comment: "c1".to_owned(),
                },
            },
            &CancellationToken::new(),
        )
        .await
        .expect("write review");
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Unsupported));
    assert_eq!(
        result.message.as_deref(),
        Some("This provider does not support review writes")
    );
}

#[tokio::test]
async fn adds_comments_compares_commits_and_names_merge_bases() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let reference = reference_at(1, "fake.test");
    let cancellation = CancellationToken::new();
    assert_eq!(
        service
            .add_comment(&reference, "Thanks", &cancellation)
            .await
            .expect("comment"),
        None
    );
    assert_eq!(
        service
            .compare(&reference, "base", "head", &cancellation)
            .await
            .expect("compare"),
        ReadResult::Value("compare-patch".to_owned())
    );
    assert_eq!(
        service
            .merge_base(&reference, "base", "head", &cancellation)
            .await
            .expect("merge base"),
        ReadResult::Value("base0".to_owned())
    );

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    assert_eq!(
        service
            .add_comment(&reference, "Thanks", &cancellation)
            .await
            .expect("comment")
            .expect("failure")
            .message,
        "This provider adds no comments"
    );
    let compare = service
        .compare(&reference, "base", "head", &cancellation)
        .await
        .expect("compare");
    let ReadResult::Failure(compare) = compare else {
        panic!("compare failure");
    };
    assert_eq!(compare.code, "unavailable");
    assert_eq!(compare.message, "This provider does not read commits");
    let merge_base = service
        .merge_base(&reference, "base", "head", &cancellation)
        .await
        .expect("merge base");
    let ReadResult::Failure(merge_base) = merge_base else {
        panic!("merge base failure");
    };
    assert_eq!(merge_base.code, "unsupported");
    assert_eq!(
        merge_base.message,
        "This provider does not name merge bases"
    );
}

#[tokio::test]
async fn submits_a_review() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(ReadProvider::new()).expect("register");
    let request = ForgeReviewRequest {
        head_sha: "abc".to_owned(),
        kind: ForgeReviewRequestKind::Review {
            event: ForgeReviewEvent::Approve,
            body: "LGTM".to_owned(),
            comments: Vec::new(),
        },
    };
    let result = service
        .submit_review(
            &reference_at(1, "fake.test"),
            &request,
            &CancellationToken::new(),
        )
        .await
        .expect("submit");
    assert!(result.ok);
    assert_eq!(result.url.as_deref(), Some("https://fake.test/review/1"));
    let wire = serde_json::to_value(&request).expect("wire");
    assert_eq!(wire["kind"], "review");
    assert_eq!(wire["event"], "approve");
    assert_eq!(wire["headSha"], "abc");

    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let _registration = service.register(PollProvider::new(5)).expect("register");
    let result = service
        .submit_review(
            &reference_at(1, "fake.test"),
            &request,
            &CancellationToken::new(),
        )
        .await
        .expect("submit");
    assert!(!result.ok);
    assert_eq!(result.code, Some(ReviewWriteFailureCode::Unsupported));
    assert_eq!(
        result.message.as_deref(),
        Some("This provider does not support review submission")
    );
}

#[tokio::test]
async fn announces_provider_and_review_changes() {
    let service = Arc::new(ForgeService::new(ForgeConfig::default()).expect("service"));
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let _panic = service.subscribe_events(Arc::new(|_| panic!("listener blew up")));
    let unsubscribe = service.subscribe_events(Arc::new(move |event| {
        sink.lock().expect("events").push(event.clone());
    }));
    let registration = service.register(ReadProvider::new()).expect("register");
    assert_eq!(
        received.lock().expect("events")[0],
        ForgeEvent::ProvidersChanged {
            forge: Forge::GitHub
        }
    );
    let reference = reference_at(1, "fake.test");
    service
        .write_review(
            &reference,
            &ForgeReviewWrite {
                head_sha: "abc".to_owned(),
                kind: ForgeReviewWriteKind::Resolve {
                    thread: "t1".to_owned(),
                    resolved: true,
                },
            },
            &CancellationToken::new(),
        )
        .await
        .expect("write");
    service
        .submit_review(
            &reference,
            &ForgeReviewRequest {
                head_sha: "abc".to_owned(),
                kind: ForgeReviewRequestKind::Comment {
                    comment: ForgeLineComment {
                        path: "src/lib.rs".to_owned(),
                        side: DiffSide::Right,
                        start_line: 1,
                        end_line: 1,
                        body: "Nit".to_owned(),
                    },
                },
            },
            &CancellationToken::new(),
        )
        .await
        .expect("submit");
    service
        .set_viewed(
            &reference,
            &ForgeViewedRequest {
                path: "src/lib.rs".to_owned(),
                viewed: true,
                head_sha: "abc".to_owned(),
            },
            &CancellationToken::new(),
        )
        .await
        .expect("viewed");
    let events = received.lock().expect("events").clone();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events[1],
        ForgeEvent::ReviewChanged {
            reference: reference.clone(),
            change: ForgeReviewChange::Write {
                write: "resolve".to_owned(),
                head_sha: "abc".to_owned(),
            },
        }
    );
    assert_eq!(
        events[2],
        ForgeEvent::ReviewChanged {
            reference: reference.clone(),
            change: ForgeReviewChange::Submit {
                head_sha: "abc".to_owned(),
            },
        }
    );
    assert_eq!(
        events[3],
        ForgeEvent::ReviewChanged {
            reference: reference.clone(),
            change: ForgeReviewChange::Viewed {
                path: "src/lib.rs".to_owned(),
                viewed: true,
                head_sha: "abc".to_owned(),
            },
        }
    );
    let wire = serde_json::to_value(&events[1]).expect("wire");
    assert_eq!(wire["kind"], "review-changed");
    assert_eq!(wire["change"]["kind"], "write");
    assert_eq!(wire["change"]["write"], "resolve");
    unsubscribe();
    registration.replace(ReadProvider::new()).expect("replace");
    assert_eq!(received.lock().expect("events").len(), 4);
}
