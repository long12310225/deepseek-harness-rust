//! GitLab remote/merge-request URLs and provider configuration.
//!
//! Ports `packages/experimental/forge-gitlab/src/urls.ts` and the `Config`
//! validation of its `index.ts`.

#![forbid(unsafe_code)]

mod activity;
mod api;
mod commands;
mod commits;
mod config;
mod description;
mod diff;
mod glab;
mod overview;
mod pool;
mod position;
mod provider;
mod review;
mod status;
mod urls;
mod viewer;
mod writes;

pub use activity::{
    ACTIVITY_PAGE, ACTIVITY_QUERY, ActivityNote, note_entries, read_activity,
    with_listed_commit_names,
};
pub use api::{ApiPage, GitLabApi, MutationOutcome, QUERY_LIMIT, WriteResult, failure_of};
pub use commands::{
    CommandArguments, CommandContract, CommandKind, CommandSelection, GitLabCommandRule,
    gitlab_command_rule, lookup as command_lookup, rule_options, select, select_api_merge_request,
    select_merge_request,
};
pub use commits::{PAGE as COMMITS_PAGE, read_commits};
pub use config::{DEFAULT_GLAB_COMMAND, DEFAULT_HOST, GitLabConfig, GitLabConfigError};
pub use description::{
    DESCRIPTION_QUERY, LABELS as DESCRIPTION_LABELS, PROJECT_ID, read_description,
    with_upload_addresses,
};
pub use diff::{
    DiffFile, DiffVersion, compare_patch, file_text_of, is_commit, merge_base_of, newest_version,
    version_files, version_patch,
};
pub use glab::{CliGlab, GlabConfig, GlabError, GlabOutput, GlabRunner, REDIRECTING, run_glab};
pub use overview::{
    AUTO_MERGE_MUTATION, CANDIDATES as OVERVIEW_CANDIDATES, CANDIDATES_QUERY, REREVIEW_MUTATION,
    REVIEWERS as OVERVIEW_REVIEWERS, REVIEWERS_QUERY, SET_REVIEWERS_MUTATION,
    git_lab_reviewer_candidates, request_gitlab_reviews, rerun_gitlab_checks,
    set_gitlab_auto_merge, update_gitlab_branch,
};
pub use pool::pool;
pub use position::{PositionVersion, VersionFile, text_position};
pub use provider::GitLabProvider;
pub use review::{
    DRAFT, DRAFT_REVIEW, PAGE as REVIEW_PAGE, PERMISSIONS_QUERY, PositionFile, ReviewLimits,
    VERSION_PAGE, VersionFilePatch, discussion_of, draft_comment_id, hunk_until, note_of,
    read_review_threads,
};
pub use status::{
    AWAITED_REVIEW_STATES, GIVEN_REVIEW_STATES, JOB_PAGE, JOBS_QUERY, JobNode,
    MERGE_REQUEST_FRAGMENT, PEOPLE_PAGE, POLL_JOBS, ReviewState, StatusParts, check_of,
    checks_pass_strategy, closing_issues_of, job_state, needs_merge_check, pipeline_id,
    review_decision, review_of, rollup, snapshot_of, status_query, status_viewer,
};
pub use urls::{
    GitLabLocation, GitLabUrlError, GitLabUrls, avatar_url_of, checked_project, encoded_path,
    is_segment, location, merge_request_path, parse_issue_url, parse_merge_request_url,
    parse_remote_url, repository_of,
};
pub use viewer::{
    VIEWER_COUNT_QUERY, VIEWER_FILTERS, VIEWER_NAME_QUERY, VIEWER_PAGE, ViewerCounts,
    count_viewer_lists, read_involved_list, read_viewer_list, read_viewer_name,
    viewer_involved_query, viewer_list_query,
};
pub use writes::{VersionFiles, submit_gitlab_review, write_gitlab_review};
