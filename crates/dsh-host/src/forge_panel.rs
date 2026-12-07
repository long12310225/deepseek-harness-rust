//! Rust implementation of the Forge panel's local Git reads.
//!
//! The official `forgePanel` Remote resolves a Session through the Host's own
//! agent stack. The Rust host owns that stack, so the local checkout and diff
//! methods are served here instead of through the sidecar.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsh_workspace_changes::{
    GitLimits, GitRunOptions, GitRunResult, GitRunner, compare_text, parse_numstat,
};
use serde_json::{Value, json};

use crate::LiveSessions;

/// Local Forge panel methods backed by one Session source.
#[derive(Debug)]
pub struct ForgePanelRemotes {
    sessions: Arc<LiveSessions>,
    git: GitRunner,
}

/// A Remote fallback that serves Forge locally and delegates the rest.
#[derive(Debug)]
pub struct CompositeRemoteFallback {
    pub(crate) forge: ForgePanelRemotes,
    pub(crate) bridge: crate::remote_fallback::BridgeRemotes,
    pub(crate) questions: Arc<crate::question_channel::BrowserQuestionChannel>,
}

impl CompositeRemoteFallback {
    /// Combine the local Forge panel with the sidecar Remote bridge.
    #[must_use]
    pub fn new(
        forge: ForgePanelRemotes,
        bridge: crate::remote_fallback::BridgeRemotes,
        questions: Arc<crate::question_channel::BrowserQuestionChannel>,
    ) -> Self {
        Self {
            forge,
            bridge,
            questions,
        }
    }

    fn answer_question(&self, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let session_id = args
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let call_id = args.get("callId").and_then(Value::as_str).ok_or_else(|| {
            dsh_web::RpcFailure::gateway(
                "userQuestions/bad-answer",
                "userQuestions/answer",
                "the answer is missing its call id",
            )
        })?;
        let answer = parse_answer(args.get("answer")).ok_or_else(|| {
            dsh_web::RpcFailure::gateway(
                "userQuestions/bad-answer",
                "userQuestions/answer",
                "the answer batch is malformed",
            )
        })?;
        self.questions
            .answer(session_id, call_id, answer)
            .map(Value::Bool)
            .map_err(|message| {
                dsh_web::RpcFailure::gateway(
                    "userQuestions/bad-answer",
                    "userQuestions/answer",
                    &message,
                )
            })
    }
}

fn parse_answer(value: Option<&Value>) -> Option<dsh_interaction::Answer> {
    let rows = value?.get("answers")?.as_array()?;
    let mut answers = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.get("id")?.as_str()?.to_owned();
        let selected = row
            .get("selected")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let mut item = dsh_interaction::AnswerItem::new(id, selected);
        if let Some(custom) = row.get("custom").and_then(Value::as_str) {
            item = item.with_custom(custom);
        }
        answers.push(item);
    }
    Some(dsh_interaction::Answer::new(answers))
}

#[async_trait::async_trait]
impl dsh_web::RemoteFallback for CompositeRemoteFallback {
    async fn invoke(
        &self,
        namespace: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value, dsh_web::RpcFailure> {
        if namespace == "userQuestions" && method == "answer" {
            return self.answer_question(args);
        }
        if namespace == "forgePanel"
            && let Some(result) = self.forge.local(method, args).await
        {
            return result;
        }
        self.bridge.invoke(namespace, method, args).await
    }
}

impl ForgePanelRemotes {
    /// Build over the live Session source.
    #[must_use]
    pub fn new(sessions: Arc<LiveSessions>) -> Self {
        Self {
            sessions,
            git: GitRunner::new("git", GitLimits::default()),
        }
    }

    /// Invoke a local Forge method; `None` means the sidecar should handle it.
    pub async fn invoke_local(
        &self,
        method: &str,
        args: &Value,
    ) -> Option<Result<Value, dsh_web::RpcFailure>> {
        self.local(method, args).await
    }

    async fn local(
        &self,
        method: &str,
        args: &Value,
    ) -> Option<Result<Value, dsh_web::RpcFailure>> {
        match method {
            "refresh" | "revisit" => Some(Ok(Value::Null)),
            "hostReadiness" => Some(Ok(json!({
                "state": "unavailable",
                "message": "No code host provider is configured in this build",
                "signIn": null,
            }))),
            "localDiff" | "localText" | "diffBases" | "localCommits" | "worktreeBases" => {
                Some(self.session_read(method, args).await)
            }
            "localWrite" => Some(self.session_write(args).await),
            _ => None,
        }
    }

    async fn session_read(&self, method: &str, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let cwd = dsh_web::SessionSource::artifact(&*self.sessions, session_id)
            .ok()
            .and_then(|artifact| artifact.header.cwd)
            .ok_or_else(|| {
                dsh_web::RpcFailure::gateway(
                    "forgePanel/not-a-checkout",
                    &format!("forgePanel/{method}"),
                    "the Session has no working directory",
                )
            })?;
        match method {
            "localDiff" => self.local_diff(&cwd, args).await,
            "localText" => self.local_text(&cwd, args).await,
            "diffBases" => self.diff_bases(&cwd, args).await,
            "localCommits" => self.local_commits(&cwd, args).await,
            "worktreeBases" => self.worktree_bases(&cwd, args).await,
            _ => Err(dsh_web::RpcFailure::gateway(
                "gateway/invocation-unavailable",
                method,
                "not a local forgePanel method",
            )),
        }
    }

    async fn git(&self, cwd: &str, args: &[&str]) -> Result<GitRunResult, String> {
        let argv = args
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>();
        self.git
            .run(&argv, &GitRunOptions::new(PathBuf::from(cwd)))
            .await
            .map_err(|error| error.message)
    }

    async fn git_ok(&self, cwd: &str, args: &[&str]) -> Result<GitRunResult, String> {
        let result = self.git(cwd, args).await?;
        if result.exit_code == Some(0) {
            Ok(result)
        } else {
            Err(result.stderr.trim().to_owned())
        }
    }

    async fn show(&self, cwd: &str, spec: &str) -> Option<String> {
        self.git(cwd, &["show", spec])
            .await
            .ok()
            .filter(|result| result.exit_code == Some(0))
            .map(|result| result.stdout)
    }

    async fn local_diff(&self, cwd: &str, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let scope = args
            .get("scope")
            .cloned()
            .unwrap_or_else(|| json!({"kind":"uncommitted"}));
        let kind = scope
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("uncommitted");
        let (range, base) = match kind {
            "staged" => (vec!["--cached".to_owned()], None),
            "unstaged" => (Vec::new(), None),
            "branch" => {
                let head = scope.get("head").and_then(Value::as_str);
                let base = scope.get("base").and_then(Value::as_str);
                let commit_range = scope.get("commits").and_then(|value| {
                    Some((
                        value.get("from")?.as_str()?.to_owned(),
                        value.get("to")?.as_str()?.to_owned(),
                    ))
                });
                let (from, to) = match commit_range {
                    Some((from, to)) => (from, to),
                    None => {
                        let to = head.unwrap_or("HEAD").to_owned();
                        let from = match base {
                            Some(base) => base.to_owned(),
                            None => self
                                .git_ok(cwd, &["merge-base", "HEAD", &to])
                                .await
                                .map(|result| result.stdout.trim().to_owned())
                                .map_err(|message| {
                                    dsh_web::RpcFailure::gateway(
                                        "forgePanel/no-fork-point",
                                        "forgePanel/localDiff",
                                        &message,
                                    )
                                })?,
                        };
                        (from, to)
                    }
                };
                (vec![format!("{from}..{to}")], Some(from))
            }
            _ => (vec!["HEAD".to_owned()], None),
        };
        let mut command = vec![
            "diff".to_owned(),
            "--numstat".to_owned(),
            "-z".to_owned(),
            "--no-color".to_owned(),
        ];
        command.extend(range);
        let command_refs = command.iter().map(String::as_str).collect::<Vec<_>>();
        let result = self.git(cwd, &command_refs).await.map_err(|message| {
            dsh_web::RpcFailure::gateway("forgePanel/diff-failed", "forgePanel/localDiff", &message)
        })?;
        let entries = if result.exit_code == Some(0) {
            parse_numstat(&result.stdout).unwrap_or_default()
        } else {
            return Err(dsh_web::RpcFailure::gateway(
                "forgePanel/diff-failed",
                "forgePanel/localDiff",
                result.stderr.trim(),
            ));
        };
        let mut files = Vec::with_capacity(entries.len());
        for entry in entries {
            let path = entry.path.clone();
            let before_spec = match kind {
                "staged" => Some(format!("HEAD:{path}")),
                "unstaged" => Some(format!(":{path}")),
                "branch" => base.as_ref().map(|base| format!("{base}:{path}")),
                _ => Some(format!("HEAD:{path}")),
            };
            let after_spec = match kind {
                "staged" => Some(format!(":{path}")),
                "branch" => scope
                    .get("head")
                    .and_then(Value::as_str)
                    .map(|head| format!("{head}:{path}")),
                _ => None,
            };
            let before = match before_spec {
                Some(spec) => self.show(cwd, &spec).await,
                None => None,
            };
            let after = match after_spec {
                Some(spec) => self.show(cwd, &spec).await,
                None => std::fs::read_to_string(Path::new(cwd).join(&path)).ok(),
            };
            let binary = entry.binary
                || before.as_deref().is_some_and(|text| text.contains('\0'))
                || after.as_deref().is_some_and(|text| text.contains('\0'));
            let comparison = if binary {
                None
            } else {
                Some(compare_text(before.as_deref(), after.as_deref(), 2_000))
            };
            let status = if before.is_none() {
                "added"
            } else if after.is_none() {
                "deleted"
            } else {
                "modified"
            };
            let hunks = comparison
                .as_ref()
                .map(|comparison| serde_json::to_value(&comparison.hunks).unwrap_or(Value::Null))
                .unwrap_or_else(|| json!([]));
            let digest = format!(
                "{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(
                    after.as_deref().unwrap_or_default().as_bytes()
                )
            );
            files.push(json!({
                "path": path,
                "previousPath": null,
                "status": status,
                "binary": binary,
                "oversized": false,
                "untracked": false,
                "submodule": false,
                "additions": comparison.as_ref().map_or(entry.added.max(0), |comparison| i64::try_from(comparison.added).unwrap_or(i64::MAX)),
                "deletions": comparison.as_ref().map_or(entry.deleted.max(0), |comparison| i64::try_from(comparison.deleted).unwrap_or(i64::MAX)),
                "hunks": hunks,
                "layer": "implementation",
                "digest": digest,
            }));
        }
        Ok(json!({
            "base": base,
            "files": files,
            "omitted": 0,
        }))
    }

    fn write_paths(write: &Value) -> Vec<String> {
        let mut paths = Vec::new();
        if let Some(files) = write.get("files").and_then(Value::as_array) {
            for file in files {
                if let Some(path) = file.get("path").and_then(Value::as_str) {
                    paths.push(path.to_owned());
                }
            }
        }
        if let Some(list) = write.get("paths").and_then(Value::as_array) {
            for path in list {
                if let Some(path) = path.as_str() {
                    paths.push(path.to_owned());
                }
            }
        }
        paths
    }

    fn safe_relative(path: &str) -> bool {
        !Path::new(path).is_absolute() && !path.split('/').any(|part| part == "..")
    }

    async fn session_write(&self, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let cwd = dsh_web::SessionSource::artifact(&*self.sessions, session_id)
            .ok()
            .and_then(|artifact| artifact.header.cwd)
            .ok_or_else(|| {
                dsh_web::RpcFailure::gateway(
                    "forgePanel/not-a-checkout",
                    "forgePanel/localWrite",
                    "the Session has no working directory",
                )
            })?;
        let write = args.get("write").cloned().unwrap_or(Value::Null);
        let kind = write
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let paths = Self::write_paths(&write);
        if paths.is_empty() || paths.iter().any(|path| !Self::safe_relative(path)) {
            return Err(dsh_web::RpcFailure::gateway(
                "forgePanel/diff-failed",
                "forgePanel/localWrite",
                "the write names no safe path",
            ));
        }
        if (kind == "stage" || kind == "restore")
            && let Some(files) = write.get("files").and_then(Value::as_array)
        {
            for file in files {
                let Some(path) = file.get("path").and_then(Value::as_str) else {
                    continue;
                };
                let Some(expected) = file.get("digest").and_then(Value::as_str) else {
                    continue;
                };
                if let Ok(current) = std::fs::read_to_string(Path::new(&cwd).join(path)) {
                    let digest = format!(
                        "{:x}",
                        <sha2::Sha256 as sha2::Digest>::digest(current.as_bytes())
                    );
                    if digest != expected {
                        return Err(dsh_web::RpcFailure::gateway(
                            "forgePanel/local-stale",
                            "forgePanel/localWrite",
                            "the file changed since the reader saw it",
                        ));
                    }
                }
            }
        }
        let undo = if kind == "stage" || kind == "unstage" {
            self.git_ok(&cwd, &["write-tree"])
                .await
                .ok()
                .map(|result| result.stdout.trim().to_owned())
        } else {
            None
        };
        let mut command = match kind {
            "stage" => vec!["add".to_owned(), "--".to_owned()],
            "unstage" => vec!["restore".to_owned(), "--staged".to_owned(), "--".to_owned()],
            "restore" => vec!["checkout".to_owned(), "--".to_owned()],
            "reindex" => {
                let tree = write
                    .get("tree")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if tree.is_empty() {
                    return Err(dsh_web::RpcFailure::gateway(
                        "forgePanel/diff-failed",
                        "forgePanel/localWrite",
                        "reindex needs a tree",
                    ));
                }
                vec![
                    "restore".to_owned(),
                    format!("--source={tree}"),
                    "--staged".to_owned(),
                    "--".to_owned(),
                ]
            }
            _ => {
                return Err(dsh_web::RpcFailure::gateway(
                    "forgePanel/diff-failed",
                    "forgePanel/localWrite",
                    "unknown write kind",
                ));
            }
        };
        command.extend(paths);
        let command_refs = command.iter().map(String::as_str).collect::<Vec<_>>();
        self.git_ok(&cwd, &command_refs).await.map_err(|message| {
            dsh_web::RpcFailure::gateway(
                "forgePanel/diff-failed",
                "forgePanel/localWrite",
                &message,
            )
        })?;
        Ok(json!({ "undo": undo }))
    }

    async fn worktree_bases(&self, cwd: &str, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        let current = self
            .git_ok(cwd, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .ok()
            .map(|result| result.stdout.trim().to_owned())
            .filter(|branch| !branch.is_empty() && branch != "HEAD");
        let refs = self
            .git_ok(
                cwd,
                &[
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(refname)%00%(symref)",
                    "refs/heads",
                    "refs/remotes",
                ],
            )
            .await
            .map_err(|message| {
                dsh_web::RpcFailure::gateway(
                    "forgePanel/diff-failed",
                    "forgePanel/worktreeBases",
                    &message,
                )
            })?;
        let mut local = Vec::new();
        let mut defaults = Vec::new();
        let mut remotes: std::collections::BTreeMap<String, Vec<Value>> =
            std::collections::BTreeMap::new();
        for line in refs.stdout.lines() {
            let mut parts = line.splitn(2, '\0');
            let Some(reference) = parts.next() else {
                continue;
            };
            let symref = parts.next().unwrap_or_default();
            if let Some(name) = reference.strip_prefix("refs/heads/") {
                if query.is_empty() || name.to_lowercase().contains(&query) {
                    local.push(json!({ "ref": reference, "name": name }));
                }
            } else if let Some(rest) = reference.strip_prefix("refs/remotes/") {
                if let Some(remote) = rest.strip_suffix("/HEAD") {
                    let target = symref.trim();
                    if let Some(branch) = target.strip_prefix(&format!("refs/remotes/{remote}/")) {
                        defaults.push(json!({
                            "ref": target,
                            "name": branch,
                            "remote": remote,
                        }));
                    }
                    continue;
                }
                let Some((remote, branch)) = rest.split_once('/') else {
                    continue;
                };
                if query.is_empty() || branch.to_lowercase().contains(&query) {
                    remotes
                        .entry(remote.to_owned())
                        .or_default()
                        .push(json!({ "ref": reference, "name": branch }));
                }
            }
        }
        local.truncate(40);
        let mut remote_rows = Vec::with_capacity(remotes.len());
        for (remote, branches) in remotes {
            let repository = self
                .git_ok(cwd, &["remote", "get-url", &remote])
                .await
                .ok()
                .map(|result| result.stdout.trim().to_owned())
                .filter(|url| !url.is_empty());
            let mut branches = branches;
            branches.truncate(40);
            remote_rows.push(json!({
                "name": remote,
                "repository": repository,
                "branches": branches,
            }));
        }
        let current_row = current.as_ref().map(|branch| {
            json!({
                "ref": format!("refs/heads/{branch}"),
                "name": branch,
            })
        });
        Ok(json!({
            "current": current_row,
            "defaults": defaults,
            "local": local,
            "remotes": remote_rows,
        }))
    }

    async fn local_text(&self, cwd: &str, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let path = args.get("path").and_then(Value::as_str).ok_or_else(|| {
            dsh_web::RpcFailure::gateway(
                "gateway/invalid-params",
                "forgePanel/localText",
                "path is required",
            )
        })?;
        if Path::new(path).is_absolute() || path.split('/').any(|part| part == "..") {
            return Err(dsh_web::RpcFailure::gateway(
                "forgePanel/diff-failed",
                "forgePanel/localText",
                "path escapes the checkout",
            ));
        }
        let scope = args
            .get("scope")
            .cloned()
            .unwrap_or_else(|| json!({"kind":"uncommitted"}));
        let kind = scope
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("uncommitted");
        let text = match kind {
            "staged" => self.show(cwd, &format!(":{path}")).await,
            "branch" => match scope.get("head").and_then(Value::as_str) {
                Some(head) => self.show(cwd, &format!("{head}:{path}")).await,
                None => std::fs::read_to_string(Path::new(cwd).join(path)).ok(),
            },
            _ => std::fs::read_to_string(Path::new(cwd).join(path)).ok(),
        };
        text.map(Value::String).ok_or_else(|| {
            dsh_web::RpcFailure::gateway(
                "forgePanel/diff-failed",
                "forgePanel/localText",
                "file is not readable",
            )
        })
    }

    async fn diff_bases(&self, cwd: &str, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        let result = self
            .git_ok(
                cwd,
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(refname:short)",
                    "refs/heads",
                    "refs/remotes",
                ],
            )
            .await
            .map_err(|message| {
                dsh_web::RpcFailure::gateway(
                    "forgePanel/diff-failed",
                    "forgePanel/diffBases",
                    &message,
                )
            })?;
        let mut local = Vec::new();
        let mut remote = Vec::new();
        for line in result.stdout.lines() {
            let mut parts = line.splitn(2, '\0');
            let Some(reference) = parts.next() else {
                continue;
            };
            let Some(name) = parts.next() else { continue };
            if !name.to_lowercase().contains(&query) || name == "HEAD" {
                continue;
            }
            let row = json!({ "ref": reference, "name": name });
            if reference.starts_with("refs/remotes/") {
                remote.push(row);
            } else {
                local.push(row);
            }
        }
        local.truncate(40);
        remote.truncate(40);
        Ok(json!({
            "automatic": null,
            "remote": remote,
            "local": local,
        }))
    }

    async fn local_commits(&self, cwd: &str, args: &Value) -> Result<Value, dsh_web::RpcFailure> {
        let head = args.get("head").and_then(Value::as_str).unwrap_or("HEAD");
        let base = match args.get("base").and_then(Value::as_str) {
            Some(base) => base.to_owned(),
            None => self
                .git_ok(cwd, &["merge-base", "HEAD", head])
                .await
                .map(|result| result.stdout.trim().to_owned())
                .map_err(|message| {
                    dsh_web::RpcFailure::gateway(
                        "forgePanel/no-fork-point",
                        "forgePanel/localCommits",
                        &message,
                    )
                })?,
        };
        let range = format!("{base}..{head}");
        let result = self
            .git_ok(
                cwd,
                &[
                    "log",
                    "--reverse",
                    "--format=%H%x00%P%x00%s%x00%an%x00%aI",
                    &range,
                ],
            )
            .await
            .map_err(|message| {
                dsh_web::RpcFailure::gateway(
                    "forgePanel/diff-failed",
                    "forgePanel/localCommits",
                    &message,
                )
            })?;
        let head_sha = self
            .git_ok(cwd, &["rev-parse", head])
            .await
            .map(|result| result.stdout.trim().to_owned())
            .unwrap_or_else(|_| head.to_owned());
        let commits = result
            .stdout
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\0');
                let sha = parts.next()?.to_owned();
                let parent = parts
                    .next()
                    .and_then(|parents| parents.split_whitespace().next().map(str::to_owned));
                let title = parts.next().unwrap_or_default().to_owned();
                let author = parts
                    .next()
                    .map(str::to_owned)
                    .filter(|author| !author.is_empty());
                let authored_at = parts.next().unwrap_or_default().to_owned();
                Some(json!({
                    "sha": sha,
                    "parent": parent,
                    "title": title,
                    "author": author,
                    "authoredAt": authored_at,
                }))
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "headSha": head_sha,
            "commits": commits,
            "truncated": false,
        }))
    }
}
