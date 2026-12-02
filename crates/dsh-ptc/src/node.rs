//! The Node PTC provider: one managed `node` process per program, speaking the
//! newline JSON control channel described in [`crate::wire`].
//!
//! The provider is stateless: [`NodePtcRuntime::program_format`] is
//! `function-body`, [`NodePtcRuntime::retains_state`] is false, and every run
//! starts a fresh process. TypeScript is erased inside the child, so the host
//! never embeds a JavaScript engine.

use crate::output::OutputLedger;
use crate::runtime::{PtcRuntime, PtcTimeout, clamp_timeout, resolve_cwd, validate_bindings};
use crate::types::{
    PtcBindingFunction, PtcFailureKind, PtcOutput, PtcProgramFormat, PtcRunFailure, PtcRunRequest,
    PtcRunResult, PtcRunSandbox, PtcRunSpec, PtcTimeoutChoice,
};
use crate::wire::{
    PROGRAM_PROTOCOL_VERSION, WireFrame, decode, encode_call, encode_error, encode_notify,
    encode_result, read_program_result,
};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// The per-call execution instructions the model sees for this provider.
pub const PER_CALL_EXECUTION_INSTRUCTIONS: &str = "The program is the body of an async TypeScript function; only erasable syntax is accepted, with no enum or namespaces. Type annotations are advisory. Top-level await and return are supported. Use inspect(...values) to display output. Do not use console. Use the raw form of a template literal only for short text whose backslashes must stay exactly as written, such as a regular expression; write other text, in particular file contents and commands, as ordinary strings. Write file contents as an array of quoted strings, one line each, joined with newlines; never as one template literal. Each call runs in a fresh Node process. Node APIs are available through await import(...). Relative paths use the supplied working directory; process.env starts empty. Direct filesystem access follows this execution's sandbox policy.";

/// Deployment-varying runtime bounds and launch choices.
#[derive(Clone, Debug)]
pub struct NodePtcConfig {
    /// The Node executable (name or absolute path).
    pub node_executable: PathBuf,
    /// Default elapsed deadline, including nested tool and approval waits.
    pub timeout_ms: u64,
    /// Maximum numeric elapsed budget accepted by `resolve`.
    pub max_timeout_ms: u64,
    /// Combined serialized output and completion or diagnostic cap.
    pub max_output_bytes: usize,
    /// Maximum control message, outstanding binding-argument and queued
    /// control-output bytes.
    pub max_message_bytes: usize,
    /// Maximum simultaneous host binding calls accepted from a program.
    pub max_pending_calls: usize,
    /// Managed process termination and output-drain grace, in milliseconds.
    pub grace_ms: u64,
    /// Deployment file-policy mode, or `None` when the composition has no
    /// sandbox policy seam mounted.
    pub sandbox_mode: Option<String>,
}

impl Default for NodePtcConfig {
    fn default() -> Self {
        Self {
            node_executable: PathBuf::from("node"),
            timeout_ms: 120_000,
            max_timeout_ms: 600_000,
            max_output_bytes: 67_108_864,
            max_message_bytes: 134_217_728,
            max_pending_calls: 128,
            grace_ms: 3_000,
            sandbox_mode: None,
        }
    }
}

impl NodePtcConfig {
    /// Validate the configured bounds.
    ///
    /// # Errors
    ///
    /// Returns the oracle's diagnostics for a non-positive bound, an output cap
    /// below four bytes, or a timer beyond the supported range.
    pub fn validate(&self) -> Result<(), String> {
        for (key, value) in [
            ("timeoutMs", self.timeout_ms),
            ("maxTimeoutMs", self.max_timeout_ms),
            ("graceMs", self.grace_ms),
        ] {
            if value == 0 {
                return Err(format!(
                    "ptc-runtime-node: {key} must be positive and finite"
                ));
            }
            if value > i32::MAX as u64 {
                return Err(format!(
                    "ptc-runtime-node: {key} exceeds the supported timer range"
                ));
            }
        }
        if self.max_output_bytes < 4 {
            return Err(
                "ptc-runtime-node: maxOutputBytes must be an integer of at least 4".to_owned(),
            );
        }
        if self.max_message_bytes == 0 {
            return Err("ptc-runtime-node: maxMessageBytes must be positive".to_owned());
        }
        if self.max_pending_calls == 0 {
            return Err("ptc-runtime-node: maxPendingCalls must be positive".to_owned());
        }
        Ok(())
    }
}

/// One managed run's terminal outcome: a validated program result, or a failure
/// kind and its diagnostic.
type RunOutcome = Result<crate::wire::ProgramResult, (PtcFailureKind, String)>;

/// The Node PTC provider.
pub struct NodePtcRuntime {
    config: NodePtcConfig,
    bootstrap_path: PathBuf,
    _directory: tempfile::TempDir,
}

impl std::fmt::Debug for NodePtcRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NodePtcRuntime")
            .field("language", &"typescript")
            .field("isolation", &"process")
            .field("program_format", &PtcProgramFormat::FunctionBody.as_str())
            .field("timeout", &self.timeout())
            .finish()
    }
}

impl NodePtcRuntime {
    /// Create the provider: validate bounds and materialize the bootstrap.
    ///
    /// # Errors
    ///
    /// Returns the configuration diagnostic or the bootstrap write failure.
    pub fn new(config: NodePtcConfig) -> Result<Self, String> {
        config.validate()?;
        let directory = tempfile::Builder::new()
            .prefix("dsh-ptc-")
            .tempdir()
            .map_err(|error| {
                format!("ptc-runtime-node: cannot create the bootstrap directory: {error}")
            })?;
        let bootstrap_path = directory.path().join("node_bootstrap.mjs");
        std::fs::write(
            &bootstrap_path,
            include_str!("../assets/node_bootstrap.mjs"),
        )
        .map_err(|error| format!("ptc-runtime-node: cannot write the bootstrap: {error}"))?;
        Ok(Self {
            config,
            bootstrap_path,
            _directory: directory,
        })
    }

    /// The configured bounds.
    #[must_use]
    pub fn config(&self) -> &NodePtcConfig {
        &self.config
    }

    /// The bootstrap script path, materialized for this provider.
    #[must_use]
    pub fn bootstrap_path(&self) -> &Path {
        &self.bootstrap_path
    }

    fn boot_data(&self, spec: &PtcRunSpec) -> serde_json::Value {
        let namespaces: Vec<serde_json::Value> = spec
            .bindings
            .iter()
            .map(|namespace| {
                let mut value = serde_json::json!({
                    "global": namespace.global,
                    "names": namespace.functions.keys().collect::<Vec<_>>(),
                });
                if let Some(error_class) = namespace.error_class.as_ref() {
                    value["errorClass"] = serde_json::json!({
                        "name": error_class.name,
                        "memberNameProperty": error_class.member_name_property,
                    });
                }
                value
            })
            .collect();
        serde_json::json!({
            "code": spec.program,
            "programFormat": PtcProgramFormat::FunctionBody.as_str(),
            "retainsState": false,
            "discardCompletion": spec.discard_completion,
            "namespaces": namespaces,
            "maxOutputBytes": self.config.max_output_bytes,
        })
    }

    fn sandbox(&self) -> Option<PtcRunSandbox> {
        self.config.sandbox_mode.as_ref().map(|mode| PtcRunSandbox {
            mode: mode.clone(),
            denied: false,
            enforcement: None,
        })
    }

    async fn spawn(&self, cwd: &Path) -> std::io::Result<Child> {
        let mut command = Command::new(&self.config.node_executable);
        command
            .arg(&self.bootstrap_path)
            .arg(self.config.max_message_bytes.to_string())
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        command.env_clear();
        // The oracle starts the child with a cleared environment. Keep only the
        // host variables the Node runtime itself needs to boot on each platform.
        for key in [
            "SYSTEMROOT",
            "WINDIR",
            "TEMP",
            "TMP",
            "PATH",
            "PATHEXT",
            "HOME",
        ] {
            if let Ok(value) = std::env::var(key) {
                command.env(key, value);
            }
        }
        command.spawn()
    }
}

#[async_trait]
impl PtcRuntime for NodePtcRuntime {
    fn isolation(&self) -> &str {
        "process"
    }

    fn program_format(&self) -> PtcProgramFormat {
        PtcProgramFormat::FunctionBody
    }

    fn execution_instructions(&self) -> &str {
        PER_CALL_EXECUTION_INSTRUCTIONS
    }

    fn sandbox_mode(&self) -> Option<&str> {
        self.config.sandbox_mode.as_deref()
    }

    fn timeout(&self) -> Option<PtcTimeout> {
        Some(PtcTimeout {
            default_ms: self.config.timeout_ms.min(self.config.max_timeout_ms),
            max_ms: self.config.max_timeout_ms,
        })
    }

    fn resolve(
        &self,
        request: PtcRunRequest,
    ) -> Result<PtcRunSpec, crate::runtime::PtcRuntimeError> {
        let spec_timeout = self.timeout().unwrap_or(PtcTimeout {
            default_ms: self.config.timeout_ms,
            max_ms: self.config.max_timeout_ms,
        });
        let cwd = resolve_cwd(&request, None, "ptc-runtime-node")?;
        validate_bindings(&request, self.program_format(), "dsh-ptc-runtime-node")?;
        let timeout_ms = match request.timeout_ms {
            PtcTimeoutChoice::Default => Some(spec_timeout.default_ms),
            PtcTimeoutChoice::None => None,
            PtcTimeoutChoice::Ms(ms) => clamp_timeout(
                PtcTimeoutChoice::Ms(ms),
                spec_timeout,
                "ptc-runtime-node: timeoutMs",
            )?,
        };
        Ok(PtcRunSpec {
            program: request.program,
            discard_completion: request.discard_completion,
            bindings: request.bindings,
            cwd,
            timeout_ms,
            signal: request.signal,
        })
    }

    async fn run(&self, spec: PtcRunSpec) -> PtcRunResult {
        let mut ledger = OutputLedger::new(self.config.max_output_bytes);
        let boot_data = self.boot_data(&spec);
        let mut child = match self.spawn(&spec.cwd).await {
            Ok(child) => child,
            Err(error) => {
                return finish(
                    ledger.failure(PtcRunFailure::new(
                        PtcFailureKind::WorkerExit,
                        error.to_string(),
                    )),
                    self.sandbox(),
                );
            }
        };
        let Some(stdout) = child.stdout.take() else {
            return finish(
                ledger.failure(PtcRunFailure::new(
                    PtcFailureKind::WorkerExit,
                    "subprocess provider did not supply the requested control pipe",
                )),
                self.sandbox(),
            );
        };
        let Some(stdin) = child.stdin.take() else {
            return finish(
                ledger.failure(PtcRunFailure::new(
                    PtcFailureKind::WorkerExit,
                    "subprocess provider did not supply the requested control pipe",
                )),
                self.sandbox(),
            );
        };
        let stderr_tail = Arc::new(std::sync::Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let tail = Arc::clone(&stderr_tail);
            let cap = self.config.max_output_bytes;
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buffer = [0u8; 4096];
                loop {
                    match reader.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            let text = String::from_utf8_lossy(&buffer[..read]);
                            let mut tail = tail
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            tail.push_str(&text);
                            if tail.len() > cap {
                                let cut = tail.len() - cap;
                                *tail = tail[cut..].to_owned();
                            }
                        }
                    }
                }
            });
        }

        let (sender, mut receiver) = mpsc::unbounded_channel::<String>();
        let writer = tokio::spawn(async move {
            let mut stdin: ChildStdin = stdin;
            while let Some(line) = receiver.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        let deadline = spec
            .timeout_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        let signal = spec.signal.clone().unwrap_or_default();
        let abort_token = signal.token();
        let bindings: Arc<Vec<(String, BTreeMap<String, PtcBindingFunction>)>> = Arc::new(
            spec.bindings
                .iter()
                .map(|namespace| (namespace.global.clone(), namespace.functions.clone()))
                .collect(),
        );
        let pending = Arc::new(AtomicUsize::new(0));
        let mut reader = BufReader::new(stdout);
        let mut dispatches: JoinSet<()> = JoinSet::new();
        let mut run_id = String::new();
        let mut run_sent = false;
        // The evaluation loop only exits through a break that records the outcome.
        #[allow(unused_assignments)]
        let mut outcome: Option<RunOutcome> = None;

        loop {
            let remaining =
                deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            let line = tokio::select! {
                () = sleep_remaining(remaining) => {
                    outcome = Some(Err((PtcFailureKind::Timeout, format!(
                        "execution timed out {} ({}ms)",
                        if run_sent { "during execution" } else { "before code started" },
                        spec.timeout_ms.unwrap_or_default()
                    ))));
                    break;
                }
                () = abort_token.cancelled() => {
                    outcome = Some(Err((PtcFailureKind::Abort, signal.message())));
                    break;
                }
                line = read_control_line(&mut reader, self.config.max_message_bytes) => line,
            };
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) => {
                    outcome = Some(Err((PtcFailureKind::WorkerExit, String::new())));
                    break;
                }
                Err(error) => {
                    let kind = if error.starts_with("RPC message exceeds") {
                        PtcFailureKind::Protocol
                    } else {
                        PtcFailureKind::WorkerExit
                    };
                    outcome = Some(Err((
                        kind,
                        if kind == PtcFailureKind::WorkerExit {
                            String::new()
                        } else {
                            error
                        },
                    )));
                    break;
                }
            };
            let frame = match decode(&line) {
                Ok(frame) => frame,
                Err(error) => {
                    outcome = Some(Err((PtcFailureKind::Protocol, error.0)));
                    break;
                }
            };
            match frame {
                WireFrame::Notify { method, args } => match method.as_str() {
                    "ready" => {
                        let version = args.first().and_then(serde_json::Value::as_u64);
                        if version != Some(u64::from(PROGRAM_PROTOCOL_VERSION)) {
                            outcome = Some(Err((PtcFailureKind::Protocol, "bootstrap protocol mismatch; upgrade launch.bootstrapPath with the host".to_owned())));
                            break;
                        }
                        if run_sent {
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "duplicate program readiness".to_owned(),
                            )));
                            break;
                        }
                        run_id = "1".to_owned();
                        let frame = encode_call(
                            &run_id,
                            "run",
                            &[
                                serde_json::Value::String(spec.cwd.to_string_lossy().into_owned()),
                                boot_data.clone(),
                            ],
                        );
                        let _ = sender.send(frame);
                        run_sent = true;
                    }
                    "log" => {
                        if !run_sent {
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "invalid program log".to_owned(),
                            )));
                            break;
                        }
                        let Some(text) = args.first().and_then(serde_json::Value::as_str) else {
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "invalid program log".to_owned(),
                            )));
                            break;
                        };
                        if !ledger.truncated() && !ledger.admit(PtcOutput::Text(text.to_owned())) {
                            let _ = sender.send(encode_notify("discardOutput", &[]));
                        }
                    }
                    "image" => {
                        outcome = Some(Err((
                            PtcFailureKind::Protocol,
                            "invalid program image".to_owned(),
                        )));
                        break;
                    }
                    "outputLimit" => {
                        if !run_sent {
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "idle PTC output limit".to_owned(),
                            )));
                            break;
                        }
                        ledger.discard();
                        let _ = sender.send(encode_notify("discardOutput", &[]));
                    }
                    _ => {}
                },
                WireFrame::Call { id, method, args } => match method.as_str() {
                    "invoke" => {
                        if !run_sent {
                            let _ = sender.send(encode_error(
                                &id,
                                "binding call arrived without an active PTC evaluation",
                            ));
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "binding call arrived without an active PTC evaluation".to_owned(),
                            )));
                            break;
                        }
                        let global = args.first().and_then(serde_json::Value::as_str);
                        let name = args.get(1).and_then(serde_json::Value::as_str);
                        let value = args.get(2).cloned().unwrap_or(serde_json::Value::Null);
                        let (Some(global), Some(name)) = (global, name) else {
                            let _ = sender.send(encode_error(&id, "invalid binding call"));
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "invalid binding call".to_owned(),
                            )));
                            break;
                        };
                        let function = bindings
                            .iter()
                            .find(|(namespace, _)| namespace == global)
                            .and_then(|(_, functions)| functions.get(name).cloned());
                        let Some(function) = function else {
                            let _ = sender
                                .send(encode_error(&id, "program requested an undeclared binding"));
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "program requested an undeclared binding".to_owned(),
                            )));
                            break;
                        };
                        if pending.load(Ordering::SeqCst) >= self.config.max_pending_calls {
                            let _ = sender.send(encode_error(
                                &id,
                                "pending binding calls exceed configured limits",
                            ));
                            outcome = Some(Err((
                                PtcFailureKind::Protocol,
                                "pending binding calls exceed configured limits".to_owned(),
                            )));
                            break;
                        }
                        pending.fetch_add(1, Ordering::SeqCst);
                        let sender = sender.clone();
                        let pending = Arc::clone(&pending);
                        dispatches.spawn(async move {
                            let result = dispatch_binding(function, value).await;
                            let frame = match result {
                                Ok(resolution) => encode_result(&id, &resolution),
                                Err(message) => encode_error(&id, &message),
                            };
                            let _ = sender.send(frame);
                            pending.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    "initialized" => {
                        let _ = sender.send(encode_error(
                            &id,
                            "unexpected environment initialization acknowledgement",
                        ));
                        outcome = Some(Err((
                            PtcFailureKind::Protocol,
                            "unexpected environment initialization acknowledgement".to_owned(),
                        )));
                        break;
                    }
                    other => {
                        let _ = sender.send(encode_error(
                            &id,
                            &format!("[birpc] function \"{other}\" not found"),
                        ));
                    }
                },
                WireFrame::Response { id, result } => {
                    if id != run_id {
                        continue;
                    }
                    outcome = Some(
                        read_program_result(&result)
                            .map_err(|error| (PtcFailureKind::Protocol, error.0)),
                    );
                    break;
                }
                WireFrame::Error { id, message } => {
                    if id != run_id {
                        continue;
                    }
                    outcome = Some(Err((PtcFailureKind::Protocol, message)));
                    break;
                }
                WireFrame::Unknown => {}
            }
        }

        dispatches.abort_all();
        while dispatches.join_next().await.is_some() {}
        drop(sender);
        let _ = tokio::time::timeout(Duration::from_millis(self.config.grace_ms), writer).await;
        let stderr = stderr_tail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let exit = terminate(&mut child, self.config.grace_ms).await;

        let result = match outcome {
            Some(Ok(program)) => {
                if let Some(error) = program.error {
                    ledger.failure(error)
                } else {
                    let mut completed = ledger.success(program.value);
                    completed.output_truncated |= program.output_truncated;
                    completed
                }
            }
            Some(Err((kind, message))) => {
                let message = if kind == PtcFailureKind::WorkerExit {
                    exit_message(exit, &stderr)
                } else {
                    message
                };
                ledger.failure(PtcRunFailure::new(kind, message))
            }
            None => ledger.failure(PtcRunFailure::new(
                PtcFailureKind::WorkerExit,
                exit_message(exit, &stderr),
            )),
        };
        finish(result, self.sandbox())
    }
}

/// Attach the run's sandbox facts to a terminal result.
fn finish(mut result: PtcRunResult, sandbox: Option<PtcRunSandbox>) -> PtcRunResult {
    result.sandbox = sandbox;
    result
}

/// Resolve when the remaining budget elapses, or never without a deadline.
async fn sleep_remaining(remaining: Option<Duration>) {
    match remaining {
        Some(remaining) => tokio::time::sleep(remaining).await,
        None => std::future::pending().await,
    }
}

/// Read one control line, bounded by the configured message limit.
async fn read_control_line(
    reader: &mut BufReader<ChildStdout>,
    max_message_bytes: usize,
) -> Result<Option<String>, String> {
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .await
        .map_err(|error| format!("invalid control message: {error}"))?;
    if read == 0 {
        return Ok(None);
    }
    if line.len() > max_message_bytes {
        return Err(format!("RPC message exceeds {max_message_bytes} bytes"));
    }
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    Ok(Some(line))
}

/// Invoke one host binding and encode its lossless result.
async fn dispatch_binding(
    function: PtcBindingFunction,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let resolution = function(args).await?;
    Ok(match resolution.inspection {
        Some(inspection) => {
            serde_json::json!({"value": resolution.value, "inspection": inspection})
        }
        None => serde_json::json!({"value": resolution.value}),
    })
}

/// Terminate the managed process and reap it within the grace window.
fn exit_message(outcome: Option<std::process::ExitStatus>, stderr: &str) -> String {
    let (code, signal) = match outcome {
        Some(status) => (
            status
                .code()
                .map_or_else(|| "null".to_owned(), |code| code.to_string()),
            "null".to_owned(),
        ),
        None => ("null".to_owned(), "null".to_owned()),
    };
    let detail = if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    };
    format!("Node process exited ({code}, signal {signal}){detail}")
}

/// Terminate the managed process and reap it within the grace window.
async fn terminate(child: &mut Child, grace_ms: u64) -> Option<std::process::ExitStatus> {
    let _ = child.start_kill();
    match tokio::time::timeout(Duration::from_millis(grace_ms), child.wait()).await {
        Ok(Ok(status)) => Some(status),
        _ => None,
    }
}
