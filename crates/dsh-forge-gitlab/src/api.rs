//! GitLab REST and GraphQL reads and writes through `glab api`, with failures
//! mapped to forge codes.
//!
//! Ports `packages/experimental/forge-gitlab/src/api.ts`.

use std::sync::LazyLock;

use dsh_forge::{ActionFailureCode, ForgeActionFailure, ForgeFailure};
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::glab::{GlabError, GlabOutput, GlabRunner};

/// A GraphQL refusal of a query over GitLab's complexity or size limits.
pub static QUERY_LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)exceeds max complexity|Query too large|exceeds max depth").expect("limit")
});
static HTTP_STATUS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(HTTP (\d{3})\)").expect("status"));
static AUTHENTICATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bUnauthenticated\b|glab auth login|401 Unauthorized|\(HTTP 401\)|invalid_token",
    )
    .expect("auth")
});
static HEADER_BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\r?\n\r?\n").expect("header break"));
static TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^x-total:\s*(\d+)\s*$").expect("total"));

/// A parsed REST page and its `X-Total` count.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiPage {
    /// Parsed body.
    pub body: Value,
    /// Count of all entries, or `None` when GitLab omits it.
    pub total: Option<u64>,
}

/// The answer to a write: its parsed body once accepted, else the status,
/// body, and coded failure.
#[derive(Clone, Debug, PartialEq)]
pub enum WriteResult {
    /// GitLab accepted the write.
    Accepted(Value),
    /// GitLab did not accept the write.
    Refused {
        /// HTTP status when GitLab named one.
        status: Option<u16>,
        /// Parsed body when one parsed.
        body: Option<Value>,
        /// Coded failure.
        failure: ForgeActionFailure,
    },
}

/// A GraphQL mutation's payload once GitLab applied it.
#[derive(Clone, Debug, PartialEq)]
pub enum MutationOutcome {
    /// GitLab applied the mutation and returned this payload.
    Applied(Value),
    /// GitLab refused the mutation.
    Failure(ForgeActionFailure),
}

/// Reads and writes one GitLab host through a `glab` runner.
pub struct GitLabApi {
    glab: std::sync::Arc<dyn GlabRunner>,
}

impl std::fmt::Debug for GitLabApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("GitLabApi").finish_non_exhaustive()
    }
}

impl GitLabApi {
    /// Build the API over one runner.
    #[must_use]
    pub fn new(glab: std::sync::Arc<dyn GlabRunner>) -> Self {
        Self { glab }
    }

    /// Read a REST resource as JSON.
    ///
    /// # Errors
    ///
    /// The mapped `glab` failure.
    pub async fn rest(
        &self,
        host: &str,
        path: &str,
        cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure> {
        let args = vec![
            "api".to_owned(),
            "--hostname".to_owned(),
            host.to_owned(),
            path.to_owned(),
        ];
        match self.attempt(&args, None, cancellation).await {
            Ok(output) => parse(output),
            Err(failure) => Err(failure),
        }
    }

    /// Read one REST page with GitLab's `X-Total` count.
    ///
    /// # Errors
    ///
    /// The mapped `glab` failure.
    pub async fn rest_page(
        &self,
        host: &str,
        path: &str,
        cancellation: &CancellationToken,
    ) -> Result<ApiPage, ForgeFailure> {
        let args = vec![
            "api".to_owned(),
            "-i".to_owned(),
            "--hostname".to_owned(),
            host.to_owned(),
            path.to_owned(),
        ];
        let output = self.attempt(&args, None, cancellation).await?;
        if output.exit_code != 0 {
            return Err(failure_of(&output));
        }
        let (headers, body) = match HEADER_BREAK.find(&output.stdout) {
            Some(found) => (
                &output.stdout[..found.start()],
                &output.stdout[found.end()..],
            ),
            None => ("", output.stdout.as_str()),
        };
        let total = TOTAL
            .captures(headers)
            .and_then(|captures| captures.get(1))
            .and_then(|digits| digits.as_str().parse().ok());
        let parsed = parse(GlabOutput {
            exit_code: 0,
            stdout: body.to_owned(),
            stderr: output.stderr,
        })?;
        Ok(ApiPage {
            body: parsed,
            total,
        })
    }

    /// Read a REST resource as text.
    ///
    /// # Errors
    ///
    /// The mapped `glab` failure.
    pub async fn rest_text(
        &self,
        host: &str,
        path: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, ForgeFailure> {
        let args = vec![
            "api".to_owned(),
            "--hostname".to_owned(),
            host.to_owned(),
            path.to_owned(),
        ];
        let output = self.attempt(&args, None, cancellation).await?;
        if output.exit_code == 0 {
            Ok(output.stdout)
        } else {
            Err(failure_of(&output))
        }
    }

    /// Run a GraphQL query whose document and variables travel as JSON on stdin.
    ///
    /// # Errors
    ///
    /// A coded failure; a query over GitLab's complexity or size limits is
    /// `too-large`.
    pub async fn graphql(
        &self,
        host: &str,
        query: &str,
        variables: &Value,
        cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure> {
        let args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "--hostname".to_owned(),
            host.to_owned(),
            "--input".to_owned(),
            "-".to_owned(),
            "-H".to_owned(),
            "Content-Type: application/json".to_owned(),
        ];
        let input = serde_json::json!({"query": query, "variables": variables}).to_string();
        let output = self.attempt(&args, Some(input), cancellation).await?;
        let body = json(&output.stdout);
        let errors = body.as_ref().map(graphql_errors).unwrap_or_default();
        if !errors.is_empty() {
            let message = errors.join("; ");
            let code = if QUERY_LIMIT.is_match(&message) {
                "too-large"
            } else if AUTHENTICATION.is_match(&message) {
                "unauthenticated"
            } else {
                "unavailable"
            };
            return Err(failure(code, message));
        }
        if output.exit_code != 0 {
            return Err(failure_of(&output));
        }
        let data = body.as_ref().and_then(|body| body.get("data"));
        match data {
            Some(Value::Object(_)) => Ok(data.cloned().unwrap_or(Value::Null)),
            _ => Err(failure("unavailable", "GitLab returned no GraphQL data")),
        }
    }

    /// Send one REST or GraphQL write once, without retrying.
    pub async fn write(
        &self,
        host: &str,
        args: &[String],
        cancellation: &CancellationToken,
        input: Option<String>,
    ) -> WriteResult {
        let mut argv = vec!["api".to_owned(), "--hostname".to_owned(), host.to_owned()];
        argv.extend_from_slice(args);
        let output = match self
            .glab
            .run(&argv, input.map(String::into_bytes), cancellation)
            .await
        {
            Ok(output) => output,
            Err(GlabError::Timeout { .. } | GlabError::OutputLimit { .. }) => {
                return WriteResult::Refused {
                    status: None,
                    body: None,
                    failure: action_failure(ActionFailureCode::Unknown, "glab could not finish"),
                };
            }
            Err(GlabError::Unavailable(message)) => {
                return WriteResult::Refused {
                    status: None,
                    body: None,
                    failure: action_failure(ActionFailureCode::Failed, message),
                };
            }
            Err(error) => {
                return WriteResult::Refused {
                    status: None,
                    body: None,
                    failure: action_failure(ActionFailureCode::Unknown, error.to_string()),
                };
            }
        };
        let body = json(&output.stdout);
        if output.exit_code == 0 {
            return WriteResult::Accepted(body.unwrap_or(Value::Null));
        }
        let message = last_line(&output.stderr)
            .or_else(|| last_line(&output.stdout))
            .unwrap_or_else(|| format!("glab exited with status {}", output.exit_code));
        let status = HTTP_STATUS
            .captures(&output.stderr)
            .and_then(|captures| captures.get(1))
            .and_then(|digits| digits.as_str().parse::<u16>().ok());
        let code = if status == Some(401)
            || (status.is_none() && AUTHENTICATION.is_match(&output.stderr))
        {
            ActionFailureCode::Unauthenticated
        } else if status.is_some_and(|status| status < 500) {
            ActionFailureCode::Failed
        } else {
            ActionFailureCode::Unknown
        };
        WriteResult::Refused {
            status,
            body,
            failure: action_failure(code, message),
        }
    }

    /// Run one GraphQL mutation once.
    pub async fn mutate(
        &self,
        host: &str,
        query: &str,
        variables: &Value,
        field: &str,
        cancellation: &CancellationToken,
    ) -> MutationOutcome {
        let args = vec![
            "graphql".to_owned(),
            "--input".to_owned(),
            "-".to_owned(),
            "-H".to_owned(),
            "Content-Type: application/json".to_owned(),
        ];
        let input = serde_json::json!({"query": query, "variables": variables}).to_string();
        let written = self.write(host, &args, cancellation, Some(input)).await;
        let (ok, body, failure) = match written {
            WriteResult::Accepted(body) => (true, Some(body), None),
            WriteResult::Refused { body, failure, .. } => (false, body, Some(failure)),
        };
        let payload = body
            .as_ref()
            .and_then(|body| body.get("data"))
            .and_then(|data| data.get(field))
            .filter(|payload| payload.is_object());
        if let Some(payload) = payload {
            if let Some(errors) = payload.get("errors").and_then(Value::as_array) {
                let messages: Vec<&str> = errors.iter().filter_map(Value::as_str).collect();
                if !messages.is_empty() {
                    return MutationOutcome::Failure(action_failure(
                        ActionFailureCode::Failed,
                        messages.join("; "),
                    ));
                }
            }
            if ok {
                return MutationOutcome::Applied(payload.clone());
            }
        }
        let messages: Vec<String> = body
            .as_ref()
            .and_then(|body| body.get("errors"))
            .and_then(Value::as_array)
            .map(|errors| {
                errors
                    .iter()
                    .filter_map(|error| error.get("message").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if !messages.is_empty() {
            let message = messages.join("; ");
            return MutationOutcome::Failure(action_failure(
                if AUTHENTICATION.is_match(&message) {
                    ActionFailureCode::Unauthenticated
                } else {
                    ActionFailureCode::Failed
                },
                message,
            ));
        }
        if ok {
            MutationOutcome::Failure(action_failure(
                ActionFailureCode::Unknown,
                format!("unexpected GitLab response to {field}"),
            ))
        } else {
            MutationOutcome::Failure(failure.unwrap_or_else(|| {
                action_failure(ActionFailureCode::Unknown, "glab could not finish")
            }))
        }
    }

    async fn attempt(
        &self,
        args: &[String],
        input: Option<String>,
        cancellation: &CancellationToken,
    ) -> Result<GlabOutput, ForgeFailure> {
        match self
            .glab
            .run(args, input.map(String::into_bytes), cancellation)
            .await
        {
            Ok(output) => Ok(output),
            Err(GlabError::OutputLimit { .. }) => {
                Err(failure("too-large", "glab output exceeds maxOutputBytes"))
            }
            Err(GlabError::Unavailable(message)) => Err(failure("unavailable", message)),
            Err(GlabError::Timeout { .. }) => Err(failure("unavailable", "glab timed out")),
            Err(error) => Err(failure("unavailable", error.to_string())),
        }
    }
}

fn parse(output: GlabOutput) -> Result<Value, ForgeFailure> {
    if output.exit_code != 0 {
        return Err(failure_of(&output));
    }
    json(&output.stdout)
        .ok_or_else(|| failure("unavailable", "GitLab returned output that is not JSON"))
}

/// Map a failed `glab api` run to a forge failure.
#[must_use]
pub fn failure_of(output: &GlabOutput) -> ForgeFailure {
    let message = last_line(&output.stderr)
        .or_else(|| last_line(&output.stdout))
        .unwrap_or_else(|| format!("glab exited with status {}", output.exit_code));
    let status = HTTP_STATUS
        .captures(&output.stderr)
        .and_then(|captures| captures.get(1))
        .map(|digits| digits.as_str());
    if status == Some("404") {
        return failure("not-found", message);
    }
    if AUTHENTICATION.is_match(&output.stderr) || status == Some("401") {
        return failure("unauthenticated", message);
    }
    if status == Some("406") || status == Some("413") {
        return failure("too-large", message);
    }
    failure("unavailable", message)
}

fn json(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

fn graphql_errors(body: &Value) -> Vec<String> {
    body.get("errors")
        .and_then(Value::as_array)
        .map(|errors| {
            errors
                .iter()
                .map(|error| {
                    error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("GitLab reported a GraphQL error")
                        .to_owned()
                })
                .collect()
        })
        .unwrap_or_default()
}

fn last_line(text: &str) -> Option<String> {
    let line = text
        .split('\n')
        .map(|line| {
            line.trim()
                .strip_prefix("glab:")
                .unwrap_or(line.trim())
                .trim_start_matches("ERROR")
                .trim()
        })
        .rfind(|line| !line.is_empty())?;
    Some(line.to_owned())
}

fn failure(code: &str, message: impl Into<String>) -> ForgeFailure {
    ForgeFailure {
        code: code.to_owned(),
        message: message.into(),
    }
}

fn action_failure(code: ActionFailureCode, message: impl Into<String>) -> ForgeActionFailure {
    ForgeActionFailure {
        code,
        message: message.into(),
    }
}
