//! Git working-tree snapshots, tree diffs, and ignore checks through managed
//! subprocesses.
//!
//! Ports `git.ts`. The runner scrubs ambient `GIT_*` selectors, prompts, and
//! optional locks, bounds every command, and keeps snapshot objects in a private
//! store so the repository's index, objects, work tree, and refs stay unchanged.

use crate::numstat::{NumstatEntry, parse_numstat};
use crate::paths::{canonical_path, is_inside, relative_posix};
use dsh_subprocess::{CaptureConfig, SubprocessSpawnSpec};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Milliseconds a git child gets after termination starts.
const TERMINATE_GRACE_MS: u64 = 2_000;
/// Retained stderr tail for diagnostics.
const STDERR_TAIL_BYTES: usize = 16 * 1024;

/// Inherited Git selectors a snapshot command must not observe.
const GIT_ENV: [&str; 16] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CEILING_DIRECTORIES",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_ATTR_SOURCE",
    "GIT_NAMESPACE",
];

/// Bounds every git command runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GitLimits {
    /// Milliseconds before a command is terminated.
    pub timeout_ms: u64,
    /// In-memory stdout cap in bytes.
    pub output_max_bytes: usize,
}

impl Default for GitLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 30_000,
            output_max_bytes: 1024 * 1024,
        }
    }
}

/// Settled git command facts; a nonzero exit is a result, not an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRunResult {
    /// Exit code, when the child exited normally.
    pub exit_code: Option<i32>,
    /// Captured stdout (the tail when truncated).
    pub stdout: String,
    /// Captured stderr tail.
    pub stderr: String,
    /// Whether stdout exceeded the cap and lost its head.
    pub truncated: bool,
}

/// Per-command spawn facts.
#[derive(Clone, Debug, Default)]
pub struct GitRunOptions {
    /// Working directory.
    pub cwd: PathBuf,
    /// Extra environment entries.
    pub env: BTreeMap<String, String>,
    /// Data written to stdin before it closes.
    pub stdin: Option<String>,
    /// In-memory stdout cap for this command.
    pub max_bytes: Option<usize>,
    /// Cancels the command.
    pub cancellation: Option<CancellationToken>,
}

impl GitRunOptions {
    /// Options in one working directory.
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            ..Self::default()
        }
    }

    /// Add environment entries.
    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    /// Write stdin data.
    #[must_use]
    pub fn with_stdin(mut self, stdin: impl Into<String>) -> Self {
        self.stdin = Some(stdin.into());
        self
    }

    /// Override the stdout cap.
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = Some(max_bytes);
        self
    }

    /// Cancel the command.
    #[must_use]
    pub fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.cancellation = Some(cancellation);
        self
    }
}

/// A git command failure: timeout, abort, spawn failure, or nonzero exit.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct GitError {
    /// Stable machine code.
    pub code: &'static str,
    /// Diagnostic.
    pub message: String,
}

impl GitError {
    /// The command exceeded its deadline.
    #[must_use]
    pub fn timeout(command: &[String], timeout_ms: u64) -> Self {
        Self {
            code: "GIT_TIMEOUT",
            message: format!("git {} timed out after {timeout_ms}ms", command.join(" ")),
        }
    }

    /// The caller cancelled the command.
    #[must_use]
    pub fn aborted(command: &[String]) -> Self {
        Self {
            code: "GIT_ABORTED",
            message: format!("git {} was aborted", command.join(" ")),
        }
    }

    /// The command failed to start.
    #[must_use]
    pub fn spawn(message: impl Into<String>) -> Self {
        Self {
            code: "GIT_SPAWN_FAILED",
            message: message.into(),
        }
    }

    /// The command exited nonzero or a result was unusable.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            code: "GIT_FAILED",
            message: message.into(),
        }
    }
}

/// Runs one resolved git executable under scrubbed environment, deadline, and
/// bounded output.
#[derive(Clone, Debug)]
pub struct GitRunner {
    executable: PathBuf,
    limits: GitLimits,
}

impl GitRunner {
    /// Build a runner for one executable and set of limits.
    #[must_use]
    pub fn new(executable: impl Into<PathBuf>, limits: GitLimits) -> Self {
        Self {
            executable: executable.into(),
            limits,
        }
    }

    /// Run `git <args>` to completion.
    ///
    /// # Errors
    ///
    /// [`GitError`] on timeout, cancellation, spawn failure, or a command that
    /// cannot be observed.
    pub async fn run(
        &self,
        args: &[String],
        options: &GitRunOptions,
    ) -> Result<GitRunResult, GitError> {
        let mut argv = Vec::with_capacity(args.len() + 1);
        argv.push(self.executable.to_string_lossy().into_owned());
        argv.extend(args.iter().cloned());
        let mut spec = SubprocessSpawnSpec::new(argv, options.cwd.clone());
        spec.stdin = options.stdin.clone();
        spec.stdout = CaptureConfig::new(
            options.max_bytes.unwrap_or(self.limits.output_max_bytes),
            0,
            None,
        );
        spec.stderr = CaptureConfig::new(STDERR_TAIL_BYTES, 0, None);
        spec.grace_ms = TERMINATE_GRACE_MS;
        spec.unset_env = GIT_ENV.iter().map(|name| (*name).to_owned()).collect();
        let mut env = BTreeMap::from([
            ("GIT_CONFIG_COUNT".to_owned(), "0".to_owned()),
            ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
            ("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned()),
            ("LC_ALL".to_owned(), "C".to_owned()),
        ]);
        env.extend(options.env.clone());
        spec.env = Some(env);
        let handle = dsh_subprocess::spawn(spec).map_err(|error| {
            GitError::spawn(format!(
                "git {} failed to start: {}",
                args.join(" "),
                error.message
            ))
        })?;
        let deadline = Duration::from_millis(self.limits.timeout_ms);
        let operation = async {
            let outcome = handle.done().await;
            handle.wait_for_exit().await;
            outcome
        };
        tokio::pin!(operation);
        let outcome = match &options.cancellation {
            Some(token) => tokio::select! {
                biased;
                () = token.cancelled() => {
                    handle.terminate();
                    handle.wait_for_exit().await;
                    return Err(GitError::aborted(args));
                }
                result = tokio::time::timeout(deadline, &mut operation) => match result {
                    Ok(outcome) => outcome,
                    Err(_) => {
                        handle.terminate();
                        handle.wait_for_exit().await;
                        return Err(GitError::timeout(args, self.limits.timeout_ms));
                    }
                },
            },
            None => match tokio::time::timeout(deadline, &mut operation).await {
                Ok(outcome) => outcome,
                Err(_) => {
                    handle.terminate();
                    handle.wait_for_exit().await;
                    return Err(GitError::timeout(args, self.limits.timeout_ms));
                }
            },
        };
        if let Some(failure) = handle.failure() {
            return Err(GitError::spawn(format!(
                "git {} failed: {}",
                args.join(" "),
                failure.message
            )));
        }
        let stdout = handle.observed.stdout.collected();
        let stderr = handle.observed.stderr.collected();
        Ok(GitRunResult {
            exit_code: outcome.exit_code,
            stdout: stdout.text,
            stderr: stderr.text,
            truncated: stdout.truncated,
        })
    }
}

/// Reject a nonzero command with its stderr.
///
/// # Errors
///
/// [`GitError::failed`] with `"{what} failed: {stderr}"`.
pub fn ok(result: GitRunResult, what: &str) -> Result<GitRunResult, GitError> {
    if result.exit_code != Some(0) {
        return Err(GitError::failed(format!(
            "{what} failed: {}",
            result.stderr.trim()
        )));
    }
    Ok(result)
}

/// The repository enclosing a Session working directory and the private
/// directory its snapshots write to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorkspace {
    /// Repository top-level directory, the root every diff path is relative to.
    pub root: PathBuf,
    /// Absolute git directory holding the repository's index.
    pub git_dir: PathBuf,
    /// Private directory holding the snapshot object store and scratch indexes.
    pub scratch: PathBuf,
    /// Environment routing writes to the private store and reads through the
    /// repository's store.
    pub env: BTreeMap<String, String>,
    /// Work-tree paths a snapshot must skip.
    pub excludes: Vec<String>,
}

/// Locate the repository enclosing a working directory and prepare its private
/// snapshot store.
///
/// # Errors
///
/// [`GitError`] when git fails for a reason other than "not a repository", or
/// the private store cannot be created.
pub async fn locate_git_workspace(
    git: &GitRunner,
    cwd: &Path,
    scratch: PathBuf,
) -> Result<Option<GitWorkspace>, GitError> {
    let args = strings(&[
        "rev-parse",
        "--show-toplevel",
        "--absolute-git-dir",
        "--git-path",
        "objects",
    ]);
    let found = git.run(&args, &GitRunOptions::new(cwd)).await?;
    if found.exit_code == Some(128)
        && found
            .stderr
            .to_ascii_lowercase()
            .contains("not a git repository")
    {
        return Ok(None);
    }
    let found = ok(found, "git rev-parse")?;
    let lines: Vec<PathBuf> = found
        .stdout
        .split('\n')
        .map(|line| {
            let path = Path::new(line);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                cwd.join(path)
            }
        })
        .collect();
    let Some([root, git_dir, repository_objects]) = lines.get(..3) else {
        return Err(GitError::failed(
            "git rev-parse returned fewer than three paths",
        ));
    };
    let directory = canonical_path(&scratch);
    let objects = directory.join("objects");
    std::fs::create_dir_all(&objects).map_err(|error| {
        GitError::failed(format!(
            "workspace-changes: cannot create the snapshot store {}: {error}",
            objects.display()
        ))
    })?;
    let excludes = if is_inside(root, &directory) {
        vec![relative_posix(root, &directory)]
    } else {
        Vec::new()
    };
    let env = BTreeMap::from([
        (
            "GIT_OBJECT_DIRECTORY".to_owned(),
            objects.to_string_lossy().into_owned(),
        ),
        (
            "GIT_ALTERNATE_OBJECT_DIRECTORIES".to_owned(),
            repository_objects.to_string_lossy().into_owned(),
        ),
    ]);
    Ok(Some(GitWorkspace {
        root: root.clone(),
        git_dir: git_dir.clone(),
        scratch: directory,
        env,
        excludes,
    }))
}

/// Write the complete work tree, including untracked and modified files but not
/// ignored ones, as a tree object through a private index.
///
/// # Errors
///
/// [`GitError`] when the index cannot be copied, git fails, or the tree cannot
/// be written.
pub async fn snapshot_tree(
    git: &GitRunner,
    workspace: &GitWorkspace,
    cancellation: Option<&CancellationToken>,
) -> Result<String, GitError> {
    let scratch = tempfile::Builder::new()
        .prefix("index-")
        .tempdir_in(&workspace.scratch)
        .map_err(|error| {
            GitError::failed(format!(
                "workspace-changes: cannot create a scratch index in {}: {error}",
                workspace.scratch.display()
            ))
        })?;
    let index = scratch.path().join("index");
    match std::fs::copy(workspace.git_dir.join("index"), &index) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(GitError::failed(error.to_string())),
    }
    let mut env = workspace.env.clone();
    env.insert(
        "GIT_INDEX_FILE".to_owned(),
        index.to_string_lossy().into_owned(),
    );
    let mut args = strings(&["add", "--all", "--ignore-errors"]);
    if !workspace.excludes.is_empty() {
        args.push("--".to_owned());
        args.push(".".to_owned());
        for exclude in &workspace.excludes {
            args.push(format!(":(exclude){exclude}"));
        }
    }
    let added = git
        .run(
            &args,
            &run_options(&workspace.root, env.clone(), cancellation),
        )
        .await?;
    if added.exit_code != Some(1) {
        ok(added, &format!("git add in {}", workspace.root.display()))?;
    }
    let written = git
        .run(
            &strings(&["write-tree"]),
            &run_options(&workspace.root, env, cancellation),
        )
        .await?;
    Ok(ok(written, "git write-tree")?.stdout.trim().to_owned())
}

/// A blob one snapshot tree holds at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeBlob {
    /// Object id.
    pub oid: String,
    /// Object size in bytes.
    pub size: u64,
}

/// The blob a snapshot tree holds at one path, or `None` for a tree, gitlink,
/// or missing path.
///
/// # Errors
///
/// [`GitError`] when `git ls-tree` fails.
pub async fn tree_blob(
    git: &GitRunner,
    workspace: &GitWorkspace,
    tree: &str,
    path: &str,
    cancellation: Option<&CancellationToken>,
) -> Result<Option<TreeBlob>, GitError> {
    let mut env = workspace.env.clone();
    env.insert("GIT_LITERAL_PATHSPECS".to_owned(), "1".to_owned());
    let args = strings(&["ls-tree", "-z", "-l", tree, "--", path]);
    let result = ok(
        git.run(&args, &run_options(&workspace.root, env, cancellation))
            .await?,
        "git ls-tree",
    )?;
    let entry = result.stdout.split('\0').next().unwrap_or("");
    let mut parts = entry.splitn(4, ' ');
    let (Some(_mode), Some(kind), Some(oid), Some(rest)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    if kind != "blob" {
        return Ok(None);
    }
    let size = rest
        .trim_start()
        .split('\t')
        .next()
        .unwrap_or("")
        .parse::<u64>()
        .map_err(|_| GitError::failed(format!("git ls-tree returned an invalid size: {entry}")))?;
    Ok(Some(TreeBlob {
        oid: oid.to_owned(),
        size,
    }))
}

/// Read one blob whose size `tree_blob` reported within the cap.
///
/// # Errors
///
/// [`GitError`] when `git cat-file` fails or the blob exceeds the cap.
pub async fn blob_text(
    git: &GitRunner,
    workspace: &GitWorkspace,
    oid: &str,
    max_bytes: usize,
    cancellation: Option<&CancellationToken>,
) -> Result<String, GitError> {
    let args = strings(&["cat-file", "blob", oid]);
    let options =
        run_options(&workspace.root, workspace.env.clone(), cancellation).with_max_bytes(max_bytes);
    let result = ok(git.run(&args, &options).await?, "git cat-file")?;
    if result.truncated {
        return Err(GitError::failed(format!(
            "blob {oid} exceeds {max_bytes} bytes"
        )));
    }
    Ok(result.stdout)
}

/// Per-file line counts between two snapshot trees, with renames detected.
///
/// # Errors
///
/// [`GitError`] when git fails or the output exceeds the cap.
pub async fn diff_trees(
    git: &GitRunner,
    workspace: &GitWorkspace,
    before: &str,
    after: &str,
    cancellation: Option<&CancellationToken>,
) -> Result<Vec<NumstatEntry>, GitError> {
    if before == after {
        return Ok(Vec::new());
    }
    let args = strings(&["diff-tree", "-r", "-M", "-z", "--numstat", before, after]);
    let result = ok(
        git.run(
            &args,
            &run_options(&workspace.root, workspace.env.clone(), cancellation),
        )
        .await?,
        "git diff-tree",
    )?;
    if result.truncated {
        return Err(GitError::failed(
            "git diff-tree output exceeded the configured cap",
        ));
    }
    parse_numstat(&result.stdout).map_err(|error| GitError::failed(error.to_string()))
}

/// Work-tree directories the index records as gitlinks.
///
/// # Errors
///
/// [`GitError`] when `git ls-files` fails.
pub async fn gitlink_paths(
    git: &GitRunner,
    workspace: &GitWorkspace,
    cancellation: Option<&CancellationToken>,
) -> Result<HashSet<String>, GitError> {
    let args = strings(&["ls-files", "-z", "--stage"]);
    let result = ok(
        git.run(
            &args,
            &run_options(&workspace.root, workspace.env.clone(), cancellation),
        )
        .await?,
        "git ls-files",
    )?;
    let mut links = HashSet::new();
    for entry in result.stdout.split('\0') {
        if let Some(path) = entry.strip_prefix("160000 ")
            && let Some(tab) = path.find('\t')
        {
            links.insert(path[tab + 1..].to_owned());
        }
    }
    Ok(links)
}

/// The subset of work-tree paths the repository ignores.
///
/// # Errors
///
/// [`GitError`] when `git check-ignore` fails for a reason other than "nothing
/// matched".
pub async fn ignored_paths(
    git: &GitRunner,
    workspace: &GitWorkspace,
    paths: &[String],
    cancellation: Option<&CancellationToken>,
) -> Result<HashSet<String>, GitError> {
    if paths.is_empty() {
        return Ok(HashSet::new());
    }
    let stdin = format!("{}\0", paths.join("\0"));
    let args = strings(&["check-ignore", "-z", "--stdin"]);
    let result = git
        .run(
            &args,
            &run_options(&workspace.root, workspace.env.clone(), cancellation).with_stdin(stdin),
        )
        .await?;
    if result.exit_code == Some(1) {
        return Ok(HashSet::new());
    }
    let result = ok(result, "git check-ignore")?;
    Ok(result
        .stdout
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

fn run_options(
    cwd: &Path,
    env: BTreeMap<String, String>,
    cancellation: Option<&CancellationToken>,
) -> GitRunOptions {
    let mut options = GitRunOptions::new(cwd).with_env(env);
    if let Some(cancellation) = cancellation {
        options.cancellation = Some(cancellation.clone());
    }
    options
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}
