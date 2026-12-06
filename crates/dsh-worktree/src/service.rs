//! Creates a new Git branch and checkout, then changes the calling Session's
//! working directory; moves the Session into an existing checkout of the pool;
//! returns the Session to the source checkout; restores a removed checkout.
//!
//! Ports `packages/experimental/worktree/src/index.ts`. The oracle's Cordis
//! service, session-projection registration, and Workspace-archive listener are
//! replaced by plain Rust seams: [`PolicyProvider`] supplies the per-call
//! sandbox policy, [`dsh_working_directory::WorkingDirectoryService`] owns the
//! current directory and the durable `workspace-root/change` event, and
//! [`WorktreeService::cleanup_checkout`] is the archive entry point the host
//! calls after it archives a Session.

use crate::config::{WorktreeConfig, WorktreeConfigError, relative_path};
use crate::error::WorktreeError;
use crate::name::generated_worktree_name;
use crate::process::CommandRunner;
use crate::projection::{
    CREATED_RECORD, ENTERED_RECORD, WorktreeProjectionState, fold_worktree_projection,
};
use crate::removal::{
    checkout_identity, contains, normalize, path_text, registration, remove_checkout,
    resolve_against, resolve_target,
};
use crate::types::{
    CreateWorktreePhase, CreateWorktreeRequest, CreatedWorktree, EnterWorktreeRequest,
    EnteredWorktree, ExitedWorktree, RestoreWorktreeRequest, RestoredWorktree,
};
use dsh_agent::Agent;
use dsh_sandbox::{SandboxExecutionPolicy, SandboxMode, SandboxProvider};
use dsh_working_directory::{WorkingDirectoryError, WorkingDirectoryService};
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

/// Prefix of the full names of remote-tracking branches.
const REMOTE_REFS: &str = "refs/remotes/";

/// Full commit object names a restoration accepts.
static COMMIT_OBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:[a-f\d]{40}|[a-f\d]{64})$").expect("commit object pattern")
});

/// The per-call sandbox policy a host resolves for one Agent.
pub trait PolicyProvider: Send + Sync {
    /// Resolve the policy whose `workspace_root` the caller passes.
    fn resolve(&self, agent: &Agent, workspace_root: &Path) -> SandboxExecutionPolicy;
}

/// The unconfined default, matching a `danger-full-access` deployment.
#[derive(Debug, Default)]
pub struct DangerFullAccessPolicy;

impl PolicyProvider for DangerFullAccessPolicy {
    fn resolve(&self, agent: &Agent, workspace_root: &Path) -> SandboxExecutionPolicy {
        let mut policy = SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, workspace_root);
        policy.session_id = Some(agent.session_id().to_string());
        policy
    }
}

/// The worktree service: creation, entry, exit, restoration, and cleanup.
pub struct WorktreeService {
    config: WorktreeConfig,
    working_directory: Arc<WorkingDirectoryService>,
    sandbox: Option<Arc<dyn SandboxProvider>>,
    policy: Arc<dyn PolicyProvider>,
    lifetime: CancellationToken,
    checkouts: Mutex<std::collections::HashMap<PathBuf, Arc<AsyncMutex<()>>>>,
}

impl WorktreeService {
    /// Build the service after validating its configuration.
    ///
    /// # Errors
    ///
    /// The oracle's exact configuration diagnostic.
    pub fn new(
        config: WorktreeConfig,
        working_directory: Arc<WorkingDirectoryService>,
    ) -> Result<Self, WorktreeConfigError> {
        config.validate()?;
        Ok(Self {
            config,
            working_directory,
            sandbox: None,
            policy: Arc::new(DangerFullAccessPolicy),
            lifetime: CancellationToken::new(),
            checkouts: Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// Mount the host sandbox provider used by confined policies.
    #[must_use]
    pub fn with_sandbox(mut self, sandbox: Arc<dyn SandboxProvider>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    /// Replace the default unconfined policy provider.
    #[must_use]
    pub fn with_policy(mut self, policy: Arc<dyn PolicyProvider>) -> Self {
        self.policy = policy;
        self
    }

    /// The resolved configuration.
    #[must_use]
    pub fn config(&self) -> &WorktreeConfig {
        &self.config
    }

    /// The mounted Session working-directory service.
    #[must_use]
    pub fn working_directory(&self) -> &WorkingDirectoryService {
        &self.working_directory
    }

    /// Stop the service; later operations report `WORKTREE_UNAVAILABLE`.
    pub fn dispose(&self) {
        self.lifetime.cancel();
    }

    /// Whether the service was disposed.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.lifetime.is_cancelled()
    }

    /// Create a fresh branch and checkout at a pinned local revision, then
    /// enter it.
    ///
    /// # Errors
    ///
    /// `WORKTREE_INVALID_ARGUMENT` for an invalid request, a fetch request
    /// whose `from` is not a remote-tracking branch of a configured remote, an
    /// existing branch or path, or a failed, oversized, or timed-out command.
    /// A failure after allocation keeps its code and adds retained-artifact
    /// context.
    pub async fn create(
        &self,
        agent: &Agent,
        request: CreateWorktreeRequest,
    ) -> Result<CreatedWorktree, WorktreeError> {
        self.create_with_phase(agent, request, None, None).await
    }

    /// [`Self::create`] with cancellation and the stage callback.
    pub async fn create_with_phase(
        &self,
        agent: &Agent,
        request: CreateWorktreeRequest,
        signal: Option<&CancellationToken>,
        on_phase: Option<&(dyn Fn(CreateWorktreePhase) + Send + Sync)>,
    ) -> Result<CreatedWorktree, WorktreeError> {
        self.check_alive(signal)?;
        let branch = request.name.unwrap_or_else(|| {
            generated_worktree_name(&self.config.name_prefix, agent.session_id().as_str())
        });
        if !relative_path(&branch) || branch.starts_with('-') {
            return Err(WorktreeError::Invalid(
                "worktree name must be a relative Git branch name".to_owned(),
            ));
        }
        let revision = request.from.unwrap_or_else(|| "HEAD".to_owned());
        if revision.is_empty() {
            return Err(WorktreeError::Invalid(
                "worktree from must name a local commit, branch, or tag".to_owned(),
            ));
        }
        let fetch = request.fetch;
        if fetch && !revision.starts_with(REMOTE_REFS) {
            return Err(WorktreeError::Invalid(
                "worktree fetch needs from to name a remote-tracking branch under refs/remotes/"
                    .to_owned(),
            ));
        }
        report(
            on_phase,
            if fetch {
                CreateWorktreePhase::Fetch
            } else {
                CreateWorktreePhase::Prepare
            },
        );
        let cwd = self.ensure_directory(agent, signal).await?;
        let policy = self.policy.resolve(agent, &cwd);
        let runner = CommandRunner::new(&self.config, self.sandbox.as_deref(), policy, signal);
        assert_branch_name(&runner, &cwd, &branch, "worktree name").await?;
        let root_output = runner
            .run(
                &cwd,
                &strings(&["rev-parse", "--show-toplevel"]),
                &[0],
                &BTreeMap::new(),
            )
            .await?;
        let repository_root = resolve_target(Path::new(trim_line_end(&root_output.stdout)));
        if fetch {
            fetch_remote_branch(&runner, &repository_root, &revision).await?;
            report(on_phase, CreateWorktreePhase::Prepare);
        }
        let base = runner
            .run(
                &repository_root,
                &strings(&[
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("{revision}^{{commit}}"),
                ]),
                &[0],
                &BTreeMap::new(),
            )
            .await?;
        let base_commit = base.stdout.trim().to_owned();
        let existing = runner
            .run(
                &repository_root,
                &strings(&[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ]),
                &[0, 1],
                &BTreeMap::new(),
            )
            .await?;
        if existing.exit_code == 0 {
            return Err(WorktreeError::AlreadyExists(format!(
                "worktree branch already exists: {branch}"
            )));
        }
        let pool = resolve_against(&repository_root, &self.config.directory);
        let destination = resolve_against(&pool, &branch);
        if std::fs::symlink_metadata(&destination).is_ok() {
            return Err(WorktreeError::AlreadyExists(format!(
                "worktree path already exists: {}",
                path_text(&destination)
            )));
        }
        let destination_text = path_text(&destination);
        let created: Result<CreatedWorktree, WorktreeError> = async {
            prepare_directory(&pool, &destination)?;
            runner
                .run(
                    &repository_root,
                    &strings(&[
                        "--work-tree",
                        &path_text(&repository_root),
                        "worktree",
                        "add",
                        "--no-checkout",
                        "-b",
                        &branch,
                        "--",
                        &destination_text,
                        &base_commit,
                    ]),
                    &[0],
                    &BTreeMap::new(),
                )
                .await?;
            let overrides = filter_overrides(&runner, &destination).await?;
            report(on_phase, CreateWorktreePhase::Checkout);
            runner
                .run(
                    &destination,
                    &strings(&[
                        "--work-tree",
                        &destination_text,
                        "reset",
                        "--hard",
                        "--no-recurse-submodules",
                        &base_commit,
                    ]),
                    &[0],
                    &overrides,
                )
                .await?;
            let canonical = self
                .working_directory
                .set(agent, &destination_text, signal)
                .await
                .map_err(map_working_directory)?;
            let created = CreatedWorktree {
                path: crate::removal::simplify_path(canonical),
                branch: branch.clone(),
                base_commit: base_commit.clone(),
                repository_root: repository_root.clone(),
            };
            append_record(&agent.session, CREATED_RECORD, &created)?;
            Ok(created)
        }
        .await;
        created.map_err(|error| {
            error.retained(&format!(
                "Could not finish worktree {branch} at {destination_text}. Any created checkout and branch are retained."
            ))
        })
    }

    /// Check out a removed worktree again at its recorded directory.
    ///
    /// # Errors
    ///
    /// `WORKTREE_INVALID_ARGUMENT` for an invalid request or a path outside the
    /// configured pool, `WORKTREE_ALREADY_EXISTS` for an existing path,
    /// `WORKTREE_LOCKED` for a locked registration, and command failures.
    pub async fn restore(
        &self,
        agent: &Agent,
        request: RestoreWorktreeRequest,
    ) -> Result<RestoredWorktree, WorktreeError> {
        self.restore_with_phase(agent, request, None, None).await
    }

    /// [`Self::restore`] with cancellation and the stage callback.
    pub async fn restore_with_phase(
        &self,
        agent: &Agent,
        request: RestoreWorktreeRequest,
        signal: Option<&CancellationToken>,
        on_phase: Option<&(dyn Fn(CreateWorktreePhase) + Send + Sync)>,
    ) -> Result<RestoredWorktree, WorktreeError> {
        self.check_alive(signal)?;
        report(on_phase, CreateWorktreePhase::Prepare);
        if std::fs::symlink_metadata(&request.path).is_ok() {
            return Err(WorktreeError::AlreadyExists(format!(
                "worktree path already exists: {}",
                path_text(&request.path)
            )));
        }
        if !relative_path(&request.branch) || request.branch.starts_with('-') {
            return Err(WorktreeError::Invalid(
                "worktree branch must be a relative Git branch name".to_owned(),
            ));
        }
        if !COMMIT_OBJECT.is_match(&request.base_commit) {
            return Err(WorktreeError::Invalid(
                "worktree baseCommit must be a full commit object name".to_owned(),
            ));
        }
        let _guard = self.checkout_lock(&request.path, signal).await?;
        let mut policy = self.policy.resolve(agent, &request.repository_root);
        policy.workspace_root.clone_from(&request.repository_root);
        let runner = CommandRunner::new(&self.config, self.sandbox.as_deref(), policy, signal);
        let Some(identity) = checkout_identity(&runner, &self.config.directory, &request).await?
        else {
            return Err(WorktreeError::Invalid(
                "worktree restoration must use a canonical directory inside the configured pool of the source checkout root"
                    .to_owned(),
            ));
        };
        assert_branch_name(
            &runner,
            &request.repository_root,
            &request.branch,
            "worktree branch",
        )
        .await?;
        runner
            .run(
                &request.repository_root,
                &strings(&[
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("{}^{{commit}}", request.base_commit),
                ]),
                &[0],
                &BTreeMap::new(),
            )
            .await?;
        let fields = registration(&runner, &request.repository_root, &identity.target).await?;
        if let Some(fields) = fields {
            if fields
                .iter()
                .any(|field| field == "locked" || field.starts_with("locked "))
            {
                return Err(WorktreeError::Locked(format!(
                    "worktree is locked: {}",
                    path_text(&request.path)
                )));
            }
            if std::fs::symlink_metadata(&request.path).is_ok() {
                return Err(WorktreeError::AlreadyExists(format!(
                    "worktree path already exists: {}",
                    path_text(&request.path)
                )));
            }
            runner
                .run(
                    &request.repository_root,
                    &strings(&["worktree", "remove", "--", &path_text(&request.path)]),
                    &[0],
                    &BTreeMap::new(),
                )
                .await?;
        }
        let existing = runner
            .run(
                &request.repository_root,
                &strings(&[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{}", request.branch),
                ]),
                &[0, 1],
                &BTreeMap::new(),
            )
            .await?;
        let branch_recreated = existing.exit_code != 0;
        let path_text_value = path_text(&request.path);
        let restored: Result<RestoredWorktree, WorktreeError> = async {
            let pool = resolve_against(&request.repository_root, &self.config.directory);
            prepare_directory(&pool, &request.path)?;
            let mut add = vec![
                "--work-tree".to_owned(),
                path_text(&request.repository_root),
                "worktree".to_owned(),
                "add".to_owned(),
                "--no-checkout".to_owned(),
            ];
            if branch_recreated {
                add.extend(strings(&[
                    "-b",
                    &request.branch,
                    "--",
                    &path_text_value,
                    &request.base_commit,
                ]));
            } else {
                add.extend(strings(&["--", &path_text_value, &request.branch]));
            }
            runner
                .run(&request.repository_root, &add, &[0], &BTreeMap::new())
                .await?;
            let overrides = filter_overrides(&runner, &request.path).await?;
            report(on_phase, CreateWorktreePhase::Checkout);
            runner
                .run(
                    &request.path,
                    &strings(&[
                        "--work-tree",
                        &path_text_value,
                        "reset",
                        "--hard",
                        "--no-recurse-submodules",
                        "HEAD",
                    ]),
                    &[0],
                    &overrides,
                )
                .await?;
            Ok(RestoredWorktree {
                path: request.path.clone(),
                branch_recreated,
            })
        }
        .await;
        restored.map_err(|error| {
            error.retained(&format!(
                "Could not restore worktree {} at {path_text_value}. Any created checkout and branch are retained.",
                request.branch
            ))
        })
    }

    /// Move the calling Session into an existing worktree in the pool of the
    /// checkout it works in.
    ///
    /// # Errors
    ///
    /// `WORKTREE_INVALID_ARGUMENT` for a name outside the pool,
    /// `WORKTREE_NOT_FOUND` when the pool holds no registered worktree of that
    /// name, and command failures.
    pub async fn enter(
        &self,
        agent: &Agent,
        request: EnterWorktreeRequest,
        signal: Option<&CancellationToken>,
    ) -> Result<EnteredWorktree, WorktreeError> {
        self.check_alive(signal)?;
        let name = request.name;
        if !relative_path(&name) {
            return Err(WorktreeError::Invalid(
                "worktree name must be a relative path inside the worktree pool".to_owned(),
            ));
        }
        let cwd = self.ensure_directory(agent, signal).await?;
        let policy = self.policy.resolve(agent, &cwd);
        let runner = CommandRunner::new(&self.config, self.sandbox.as_deref(), policy, signal);
        let root_output = runner
            .run(
                &cwd,
                &strings(&["rev-parse", "--show-toplevel"]),
                &[0],
                &BTreeMap::new(),
            )
            .await?;
        let repository_root = resolve_target(Path::new(trim_line_end(&root_output.stdout)));
        let pool = resolve_against(&repository_root, &self.config.directory);
        let target = resolve_against(&pool, &name);
        if !contains(&pool, &target) {
            return Err(not_found(&name, &pool));
        }
        let fields = registration(&runner, &repository_root, &target).await?;
        let Some(fields) = fields else {
            return Err(not_found(&name, &pool));
        };
        let branch = fields
            .iter()
            .find_map(|field| field.strip_prefix("branch refs/heads/").map(str::to_owned));
        let path = self
            .working_directory
            .set(agent, &path_text(&target), signal)
            .await
            .map_err(map_working_directory)?;
        let entered = EnteredWorktree {
            path,
            branch,
            repository_root,
        };
        append_record(&agent.session, ENTERED_RECORD, &entered)?;
        Ok(entered)
    }

    /// Return the calling Session from the worktree it works in to the
    /// checkout it entered it from.
    ///
    /// # Errors
    ///
    /// `WORKTREE_NOT_ENTERED` when no recorded worktree contains the current
    /// directory, and working-directory failures.
    pub async fn exit(
        &self,
        agent: &Agent,
        signal: Option<&CancellationToken>,
    ) -> Result<ExitedWorktree, WorktreeError> {
        self.check_alive(signal)?;
        let cwd = self.ensure_directory(agent, signal).await?;
        let artifact = agent.session.snapshot();
        let state = fold_worktree_projection(
            &artifact.events,
            artifact.inherited_event_count.unwrap_or(0),
        );
        let left = longest_containing(&state, &cwd);
        let Some(left) = left else {
            return Err(WorktreeError::NotEntered(format!(
                "cannot exit a worktree: no recorded worktree contains the working directory {}",
                quote(&path_text(&cwd))
            )));
        };
        self.working_directory
            .set(agent, &path_text(left.repository_root()), signal)
            .await
            .map_err(map_working_directory)?;
        Ok(left)
    }

    /// Inspect and, when eligible and admitted, remove a Session's created
    /// checkout without force; the branch is never deleted.
    ///
    /// # Errors
    ///
    /// Command failures; an ineligible checkout or a rejected admission simply
    /// returns false.
    pub async fn cleanup_checkout(
        &self,
        request: &RestoreWorktreeRequest,
        admit: impl FnOnce() -> bool,
    ) -> Result<bool, WorktreeError> {
        self.check_alive(None)?;
        let policy =
            SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, &request.repository_root);
        let runner = CommandRunner::new(&self.config, self.sandbox.as_deref(), policy, None);
        let _guard = self.checkout_lock(&request.path, None).await?;
        remove_checkout(&runner, &self.config.directory, request, admit).await
    }

    async fn ensure_directory(
        &self,
        agent: &Agent,
        signal: Option<&CancellationToken>,
    ) -> Result<PathBuf, WorktreeError> {
        self.working_directory
            .ensure(agent, signal)
            .await
            .map_err(map_working_directory)
    }

    fn check_alive(&self, signal: Option<&CancellationToken>) -> Result<(), WorktreeError> {
        if self.lifetime.is_cancelled() {
            return Err(WorktreeError::Unavailable(
                "worktree service disposed".to_owned(),
            ));
        }
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(WorktreeError::Cancelled);
        }
        Ok(())
    }

    async fn checkout_lock(
        &self,
        path: &Path,
        signal: Option<&CancellationToken>,
    ) -> Result<OwnedMutexGuard<()>, WorktreeError> {
        let key = normalize(path);
        let lock = {
            let Ok(mut checkouts) = self.checkouts.lock() else {
                return Err(WorktreeError::Unavailable(
                    "worktree: checkout lock is poisoned".to_owned(),
                ));
            };
            checkouts
                .entry(key)
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        match signal {
            Some(token) => tokio::select! {
                biased;
                () = token.cancelled() => Err(WorktreeError::Cancelled),
                guard = lock.lock_owned() => Ok(guard),
            },
            None => Ok(lock.lock_owned().await),
        }
    }
}

fn longest_containing(state: &WorktreeProjectionState, cwd: &Path) -> Option<ExitedWorktree> {
    let mut best: Option<(usize, ExitedWorktree)> = None;
    let candidates = state
        .entered
        .iter()
        .cloned()
        .map(ExitedWorktree::Entered)
        .chain(
            state
                .created
                .iter()
                .map(|creation| ExitedWorktree::Created(creation.worktree.clone())),
        );
    for candidate in candidates {
        if !contains(candidate.path(), cwd) {
            continue;
        }
        let length = candidate.path().as_os_str().len();
        if best
            .as_ref()
            .is_none_or(|(best_length, _)| length >= *best_length)
        {
            best = Some((length, candidate));
        }
    }
    best.map(|(_, candidate)| candidate)
}

async fn assert_branch_name(
    runner: &CommandRunner<'_>,
    directory: &Path,
    branch: &str,
    field: &str,
) -> Result<(), WorktreeError> {
    let checked = runner
        .run(
            directory,
            &strings(&["check-ref-format", &format!("refs/heads/{branch}")]),
            &[0, 1],
            &BTreeMap::new(),
        )
        .await?;
    if checked.exit_code != 0 {
        return Err(WorktreeError::Invalid(format!(
            "{field} must be a valid Git branch name"
        )));
    }
    Ok(())
}

async fn fetch_remote_branch(
    runner: &CommandRunner<'_>,
    repository_root: &Path,
    reference: &str,
) -> Result<(), WorktreeError> {
    let rest = &reference[REMOTE_REFS.len()..];
    let listed = runner
        .run(
            repository_root,
            &strings(&["remote"]),
            &[0],
            &BTreeMap::new(),
        )
        .await?;
    let remote = listed
        .stdout
        .lines()
        .filter(|name| !name.is_empty() && rest.starts_with(&format!("{name}/")))
        .max_by_key(|name| name.len());
    let branch = remote.map_or("", |name| &rest[name.len() + 1..]);
    let Some(remote) = remote else {
        return Err(not_remote_branch(reference));
    };
    if !relative_path(branch) {
        return Err(not_remote_branch(reference));
    }
    runner
        .run(
            repository_root,
            &strings(&[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--end-of-options",
                remote,
                &format!("+refs/heads/{branch}:{reference}"),
            ]),
            &[0],
            &BTreeMap::new(),
        )
        .await?;
    Ok(())
}

fn not_remote_branch(reference: &str) -> WorktreeError {
    WorktreeError::Invalid(format!(
        "worktree from is not a remote-tracking branch of a configured remote: {reference}"
    ))
}

fn not_found(name: &str, pool: &Path) -> WorktreeError {
    WorktreeError::NotFound(format!(
        "cannot enter worktree {}: {} holds no registered worktree of that name",
        quote(name),
        path_text(pool)
    ))
}

async fn filter_overrides(
    runner: &CommandRunner<'_>,
    path: &Path,
) -> Result<BTreeMap<String, String>, WorktreeError> {
    let configured = runner
        .run(
            path,
            &strings(&[
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                "^filter\\.",
            ]),
            &[0, 1],
            &BTreeMap::new(),
        )
        .await?;
    let mut drivers = BTreeSet::new();
    for key in configured.stdout.split('\0') {
        let Some(separator) = key.rfind('.') else {
            continue;
        };
        let attribute = &key[separator + 1..];
        if separator > "filter.".len()
            && matches!(attribute, "clean" | "smudge" | "process" | "required")
        {
            drivers.insert(key["filter.".len()..separator].to_owned());
        }
    }
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "GIT_CONFIG_COUNT".to_owned(),
        (drivers.len() * 4).to_string(),
    );
    let mut index = 0;
    for driver in drivers {
        for attribute in ["clean", "smudge", "process", "required"] {
            overrides.insert(
                format!("GIT_CONFIG_KEY_{index}"),
                format!("filter.{driver}.{attribute}"),
            );
            overrides.insert(
                format!("GIT_CONFIG_VALUE_{index}"),
                if attribute == "required" { "false" } else { "" }.to_owned(),
            );
            index += 1;
        }
    }
    Ok(overrides)
}

fn prepare_directory(pool: &Path, destination: &Path) -> Result<(), WorktreeError> {
    if let Some(parent) = pool.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io_failure(parent, &error))?;
    }
    let mut created = false;
    match std::fs::create_dir(pool) {
        Ok(()) => created = true,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if !std::fs::metadata(pool)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
            {
                return Err(io_failure(pool, &error));
            }
        }
        Err(error) => return Err(io_failure(pool, &error)),
    }
    if created {
        std::fs::write(pool.join(".gitignore"), "*\n")
            .map_err(|error| io_failure(&pool.join(".gitignore"), &error))?;
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io_failure(parent, &error))?;
    }
    std::fs::create_dir(destination).map_err(|error| io_failure(destination, &error))
}

fn io_failure(path: &Path, error: &std::io::Error) -> WorktreeError {
    WorktreeError::CommandFailed(format!(
        "worktree command failed (1): {}: {error}",
        path_text(path)
    ))
}

fn append_record<T: Serialize>(
    session: &dsh_session::SessionHandle,
    record_type: &str,
    value: &T,
) -> Result<(), WorktreeError> {
    let data = serde_json::to_value(value).map_err(|error| {
        WorktreeError::CommandFailed(format!("worktree: cannot serialize a record: {error}"))
    })?;
    session
        .append_ignorable(record_type, data)
        .map(|_| ())
        .map_err(|error| {
            WorktreeError::CommandFailed(format!("worktree: cannot record {record_type}: {error}"))
        })
}

fn map_working_directory(error: WorkingDirectoryError) -> WorktreeError {
    match error {
        WorkingDirectoryError::Cancelled => WorktreeError::Cancelled,
        other => WorktreeError::Foreign {
            code: other.code().to_owned(),
            message: other.message().to_owned(),
        },
    }
}

fn report(
    on_phase: Option<&(dyn Fn(CreateWorktreePhase) + Send + Sync)>,
    phase: CreateWorktreePhase,
) {
    if let Some(callback) = on_phase {
        callback(phase);
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn trim_line_end(value: &str) -> &str {
    value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
        .unwrap_or(value)
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}
