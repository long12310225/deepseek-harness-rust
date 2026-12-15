//! The `terminal` Remote namespace.
//!
//! Ports the session-scoped terminal roster and PTY allocation of
//! `packages/api/terminal-controller` over `dsh-terminal`. `attach` is a
//! bidirectional stream: WebSocket client `item` frames are the uplink and the
//! task pumps retained PTY output (D-182).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use dsh_terminal::{
    PtyBackend, TerminalSendRequest, TerminalService, TerminalSessionStatus, TerminalSpawnSpec,
    interactive_bash,
};

use crate::rpc::{MethodSpec, RpcFailure};
use crate::sessions::SessionSource;

/// The configured terminal limits (`terminal-controller` defaults).
pub const MAX_INPUT_BYTES: u64 = 4096;
/// Maximum buffered client input bytes.
pub const MAX_BUFFERED_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum terminal columns.
pub const MAX_COLS: u16 = 500;
/// Maximum terminal rows.
pub const MAX_ROWS: u16 = 200;
/// Scrollback line count.
pub const SCROLLBACK: u64 = 1000;

/// The `terminal` methods this host implements.
pub const TERMINAL_METHODS: &[MethodSpec] = &[
    MethodSpec {
        endpoint: "terminal/attach",
        parameters: &["agentId", "id"],
        required: &["agentId", "id"],
        stream: true,
    },
    MethodSpec {
        endpoint: "terminal/close",
        parameters: &["agentId", "id"],
        required: &["agentId", "id"],
        stream: false,
    },
    MethodSpec {
        endpoint: "terminal/create",
        parameters: &["agentId", "request"],
        required: &["agentId", "request"],
        stream: false,
    },
    MethodSpec {
        endpoint: "terminal/environment",
        parameters: &["agentId"],
        required: &["agentId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "terminal/list",
        parameters: &["sessionId"],
        required: &["sessionId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "terminal/rename",
        parameters: &["agentId", "id", "title"],
        required: &["agentId", "id", "title"],
        stream: false,
    },
    MethodSpec {
        endpoint: "terminal/handBack",
        parameters: &["agentId", "id", "confirmed"],
        required: &["agentId", "id", "confirmed"],
        stream: false,
    },
    MethodSpec {
        endpoint: "terminal/retain",
        parameters: &["sessionId", "id"],
        required: &["sessionId", "id"],
        stream: true,
    },
    MethodSpec {
        endpoint: "terminal/shells",
        parameters: &["agentId"],
        required: &["agentId"],
        stream: false,
    },
    MethodSpec {
        endpoint: "terminal/watch",
        parameters: &["sessionId"],
        required: &["sessionId"],
        stream: true,
    },
];

#[derive(Clone)]
struct Entry {
    owner: String,
    client_id: String,
    server_id: String,
    title: String,
    shell_path: String,
    shell_args: Vec<String>,
    cols: u16,
    rows: u16,
}

/// The terminal namespace over one PTY service.
pub struct TerminalApi {
    service: Arc<TerminalService>,
    entries: Arc<Mutex<Vec<Entry>>>,
    sessions: Option<Arc<dyn SessionSource>>,
}

impl Clone for TerminalApi {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            entries: Arc::clone(&self.entries),
            sessions: self.sessions.clone(),
        }
    }
}

impl std::fmt::Debug for TerminalApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TerminalApi")
    }
}

impl Default for TerminalApi {
    fn default() -> Self {
        Self::new()
    }
}

fn shell_metadata() -> (String, Vec<String>, String) {
    match interactive_bash() {
        Some(launcher) => (launcher.program, launcher.args, "bash".to_owned()),
        None => ("bash".to_owned(), vec!["-i".to_owned()], "bash".to_owned()),
    }
}

impl TerminalApi {
    /// Build the namespace and register the PTY backend.
    #[must_use]
    pub fn new() -> Self {
        let service = Arc::new(TerminalService::new());
        let _ = service.register_backend(Arc::new(PtyBackend::bash()));
        Self {
            service,
            entries: Arc::new(Mutex::new(Vec::new())),
            sessions: None,
        }
    }

    /// Attach the Session source used to resolve terminal working directories.
    #[must_use]
    pub fn with_sessions(mut self, sessions: Arc<dyn SessionSource>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    fn cwd(&self, agent_id: &str) -> PathBuf {
        self.sessions
            .as_ref()
            .and_then(|sessions| sessions.artifact(agent_id).ok())
            .and_then(|artifact| artifact.header.cwd.clone())
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn info(&self, entry: &Entry) -> Value {
        let status = self.service.status(&entry.owner, &entry.server_id);
        let (state, exit_code) = match status {
            Some(TerminalSessionStatus::Running) => ("running", Value::Null),
            Some(TerminalSessionStatus::Exited { exit_code, .. }) => {
                ("exited", exit_code.map_or(Value::Null, |code| json!(code)))
            }
            None => ("failed", Value::Null),
        };
        json!({
            "id": entry.client_id,
            "title": entry.title,
            "shell": { "path": entry.shell_path, "args": entry.shell_args, "name": "bash" },
            "cwd": entry.owner.is_empty().then(String::new).unwrap_or_else(|| self.cwd(&entry.owner).to_string_lossy().into_owned()),
            "cols": entry.cols,
            "rows": entry.rows,
            "state": state,
            "exitCode": exit_code,
            "origin": "user",
            "control": "user",
        })
    }

    fn list_entries(&self, owner: &str) -> Vec<Value> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|entry| entry.owner == owner)
            .map(|entry| self.info(entry))
            .collect()
    }

    fn find(&self, owner: &str, client_id: &str) -> Option<(usize, Entry)> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.owner == owner && entry.client_id == client_id)
            .map(|(index, entry)| {
                (
                    index,
                    Entry {
                        owner: entry.owner.clone(),
                        client_id: entry.client_id.clone(),
                        server_id: entry.server_id.clone(),
                        title: entry.title.clone(),
                        shell_path: entry.shell_path.clone(),
                        shell_args: entry.shell_args.clone(),
                        cols: entry.cols,
                        rows: entry.rows,
                    },
                )
            })
    }

    /// Dispatch one unary `terminal` endpoint.
    ///
    /// # Errors
    ///
    /// Argument, limit, allocation, or unknown-terminal failures.
    pub fn call(&self, endpoint: &str, args: &Map<String, Value>) -> Result<Value, RpcFailure> {
        match endpoint {
            "terminal/environment" => {
                let agent_id = args
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Ok(json!({
                    "cwd": self.cwd(agent_id).to_string_lossy(),
                    "maxInputBytes": MAX_INPUT_BYTES,
                    "maxBufferedBytes": MAX_BUFFERED_BYTES,
                    "maxCols": MAX_COLS,
                    "maxRows": MAX_ROWS,
                    "scrollback": SCROLLBACK,
                }))
            }
            "terminal/shells" => {
                let (path, args_vec, name) = shell_metadata();
                Ok(json!([{ "path": path, "args": args_vec, "name": name }]))
            }
            "terminal/list" => {
                let session_id = args
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Ok(Value::Array(self.list_entries(session_id)))
            }
            "terminal/create" => {
                let agent_id = args.get("agentId").and_then(Value::as_str).ok_or_else(|| {
                    RpcFailure::gateway(
                        "gateway/arguments-invalid",
                        endpoint,
                        "agentId must be a string",
                    )
                })?;
                let request = args
                    .get("request")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RpcFailure::gateway(
                            "gateway/arguments-invalid",
                            endpoint,
                            "request must be an object",
                        )
                    })?;
                let client_id = request
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if client_id.is_empty()
                    || client_id.len() > 128
                    || !client_id.chars().all(|character| {
                        character.is_ascii_alphanumeric() || character == '_' || character == '-'
                    })
                {
                    return Err(RpcFailure::new(
                        "gateway/bad-request",
                        "Invalid terminal identity",
                        json!({}),
                    ));
                }
                if let Some((_, entry)) = self.find(agent_id, client_id) {
                    return Ok(self.info(&entry));
                }
                let cols = request.get("cols").and_then(Value::as_u64).unwrap_or(120);
                let rows = request.get("rows").and_then(Value::as_u64).unwrap_or(40);
                if cols < 2 || cols > u64::from(MAX_COLS) || rows < 1 || rows > u64::from(MAX_ROWS)
                {
                    return Err(RpcFailure::new(
                        "gateway/bad-request",
                        "Terminal dimensions exceed the configured limits",
                        json!({}),
                    ));
                }
                let (shell_path, shell_args, _name) = shell_metadata();
                let mut spec = TerminalSpawnSpec::new("shell", self.cwd(agent_id));
                spec.name = Some(format!("Terminal {client_id}"));
                spec.cols = cols as u16;
                spec.rows = rows as u16;
                let (server_id, _snapshot) = self
                    .service
                    .spawn_session(agent_id, &spec, &CancellationToken::new())
                    .map_err(|error| {
                        RpcFailure::new(error.code.clone(), error.message.clone(), json!({}))
                    })?;
                let entry = Entry {
                    owner: agent_id.to_owned(),
                    client_id: client_id.to_owned(),
                    server_id,
                    title: format!("Terminal {client_id}"),
                    shell_path,
                    shell_args,
                    cols: cols as u16,
                    rows: rows as u16,
                };
                let info = self.info(&entry);
                self.entries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(entry);
                Ok(info)
            }
            "terminal/rename" => {
                let agent_id = args
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let client_id = args.get("id").and_then(Value::as_str).unwrap_or_default();
                let title = args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|title| !title.is_empty() && title.chars().count() <= 120)
                    .ok_or_else(|| {
                        RpcFailure::new("gateway/bad-request", "Invalid terminal title", json!({}))
                    })?;
                let mut entries = self
                    .entries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(entry) = entries
                    .iter_mut()
                    .find(|entry| entry.owner == agent_id && entry.client_id == client_id)
                else {
                    return Err(RpcFailure::new(
                        "terminal/unavailable",
                        "Terminal is closing or unavailable",
                        json!({}),
                    ));
                };
                entry.title = title.to_owned();
                Ok(Value::Null)
            }
            "terminal/close" => {
                let agent_id = args
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let client_id = args.get("id").and_then(Value::as_str).unwrap_or_default();
                if let Some((index, entry)) = self.find(agent_id, client_id) {
                    let _ = self.service.kill(agent_id, &entry.server_id, "closed");
                    self.entries
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(index);
                }
                Ok(Value::Null)
            }
            "terminal/handBack" => {
                let agent_id = args
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let client_id = args.get("id").and_then(Value::as_str).unwrap_or_default();
                let _confirmed =
                    args.get("confirmed")
                        .and_then(Value::as_bool)
                        .ok_or_else(|| {
                            RpcFailure::gateway(
                                "gateway/arguments-invalid",
                                endpoint,
                                "args field \"confirmed\" must be a boolean",
                            )
                        })?;
                if self.find(agent_id, client_id).is_none() {
                    return Err(RpcFailure::new(
                        "terminal/unavailable",
                        "Terminal no longer exists in this Session",
                        json!({}),
                    ));
                }
                Ok(Value::String("unavailable".to_owned()))
            }
            "terminal/attach" => Err(RpcFailure::new(
                "gateway/invocation-unavailable",
                "terminal/attach is a stream Remote method",
                json!({}),
            )),
            other => Err(RpcFailure::gateway(
                "gateway/invocation-unavailable",
                other,
                "no active Remote method exports this endpoint",
            )),
        }
    }

    /// Open one bidirectional `terminal/attach` stream.
    ///
    /// Client `item` frames are the uplink commands; the task polls retained
    /// PTY output and acknowledges each input sequence in order.
    ///
    /// # Errors
    ///
    /// Unknown/foreign terminals and malformed opening arguments.
    pub fn open_attach(
        &self,
        payload: Option<&Value>,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
        mut uplink: mpsc::UnboundedReceiver<Value>,
    ) -> Result<CancellationToken, RpcFailure> {
        let args = payload
            .and_then(|payload| payload.get("args"))
            .and_then(Value::as_object)
            .ok_or_else(|| {
                RpcFailure::gateway(
                    "gateway/arguments-invalid",
                    "terminal/attach",
                    "args must be an object",
                )
            })?;
        let owner = args
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let client_id = args.get("id").and_then(Value::as_str).unwrap_or_default();
        let Some((_, entry)) = self.find(owner, client_id) else {
            return Err(RpcFailure::new(
                "terminal/unavailable",
                format!("terminal {client_id:?} is unavailable"),
                json!({}),
            ));
        };
        let cwd = self.cwd(&entry.owner).to_string_lossy().into_owned();
        let service = Arc::clone(&self.service);
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let stream_id = stream_id.to_owned();
        let sender = sender.clone();
        tokio::spawn(async move {
            let mut entry = entry;
            let mut status = service.status(&entry.owner, &entry.server_id);
            let mut screen = String::from("\u{1b}[2J\u{1b}[H");
            screen.push_str(
                &service
                    .raw_since(&entry.owner, &entry.server_id, 0)
                    .unwrap_or_default(),
            );
            let _ = send_item(
                &sender,
                &stream_id,
                json!({
                    "type": "snapshot",
                    "sequence": 0,
                    "screen": screen,
                    "info": info_json(&entry, status.clone(), &cwd),
                    "writable": status == Some(TerminalSessionStatus::Running),
                }),
            );
            let mut sequence = 0u64;
            let mut cursor = service
                .raw_total_bytes(&entry.owner, &entry.server_id)
                .unwrap_or(0);
            let mut expected_input = 1u64;
            let mut last_status = status.clone();
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    command = uplink.recv() => {
                        let Some(value) = command else { break };
                        let Some(object) = value.as_object() else {
                            send_error(&sender, &stream_id, "Terminal input must be an object");
                            break;
                        };
                        let command_sequence = object
                            .get("sequence")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        if command_sequence != expected_input {
                            send_error(&sender, &stream_id, "Terminal input sequence has a gap");
                            break;
                        }
                        expected_input = expected_input.saturating_add(1);
                        match object.get("type").and_then(Value::as_str) {
                            Some("write") => {
                                let Some(data) = object.get("data").and_then(Value::as_str) else {
                                    send_error(&sender, &stream_id, "Terminal write data must be a string");
                                    break;
                                };
                                if data.len() as u64 > MAX_INPUT_BYTES {
                                    send_error(&sender, &stream_id, "Terminal input exceeds the configured limit");
                                    break;
                                }
                                let request = TerminalSendRequest {
                                    text: data.to_owned(),
                                    submit: false,
                                    signal: None,
                                };
                                match service.start_send(&entry.owner, &entry.server_id, &request) {
                                    Ok(_) => send_ack(&sender, &stream_id, command_sequence, None),
                                    Err(_) => {
                                        status = service.status(&entry.owner, &entry.server_id);
                                        send_ack(&sender, &stream_id, command_sequence, Some("not-running"));
                                    }
                                }
                            }
                            Some("resize") => {
                                let cols = object.get("cols").and_then(Value::as_u64).unwrap_or(0);
                                let rows = object.get("rows").and_then(Value::as_u64).unwrap_or(0);
                                if !(2..=u64::from(MAX_COLS)).contains(&cols)
                                    || !(1..=u64::from(MAX_ROWS)).contains(&rows)
                                {
                                    send_error(&sender, &stream_id, "Terminal dimensions exceed the configured limits");
                                    break;
                                }
                                let cols = u16::try_from(cols).unwrap_or(MAX_COLS);
                                let rows = u16::try_from(rows).unwrap_or(MAX_ROWS);
                                if service.resize(&entry.owner, &entry.server_id, cols, rows).is_err() {
                                    send_ack(&sender, &stream_id, command_sequence, Some("not-running"));
                                } else {
                                    entry.cols = cols;
                                    entry.rows = rows;
                                    send_ack(&sender, &stream_id, command_sequence, None);
                                    let _ = send_item(
                                        &sender,
                                        &stream_id,
                                        json!({
                                            "type": "state",
                                            "info": info_json(&entry, status.clone(), &cwd),
                                            "writable": status == Some(TerminalSessionStatus::Running),
                                        }),
                                    );
                                }
                            }
                            _ => {
                                send_error(&sender, &stream_id, "Unknown terminal input command");
                                break;
                            }
                        }
                    }
                    () = tokio::time::sleep(Duration::from_millis(50)) => {
                        let text = service
                            .raw_since(&entry.owner, &entry.server_id, cursor)
                            .unwrap_or_default();
                        cursor = service
                            .raw_total_bytes(&entry.owner, &entry.server_id)
                            .unwrap_or(cursor);
                        if !text.is_empty() {
                            sequence = sequence.saturating_add(1);
                            let _ = send_item(
                                &sender,
                                &stream_id,
                                json!({ "type": "output", "sequence": sequence, "data": text }),
                            );
                        }
                        status = service.status(&entry.owner, &entry.server_id);
                        if status != last_status {
                            last_status = status.clone();
                            let _ = send_item(
                                &sender,
                                &stream_id,
                                json!({
                                    "type": "state",
                                    "info": info_json(&entry, status.clone(), &cwd),
                                    "writable": status == Some(TerminalSessionStatus::Running),
                                }),
                            );
                        }
                    }
                }
            }
            let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
        });
        Ok(cancellation)
    }

    /// Open the `terminal/watch` roster stream.
    #[must_use]
    pub fn open_watch(
        &self,
        session_id: &str,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> CancellationToken {
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        let api = self.clone();
        let owner = session_id.to_owned();
        tokio::spawn(async move {
            let mut last = Value::Null;
            loop {
                let rows = Value::Array(api.list_entries(&owner));
                if rows != last {
                    if sender
                        .send(json!({ "type": "item", "streamId": stream_id, "value": rows }))
                        .is_err()
                    {
                        return;
                    }
                    last = rows;
                }
                tokio::select! {
                    _ = token.cancelled() => {
                        let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
            }
        });
        cancellation
    }

    /// Open the `terminal/retain` keep-alive stream.
    #[must_use]
    pub fn open_retain(
        &self,
        stream_id: &str,
        sender: &mpsc::UnboundedSender<Value>,
    ) -> CancellationToken {
        let cancellation = CancellationToken::new();
        let token = cancellation.clone();
        let sender = sender.clone();
        let stream_id = stream_id.to_owned();
        tokio::spawn(async move {
            if sender
                .send(json!({ "type": "item", "streamId": stream_id, "value": { "type": "retained" } }))
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        let _ = sender.send(json!({ "type": "end", "streamId": stream_id }));
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {
                        if sender.send(json!({ "type": "item", "streamId": stream_id, "value": { "type": "retained" } })).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        cancellation
    }
}

fn send_item(sender: &mpsc::UnboundedSender<Value>, stream_id: &str, value: Value) -> bool {
    sender
        .send(json!({ "type": "item", "streamId": stream_id, "value": value }))
        .is_ok()
}

fn send_ack(
    sender: &mpsc::UnboundedSender<Value>,
    stream_id: &str,
    sequence: u64,
    refusal: Option<&str>,
) {
    let mut value = json!({ "type": "ack", "sequence": sequence });
    if let Some(refusal) = refusal {
        value["refusal"] = json!(refusal);
    }
    let _ = send_item(sender, stream_id, value);
}

fn send_error(sender: &mpsc::UnboundedSender<Value>, stream_id: &str, message: &str) {
    let _ = sender.send(json!({
        "type": "error",
        "streamId": stream_id,
        "error": {
            "code": "gateway/internal",
            "message": message,
            "details": {},
        },
    }));
}

fn info_json(entry: &Entry, status: Option<TerminalSessionStatus>, cwd: &str) -> Value {
    let (state, exit_code) = match status {
        Some(TerminalSessionStatus::Running) => ("running", Value::Null),
        Some(TerminalSessionStatus::Exited { exit_code, .. }) => {
            ("exited", exit_code.map_or(Value::Null, |code| json!(code)))
        }
        None => ("failed", Value::Null),
    };
    json!({
        "id": entry.client_id,
        "title": entry.title,
        "shell": { "path": entry.shell_path, "args": entry.shell_args, "name": "bash" },
        "cwd": cwd,
        "cols": entry.cols,
        "rows": entry.rows,
        "state": state,
        "exitCode": exit_code,
        "origin": "user",
        "control": "user",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_environment_shells_and_an_empty_roster() {
        let api = TerminalApi::new();
        let environment = api
            .call(
                "terminal/environment",
                &serde_json::from_value(json!({ "agentId": "s-1" })).expect("args"),
            )
            .expect("environment");
        assert_eq!(environment["maxCols"], MAX_COLS);
        let shells = api
            .call(
                "terminal/shells",
                &serde_json::from_value(json!({ "agentId": "s-1" })).expect("args"),
            )
            .expect("shells");
        assert_eq!(shells[0]["name"], "bash");
        let list = api
            .call(
                "terminal/list",
                &serde_json::from_value(json!({ "sessionId": "s-1" })).expect("args"),
            )
            .expect("list");
        assert_eq!(list, json!([]));
    }

    #[test]
    fn attach_requires_an_existing_terminal() {
        let api = TerminalApi::new();
        let (sender, _frames) = mpsc::unbounded_channel();
        let (_uplink, commands) = mpsc::unbounded_channel();
        let error = api
            .open_attach(
                Some(&json!({ "args": { "agentId": "s-1", "id": "t-1" } })),
                "st-1",
                &sender,
                commands,
            )
            .expect_err("missing terminal");
        assert_eq!(error.code, "terminal/unavailable");
    }
}
