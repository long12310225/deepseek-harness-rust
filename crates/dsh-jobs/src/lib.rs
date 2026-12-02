//! Background job registry and the `job_output` / `job_kill` tools.

#![forbid(unsafe_code)]
#![allow(clippy::items_after_test_module)]

use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

/// Lifecycle of one background job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    /// Still running.
    Running,
    /// Exited with an optional code.
    Exited(Option<i32>),
    /// Killed by the harness.
    Killed,
}

impl JobStatus {
    /// Stable string for tool output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited(_) => "exited",
            Self::Killed => "killed",
        }
    }

    /// Whether the job has stopped.
    #[must_use]
    pub fn is_done(self) -> bool {
        !matches!(self, Self::Running)
    }
}

struct Job {
    id: String,
    command: String,
    child: Mutex<Child>,
    output: Arc<Mutex<String>>,
    status: Mutex<JobStatus>,
}

/// Background jobs by id.
#[derive(Default, Clone)]
pub struct JobRegistry {
    jobs: Arc<Mutex<HashMap<String, Arc<Job>>>>,
}

impl std::fmt::Debug for JobRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JobRegistry")
            .finish_non_exhaustive()
    }
}

impl JobRegistry {
    /// Create an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start one background bash command.
    pub async fn start(&self, command: &str, cwd: &Path) -> Result<String, ToolError> {
        let mut child = Command::new("bash")
            .arg("-c")
            .arg(command)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false)
            .spawn()
            .map_err(|error| {
                ToolError::new("JOB_SPAWN_FAILED", format!("cannot spawn bash: {error}"))
            })?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let id = format!("job-{}", uuid::Uuid::new_v4());
        let job = Arc::new(Job {
            id: id.clone(),
            command: command.to_owned(),
            child: Mutex::new(child),
            output: Arc::new(Mutex::new(String::new())),
            status: Mutex::new(JobStatus::Running),
        });
        if let Some(stdout) = stdout {
            spawn_reader(stdout, job.output.clone());
        }
        if let Some(stderr) = stderr {
            spawn_reader(stderr, job.output.clone());
        }
        let waiter = job.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let mut child = waiter.child.lock().await;
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let mut current = waiter.status.lock().await;
                        if *current == JobStatus::Running {
                            *current = JobStatus::Exited(status.code());
                        }
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        });
        self.jobs.lock().await.insert(id.clone(), job);
        Ok(id)
    }

    /// Read the current output and status.
    pub async fn output(&self, id: &str) -> Option<(String, JobStatus)> {
        let jobs = self.jobs.lock().await;
        let job = jobs.get(id)?;
        Some((job.output.lock().await.clone(), *job.status.lock().await))
    }

    /// Kill one job.
    pub async fn kill(&self, id: &str) -> Result<JobStatus, ToolError> {
        let jobs = self.jobs.lock().await;
        let job = jobs
            .get(id)
            .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("unknown job {id}")))?;
        let mut child = job.child.lock().await;
        let _ = child.start_kill();
        let mut status = job.status.lock().await;
        if *status == JobStatus::Running {
            *status = JobStatus::Killed;
        }
        Ok(*status)
    }

    /// List jobs and their status.
    pub async fn list(&self) -> Vec<(String, String, JobStatus)> {
        let jobs = self.jobs.lock().await;
        let mut output = Vec::new();
        for job in jobs.values() {
            output.push((
                job.id.clone(),
                job.command.clone(),
                *job.status.lock().await,
            ));
        }
        output.sort_by(|left, right| left.0.cmp(&right.0));
        output
    }
}

/// `job_output` tool.
pub struct JobOutputTool {
    jobs: Arc<JobRegistry>,
}

impl JobOutputTool {
    /// Build the tool.
    #[must_use]
    pub fn new(jobs: Arc<JobRegistry>) -> Self {
        Self { jobs }
    }
}

#[async_trait::async_trait]
impl Tool for JobOutputTool {
    fn name(&self) -> &str {
        "job_output"
    }

    fn description(&self) -> &str {
        "Read the output and status of one background job."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "job_id",
                json!({"type": "string", "description": "Job id."}),
            )],
            &["job_id"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("job_id", json!({"type": "string"})),
                ("status", json!({"type": "string"})),
                ("output", json!({"type": "string"})),
            ],
            &["job_id", "status", "output"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let id = arguments
            .get("job_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", "job_id must be a string"))?;
        let (output, status) = self
            .jobs
            .output(id)
            .await
            .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("unknown job {id}")))?;
        let body = if output.is_empty() {
            format!("[{}]", status.as_str())
        } else {
            format!("{output}\n[{}]", status.as_str())
        };
        Ok(ToolOutput::new(
            json!({"job_id": id, "status": status.as_str(), "output": output}),
            vec![json!({"type": "text", "text": body})],
        ))
    }
}

/// `job_kill` tool.
pub struct JobKillTool {
    jobs: Arc<JobRegistry>,
}

impl JobKillTool {
    /// Build the tool.
    #[must_use]
    pub fn new(jobs: Arc<JobRegistry>) -> Self {
        Self { jobs }
    }
}

#[async_trait::async_trait]
impl Tool for JobKillTool {
    fn name(&self) -> &str {
        "job_kill"
    }

    fn description(&self) -> &str {
        "Stop one background job."
    }

    fn parameters(&self) -> Value {
        object_schema(
            &[(
                "job_id",
                json!({"type": "string", "description": "Job id."}),
            )],
            &["job_id"],
        )
    }

    fn output_schema(&self) -> Value {
        object_schema(
            &[
                ("job_id", json!({"type": "string"})),
                ("status", json!({"type": "string"})),
            ],
            &["job_id", "status"],
        )
    }

    async fn execute(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let id = arguments
            .get("job_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::new("INVALID_ARGUMENTS", "job_id must be a string"))?;
        let status = self.jobs.kill(id).await?;
        Ok(ToolOutput::new(
            json!({"job_id": id, "status": status.as_str()}),
            vec![json!({"type": "text", "text": format!("[{}]", status.as_str())})],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(dir: &Path) -> ToolContext {
        ToolContext::new("call", dir)
    }

    #[tokio::test]
    async fn starts_reads_and_kills_jobs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = Arc::new(JobRegistry::new());
        let id = registry
            .start("printf hi; sleep 0.3", dir.path())
            .await
            .expect("start");
        tokio::time::sleep(Duration::from_millis(120)).await;
        let tool = JobOutputTool::new(registry.clone());
        let output = tool
            .execute(&json!({"job_id": id}), &context(dir.path()))
            .await
            .expect("output");
        assert!(output.value["output"].as_str().unwrap().contains("hi"));

        let long = registry
            .start("sleep 5", dir.path())
            .await
            .expect("start long");
        let kill = JobKillTool::new(registry.clone());
        let output = kill
            .execute(&json!({"job_id": long}), &context(dir.path()))
            .await
            .expect("kill");
        assert_eq!(output.value["status"], "killed");
    }
}

fn spawn_reader<R>(mut stream: R, output: Arc<Mutex<String>>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) => break,
                Ok(count) => {
                    output
                        .lock()
                        .await
                        .push_str(&String::from_utf8_lossy(&buffer[..count]));
                }
                Err(_) => break,
            }
        }
    });
}
