//! Forge change-request identities and watch polling cadence.
//!
//! Ports `packages/experimental/forge/src/{keys,schedule}.ts`. The watch
//! service, provider bridge, briefs, and UI are later units.

#![forbid(unsafe_code)]

mod events;
mod fetch;
mod keys;
mod poll;
mod registry;
mod schedule;
mod service;
mod watch;

pub use events::{ForgeEvent, ForgeEvents, ForgeListener, ForgeReviewChange, ForgeUnsubscribe};
pub use fetch::{StatusLevel, batch_size, lane_of, level_of, parts_of, wait_of};
pub use keys::change_request_key;
pub use poll::poll_once;
pub use registry::{
    BriefListener, KnownState, SnapshotListener, WatchOptions, WatchRegistry, WatchSubscription,
    known_state,
};
pub use schedule::{PollIntervals, backoff_delay, next_poll_delay};
pub use service::{
    ForgeAction, ForgeConfig, ForgeConfigError, ForgeError, ForgeProvider, ForgeRegistration,
    ForgeService, MAX_TIMER_DELAY_MS, ReadResult,
};
pub use types::{
    ActionFailureCode, AutoMergeRequest, BranchUpdateMethod, BranchUpdateRequest,
    ChangeRequestActivity, ChangeRequestActivityItem, ChangeRequestActivityKind,
    ChangeRequestAutoMerge, ChangeRequestBrief, ChangeRequestCheck, ChangeRequestDescription,
    ChangeRequestLabel, ChangeRequestNoun, ChangeRequestRef, ChangeRequestReviewer,
    ChangeRequestSnapshot, ChangeRequestState, ChangeRequestSummary, ChangeRequestViewerReview,
    CheckRerun, CheckState, ChecksRollup, ClosingIssue, ClosingIssueState, DiffSide, Forge,
    ForgeActionFailure, ForgeAnchor, ForgeCommentAuthor, ForgeCommit, ForgeCommitList,
    ForgeDescription, ForgeLineComment, ForgePendingReview, ForgeReadiness, ForgeRerunRequest,
    ForgeReviewComment, ForgeReviewData, ForgeReviewEvent, ForgeReviewRequest,
    ForgeReviewRequestKind, ForgeReviewResult, ForgeReviewThread, ForgeReviewWrite,
    ForgeReviewWriteKind, ForgeReviewWriteResult, ForgeReviewerCandidate, ForgeReviewersRequest,
    ForgeSignIn, ForgeViewedFiles, ForgeViewedRequest, ForgeViewedState, ForgeViewerCapability,
    ForgeViewerFilter, ForgeViewerList, ForgeViewerQuery, ForgeViewerSource, MergeMethod,
    MergeRequest, Mergeability, ReadinessState, RepositoryName, RepositoryRef, ReviewDecision,
    ReviewSubject, ReviewVerdict, ReviewWriteFailureCode, ReviewerCandidates, ReviewerKind,
    ReviewerRef, ViewerRequest,
};
pub use watch::{
    ChangeRequestBriefUpdate, ChangeRequestUpdate, ForgeFailure, WatchState, settle_brief,
    settle_failure, settle_failure_at, settle_snapshot,
};

mod types;

#[cfg(test)]
mod tests;
