//! The change-request facts identities and cadence read.
//!
//! Subset of `packages/experimental/forge/src/types.ts`.

use serde::Serialize;

/// One code host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    GitHub,
    GitLab,
    Gitea,
}

impl Forge {
    /// Lowercase family name, as providers and repositories spell it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Gitea => "gitea",
        }
    }
}

impl std::fmt::Display for Forge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// What a family's hosts call a change request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangeRequestNoun {
    /// GitHub-style pull request.
    PullRequest,
    /// GitLab-style merge request.
    MergeRequest,
}

/// How readers name a forge family and its change requests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeDescription {
    /// Family name.
    pub forge: Forge,
    /// Product name, such as `GitHub`.
    pub label: String,
    /// What the hosts call a change request.
    pub change_request_noun: ChangeRequestNoun,
}

/// How a merge enters the base branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    /// Merge commit.
    Merge,
    /// Squash the commits.
    Squash,
    /// Rebase the commits.
    Rebase,
}

/// How an update brings the base branch into the head branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BranchUpdateMethod {
    /// Merge commit.
    Merge,
    /// Rebase.
    Rebase,
}

/// A merge confirmed for one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
    /// How the commits enter the base branch.
    pub method: MergeMethod,
    /// Head commit the user confirmed; the merge is refused once it moves.
    pub head_sha: String,
}

/// A rerun of the failed checks of one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeRerunRequest {
    /// Head commit whose checks the user saw.
    pub head_sha: String,
}

/// How an action did not finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionFailureCode {
    /// Credentials are missing or rejected.
    Unauthenticated,
    /// The head moved past the confirmed commit.
    Stale,
    /// The host refused or could not be reached, so nothing changed.
    Failed,
    /// The request reached the host but its outcome is unknown.
    Unknown,
}

/// A branch update confirmed for one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchUpdateRequest {
    /// How the base branch comes into the head branch.
    pub method: BranchUpdateMethod,
    /// Head commit the user confirmed.
    pub head_sha: String,
}

/// Turning automatic merge on at one head, or off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMergeRequest {
    /// Whether to turn it on.
    pub enabled: bool,
    /// Merge method while enabling.
    pub method: Option<MergeMethod>,
    /// Head commit the user confirmed while enabling.
    pub head_sha: Option<String>,
}

/// Whether a reviewer is an account, a bot, or a team.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewerKind {
    /// A person's account.
    User,
    /// A bot or app account.
    Bot,
    /// A team, whose login is `organization/slug`.
    Team,
}

/// One reviewer requested by kind and login.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReviewerRef {
    /// Reviewer kind.
    pub kind: ReviewerKind,
    /// Login, or `organization/slug` for a team.
    pub login: String,
}

/// Reviewers to ask for a review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeReviewersRequest {
    /// Reviewers to ask.
    pub reviewers: Vec<ReviewerRef>,
}

/// One account a review can be requested from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeReviewerCandidate {
    /// Login as the host spells it.
    pub login: String,
    /// Display name, when the account shows one.
    pub name: Option<String>,
    /// Avatar image URL, when the host reports one.
    pub avatar_url: Option<String>,
    /// Whether the host suggests the account for this change request.
    pub suggested: bool,
}

/// The candidate listing, or why the host did not list any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewerCandidates {
    /// The listed accounts.
    Listed(Vec<ForgeReviewerCandidate>),
    /// A provider or host failure.
    Failure(crate::watch::ForgeFailure),
}

/// One commit of a change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeCommit {
    /// Full commit object name.
    pub sha: String,
    /// First parent, or `None` for a root commit.
    pub parent: Option<String>,
    /// First line of the commit message.
    pub title: String,
    /// Author name or login as the host reports it.
    pub author: Option<String>,
    /// ISO 8601 time the commit was authored.
    pub authored_at: String,
}

/// The commits of a change request at one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeCommitList {
    /// Head commit the list was read at.
    pub head_sha: String,
    /// Commits oldest first, ending with the head unless truncated.
    pub commits: Vec<ForgeCommit>,
    /// Whether more commits exist than listed.
    pub truncated: bool,
}

/// Aggregate review outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewDecision {
    /// Approved.
    Approved,
    /// Changes requested.
    ChangesRequested,
    /// A review is required.
    ReviewRequired,
    /// No decision.
    None,
}

/// Outcome of a reviewer's latest submitted review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewVerdict {
    /// Approved.
    Approved,
    /// Changes requested.
    ChangesRequested,
    /// Commented only.
    Commented,
    /// Dismissed.
    Dismissed,
}

/// An account shown on a change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeCommentAuthor {
    /// Login as the host spells it.
    pub login: String,
    /// Avatar image URL.
    pub avatar_url: Option<String>,
    /// Whether the account is an app or bot.
    pub bot: bool,
}

/// A repository without its family, named in a viewer query.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RepositoryName {
    /// Owner or namespace.
    pub owner: String,
    /// Repository name.
    pub name: String,
}

/// A viewer list of open change requests involving the signed-in user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForgeViewerFilter {
    /// The user or a team the user belongs to is asked to review.
    ReviewRequested,
    /// The user is the author.
    Authored,
    /// The user is involved in another way.
    Involved,
}

impl ForgeViewerFilter {
    /// The wire token.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReviewRequested => "review-requested",
            Self::Authored => "authored",
            Self::Involved => "involved",
        }
    }
}

/// Hosts and lists a provider reads for the signed-in user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeViewerCapability {
    /// Host names the provider lists on.
    pub hosts: Vec<String>,
    /// Lists the provider reads.
    pub filters: std::collections::BTreeSet<ForgeViewerFilter>,
    /// Most change requests one read returns.
    pub max_items: usize,
}

/// A registered provider's viewer lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeViewerSource {
    /// Family.
    pub forge: Forge,
    /// Hosts.
    pub hosts: Vec<String>,
    /// Lists.
    pub filters: std::collections::BTreeSet<ForgeViewerFilter>,
    /// Most items per read.
    pub max_items: usize,
}

/// One viewer-list read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeViewerQuery {
    /// Host to read on.
    pub host: String,
    /// List to read.
    pub filter: ForgeViewerFilter,
    /// One repository to read, or `None` for every repository on the host.
    pub repository: Option<RepositoryName>,
    /// Most change requests to return.
    pub limit: usize,
}

/// The signed-in user's latest review of a change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestViewerReview {
    /// Outcome.
    pub verdict: ReviewVerdict,
    /// Commit reviewed.
    pub reviewed_sha: Option<String>,
}

/// The review request that asks the signed-in user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ViewerRequest {
    /// Team login when a team request covers the user.
    pub team: Option<String>,
}

/// One change request in a viewer list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestSummary {
    /// Change request.
    #[serde(rename = "ref")]
    pub reference: ChangeRequestRef,
    /// Web page.
    pub url: String,
    /// Title.
    pub title: String,
    /// Whether it is a draft.
    pub draft: bool,
    /// Author.
    pub author: Option<ForgeCommentAuthor>,
    /// Head commit.
    pub head_sha: String,
    /// Combined checks.
    pub checks_rollup: ChecksRollup,
    /// Aggregate review outcome.
    pub review_decision: ReviewDecision,
    /// The signed-in user's latest review.
    pub viewer_review: Option<ChangeRequestViewerReview>,
    /// The review request covering the user.
    pub viewer_request: Option<ViewerRequest>,
    /// ISO 8601 time of the host's last update.
    pub updated_at: String,
}

/// One page of a viewer list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeViewerList {
    /// Login the provider read as.
    pub viewer: String,
    /// Change requests, most recently updated first.
    pub items: Vec<ChangeRequestSummary>,
    /// Number of change requests in the whole list.
    pub total: usize,
}

/// One kind of change-request activity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ChangeRequestActivityKind {
    /// A comment in the conversation.
    Comment {
        /// Markdown source.
        body: String,
        /// Web page of the comment.
        url: Option<String>,
    },
    /// A submitted review.
    Review {
        /// Review outcome.
        verdict: ReviewVerdict,
        /// Markdown source of the review body.
        body: String,
        /// Number of inline comments left.
        comments: u64,
        /// Web page of the review.
        url: Option<String>,
    },
    /// A commit added to the change request.
    Commit {
        /// Object name, possibly abbreviated.
        sha: String,
        /// First line of the message.
        title: String,
    },
    /// The change request merged.
    Merged,
    /// The change request closed.
    Closed,
    /// The change request reopened.
    Reopened,
    /// The change request became ready for review.
    ReadyForReview,
    /// The change request converted to a draft.
    ConvertedToDraft,
    /// The head branch was force-pushed.
    ForcePushed,
    /// Automatic merge was enabled.
    AutoMergeEnabled,
    /// Automatic merge was disabled.
    AutoMergeDisabled,
    /// A review was requested.
    ReviewRequested {
        /// Reviewer as the host spells it.
        reviewer: Option<String>,
    },
    /// The change request was renamed.
    Renamed {
        /// Previous title.
        from: String,
        /// New title.
        to: String,
    },
    /// A record the host words itself.
    Other {
        /// Host-provided text.
        text: String,
    },
}

/// One entry of a change request's activity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestActivityItem {
    /// ISO 8601 time of the entry.
    pub at: String,
    /// Account the entry is by.
    pub actor: Option<ForgeCommentAuthor>,
    /// The entry.
    #[serde(flatten)]
    pub kind: ChangeRequestActivityKind,
}

/// The activity of a change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestActivity {
    /// Entries oldest first.
    pub items: Vec<ChangeRequestActivityItem>,
    /// Whether older entries exist than listed.
    pub truncated: bool,
    /// Whether the signed-in user can add a comment.
    pub viewer_can_comment: bool,
}

/// One label of a change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChangeRequestLabel {
    /// Name as the host spells it.
    pub name: String,
    /// Six-digit hexadecimal color without `#`.
    pub color: Option<String>,
}

/// Side of a diff a line numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DiffSide {
    /// Old side.
    #[serde(rename = "L")]
    Left,
    /// New side.
    #[serde(rename = "R")]
    Right,
}

/// Consecutive lines on one side of a diff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeAnchor {
    /// Commit whose file the side numbers.
    pub commit: String,
    /// First line, inclusive.
    pub start_line: u64,
    /// Last line, inclusive.
    pub end_line: u64,
}

/// One inline comment addressed to the old or new side of a diff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeLineComment {
    /// Repository-relative path.
    pub path: String,
    /// Diff side.
    pub side: DiffSide,
    /// First line, inclusive.
    pub start_line: u64,
    /// Last line, inclusive.
    pub end_line: u64,
    /// Markdown source.
    pub body: String,
}

/// One comment of a review thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeReviewComment {
    /// Host identity.
    pub id: String,
    /// Author.
    pub author: Option<ForgeCommentAuthor>,
    /// Markdown source.
    pub body: String,
    /// ISO 8601 creation time.
    pub created_at: String,
    /// Whether it belongs to the signed-in user's unsubmitted review.
    pub pending: bool,
    /// Web page.
    pub url: Option<String>,
    /// Whether the user can edit the comment.
    pub viewer_can_edit: bool,
    /// Whether the user can delete the comment.
    pub viewer_can_delete: bool,
}

/// Whether a review thread is on lines or a whole file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewSubject {
    /// Lines.
    Line,
    /// Whole file.
    File,
}

/// One review thread on a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeReviewThread {
    /// Host identity.
    pub id: String,
    /// Repository-relative path.
    pub path: String,
    /// Diff side.
    pub side: DiffSide,
    /// Line or file thread.
    pub subject: ReviewSubject,
    /// Lines at the read's head, when still placed.
    pub current: Option<ForgeAnchor>,
    /// Lines where the thread was written.
    pub original: Option<ForgeAnchor>,
    /// Host-recorded diff hunk.
    pub diff_hunk: Option<String>,
    /// Whether it is resolved.
    pub resolved: bool,
    /// Whether the user can reply.
    pub viewer_can_reply: bool,
    /// Whether the user can resolve or unresolve it.
    pub viewer_can_resolve: bool,
    /// Comments oldest first.
    pub comments: Vec<ForgeReviewComment>,
}

/// The signed-in user's unsubmitted review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgePendingReview {
    /// Host identity.
    pub id: String,
    /// Number of comments it holds.
    pub comments: u64,
}

/// Decision a submitted review records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForgeReviewEvent {
    /// Comment only.
    Comment,
    /// Approve.
    Approve,
    /// Request changes.
    RequestChanges,
}

/// Review threads at one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeReviewData {
    /// Head commit read.
    pub head_sha: String,
    /// Login the provider read as.
    pub viewer: Option<String>,
    /// Threads in host order.
    pub threads: Vec<ForgeReviewThread>,
    /// Whether more threads exist.
    pub truncated: bool,
    /// The user's pending review.
    pub pending_review: Option<ForgePendingReview>,
    /// Whether the user can review.
    pub viewer_can_review: bool,
    /// Decisions the user may record.
    pub review_events: Vec<ForgeReviewEvent>,
}

/// One write to the review threads or pending review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeReviewWrite {
    /// Head commit the user saw.
    pub head_sha: String,
    /// The write.
    #[serde(flatten)]
    pub kind: ForgeReviewWriteKind,
}

/// The kind of one review write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ForgeReviewWriteKind {
    /// Reply to a thread.
    Reply {
        /// Thread identity.
        thread: String,
        /// Markdown source.
        body: String,
        /// Whether the reply joins the pending review.
        pending: bool,
    },
    /// Resolve or unresolve a thread.
    Resolve {
        /// Thread identity.
        thread: String,
        /// Whether it becomes resolved.
        resolved: bool,
    },
    /// Replace a comment's text.
    EditComment {
        /// Comment identity.
        comment: String,
        /// Markdown source.
        body: String,
    },
    /// Delete a comment.
    DeleteComment {
        /// Comment identity.
        comment: String,
    },
    /// Add a comment to the pending review.
    AddPending {
        /// The comment.
        comment: ForgeLineComment,
    },
    /// Submit the pending review.
    SubmitPending {
        /// Review identity.
        review: String,
        /// Decision.
        event: ForgeReviewEvent,
        /// Markdown source.
        body: String,
    },
    /// Discard the pending review.
    DiscardPending {
        /// Review identity.
        review: String,
    },
}

/// A review write's failure class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewWriteFailureCode {
    /// The provider cannot write reviews.
    Unsupported,
    /// The head moved.
    Stale,
    /// The host refused.
    Failed,
    /// The outcome is unknown.
    Unknown,
}

/// Result of one review write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeReviewWriteResult {
    /// Whether the host took the write.
    pub ok: bool,
    /// Failure class when not ok.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<ReviewWriteFailureCode>,
    /// Failure message when not ok.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// One publication of a comment or a completed review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeReviewRequest {
    /// Commit the user reviewed.
    pub head_sha: String,
    /// The publication.
    #[serde(flatten)]
    pub kind: ForgeReviewRequestKind,
}

/// The kind of one review publication.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ForgeReviewRequestKind {
    /// A single published comment.
    Comment {
        /// The comment.
        comment: ForgeLineComment,
    },
    /// A completed review.
    Review {
        /// Decision.
        event: ForgeReviewEvent,
        /// Markdown source.
        body: String,
        /// Inline comments.
        comments: Vec<ForgeLineComment>,
    },
}

/// Result of one review publication.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeReviewResult {
    /// Whether the host took the publication.
    pub ok: bool,
    /// Published review URL, when taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Failure class when not taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<ReviewWriteFailureCode>,
    /// Failure message when not taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The description of a change request as its author wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestDescription {
    /// Markdown source, possibly containing raw HTML.
    pub body: String,
    /// Labels in host order.
    pub labels: Vec<ChangeRequestLabel>,
    /// Whether more labels exist than listed.
    pub labels_truncated: bool,
    /// Private image addresses mapped to loadable addresses.
    pub images: std::collections::BTreeMap<String, String>,
    /// ISO 8601 expiry of the image addresses.
    pub images_expire_at: Option<String>,
    /// ISO 8601 creation time.
    pub created_at: String,
}

/// The signed-in user's review progress on one changed file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeViewedState {
    /// Viewed.
    Viewed,
    /// Not viewed.
    Unviewed,
    /// Changed after it was marked viewed.
    Dismissed,
}

/// Viewed marks on the files of a change request at one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeViewedFiles {
    /// Head commit the marks were read at.
    pub head_sha: String,
    /// State by repository-relative path.
    pub files: std::collections::BTreeMap<String, ForgeViewedState>,
    /// Whether more files exist than listed.
    pub truncated: bool,
}

/// A viewed mark to set or clear at one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeViewedRequest {
    /// Repository-relative path.
    pub path: String,
    /// Whether the file is viewed.
    pub viewed: bool,
    /// Head commit the user saw.
    pub head_sha: String,
}

/// Why an action did not finish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeActionFailure {
    /// Failure class.
    pub code: ActionFailureCode,
    /// Human-readable cause.
    pub message: String,
}

/// Whether a provider can reach a host with current credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadinessState {
    /// The provider can read and write.
    Ready,
    /// Sign-in is needed.
    Unauthenticated,
    /// The tool is missing or the host is unreachable.
    Unavailable,
}

/// Sign-in command offered while unauthenticated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeSignIn {
    /// Shell command run on the host.
    pub command: String,
}

/// Provider readiness for one host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForgeReadiness {
    /// Current state.
    pub state: ReadinessState,
    /// Human-readable detail; `None` when ready.
    pub message: Option<String>,
    /// Sign-in command while unauthenticated.
    pub sign_in: Option<ForgeSignIn>,
}

/// A repository on one code host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RepositoryRef {
    /// Code host.
    pub forge: Forge,
    /// Host name the repository is served from.
    pub host: String,
    /// Owner or group.
    pub owner: String,
    /// Repository name.
    pub name: String,
}

/// One change request on a repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChangeRequestRef {
    /// Repository.
    pub repository: RepositoryRef,
    /// Change-request number.
    pub number: u64,
}

/// Lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeRequestState {
    Open,
    Closed,
    Merged,
}

/// Whether the host can merge the change request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mergeability {
    Mergeable,
    Conflicting,
    Unknown,
}

/// State of one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckState {
    /// Waiting in a queue.
    Queued,
    /// Running.
    InProgress,
    /// Succeeded.
    Success,
    /// Failed.
    Failure,
    /// Cancelled.
    Cancelled,
    /// Skipped.
    Skipped,
    /// Waiting for a decision.
    Pending,
    /// Completed with a neutral outcome.
    Neutral,
    /// A state this port does not recognize.
    Unknown,
}

/// Pointer to the Actions run that produced a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckRerun {
    /// Actions run database id.
    pub database_id: u64,
}

/// One check of the head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestCheck {
    /// Check name.
    pub name: String,
    /// State.
    pub state: CheckState,
    /// Details page.
    pub url: Option<String>,
    /// Workflow name.
    pub workflow: Option<String>,
    /// ISO 8601 start.
    pub started_at: Option<String>,
    /// ISO 8601 completion.
    pub completed_at: Option<String>,
    /// Actions run that can be rerun.
    pub rerun: Option<CheckRerun>,
}

/// One account asked to review, or one that reviewed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestReviewer {
    /// Account kind.
    pub kind: ReviewerKind,
    /// Login, or `organization/slug` for a team.
    pub login: String,
    /// Avatar image URL.
    pub avatar_url: Option<String>,
    /// Whether the account is currently requested.
    pub requested: bool,
    /// Whether the request is a code-owner request.
    pub code_owner: bool,
    /// Latest review outcome, when it reviewed.
    pub verdict: Option<ReviewVerdict>,
    /// Commit reviewed.
    pub reviewed_sha: Option<String>,
}

/// Automatic merge currently enabled on a change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestAutoMerge {
    /// Merge method.
    pub method: MergeMethod,
    /// Account that enabled it.
    pub enabled_by: Option<String>,
}

/// Whether a closing issue is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ClosingIssueState {
    /// Open.
    Open,
    /// Closed.
    Closed,
}

/// An issue this change request closes when merged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ClosingIssue {
    /// Repository of the issue.
    pub repository: RepositoryRef,
    /// Issue number.
    pub number: u64,
    /// Title.
    pub title: String,
    /// State.
    pub state: ClosingIssueState,
    /// Web page.
    pub url: String,
}

/// Combined state of the change request's checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksRollup {
    /// No checks configured.
    None,
    /// Checks are running.
    Pending,
    Success,
    Failure,
}

/// The complete change request a snapshot poll reads.
///
/// Port subset of `ChangeRequestSnapshot`: the identity, state, branch, and
/// count facts used by cadence and by the first update a watcher receives;
/// review, check, merge-rule, and issue details are later units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestSnapshot {
    /// Change request.
    #[serde(rename = "ref")]
    pub reference: ChangeRequestRef,
    /// Web page of the change request.
    pub url: String,
    /// Title as the author wrote it.
    pub title: String,
    /// Lifecycle state.
    pub state: ChangeRequestState,
    /// Whether the author marked it as a draft.
    pub draft: bool,
    /// Author login, when the host shows it.
    pub author: Option<String>,
    /// Branch carrying the proposed commits.
    pub head_branch: String,
    /// Commit object name at the head.
    pub head_sha: String,
    /// Branch the change request merges into.
    pub base_branch: String,
    /// Base commit recorded with `headSha`, when the host reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    /// Lines added.
    pub additions: u64,
    /// Lines deleted.
    pub deletions: u64,
    /// Merge conflict status.
    pub mergeability: Mergeability,
    /// Aggregate review outcome.
    pub review_decision: ReviewDecision,
    /// Combined check outcome.
    pub checks_rollup: ChecksRollup,
    /// Number of unresolved review threads.
    pub unresolved_threads: u64,
    /// ISO 8601 time of the host's last update.
    pub updated_at: String,
    /// ISO 8601 close time.
    pub closed_at: Option<String>,
    /// Whether the viewer may merge now.
    pub merge_ready: bool,
    /// Merge methods the repository allows.
    pub merge_methods: Vec<MergeMethod>,
    /// Automatic merge, when enabled.
    pub auto_merge: Option<ChangeRequestAutoMerge>,
    /// Branch-update methods offered.
    pub branch_updates: Vec<BranchUpdateMethod>,
    /// Requested and reviewing accounts.
    pub reviewers: Vec<ChangeRequestReviewer>,
    /// Whether more reviewers exist.
    pub reviewers_truncated: bool,
    /// Whether the viewer may request reviews.
    pub can_request_reviews: bool,
    /// Checks of the head commit.
    pub checks: Vec<ChangeRequestCheck>,
    /// Whether the check list is incomplete.
    pub checks_truncated: bool,
    /// Whether the viewer may rerun checks.
    pub can_rerun_checks: bool,
    /// Whether the thread count is incomplete.
    pub threads_truncated: bool,
    /// Issues closed when merged.
    pub closing_issues: Vec<ClosingIssue>,
    /// Whether more closing issues exist.
    pub closing_issues_truncated: bool,
}

impl ChangeRequestSnapshot {
    /// The brief facts cadence reads.
    #[must_use]
    pub fn brief(&self) -> ChangeRequestBrief {
        ChangeRequestBrief {
            state: self.state,
            mergeability: self.mergeability,
            checks_rollup: self.checks_rollup,
        }
    }
}

/// The facts cadence reads from a brief or snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ChangeRequestBrief {
    /// Lifecycle state.
    pub state: ChangeRequestState,
    /// Mergeability.
    pub mergeability: Mergeability,
    /// Checks rollup.
    #[serde(rename = "checksRollup")]
    pub checks_rollup: ChecksRollup,
}
