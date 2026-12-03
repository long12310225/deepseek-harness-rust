//! A JSON-RPC endpoint over a language server's byte streams.
//!
//! Ports `packages/lsp/lsp-stdio/src/connection.ts`: id correlation, outbound
//! requests/notifications, inbound server→client requests, the static
//! `workspace/configuration` answer, the `workspace/applyEdit` refusal, fatal
//! decoder/write failures, and close propagation. Process spawning and managed
//! ranges stay with the host that supplies the streams.

use crate::error::LspError;
use crate::framing::{MessageDecoder, encode_message};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex as AsyncMutex, Notify, oneshot};

/// Byte and stream limits of one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionConfig {
    /// Largest single framed message accepted from the server.
    pub max_message_bytes: usize,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: 16_000_000,
        }
    }
}

/// Answers a server→client request; rejecting sends a `-32601` error response.
#[async_trait]
pub trait ServerRequestHandler: Send + Sync {
    /// Return the JSON-RPC result, or the message of the error response.
    async fn answer(&self, method: &str, params: &Value) -> Result<Value, String>;
}

/// The oracle instance's answers: configuration, lifecycle no-ops, and a
/// refusal to apply edits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultServerRequests {
    /// Static answer to every `workspace/configuration` item.
    pub configuration: Value,
}

#[async_trait]
impl ServerRequestHandler for DefaultServerRequests {
    async fn answer(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "workspace/configuration" => {
                let items = params
                    .get("items")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                Ok(Value::Array(
                    (0..items).map(|_| self.configuration.clone()).collect(),
                ))
            }
            "window/workDoneProgress/create"
            | "client/registerCapability"
            | "client/unregisterCapability" => Ok(Value::Null),
            "workspace/applyEdit" => {
                Err("workspace/applyEdit is not permitted by this host".to_owned())
            }
            other => Err(format!("unsupported server request: {other}")),
        }
    }
}

type SharedWriter = Arc<AsyncMutex<Box<dyn AsyncWrite + Unpin + Send>>>;

struct Pending {
    method: String,
    sender: oneshot::Sender<Result<Value, LspError>>,
}

struct State {
    pending: Mutex<HashMap<i64, Pending>>,
    next_id: AtomicI64,
    close_reason: Mutex<Option<LspError>>,
    closed: Notify,
    handler: Arc<dyn ServerRequestHandler>,
}

impl State {
    fn new(handler: Arc<dyn ServerRequestHandler>) -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicI64::new(1),
            close_reason: Mutex::new(None),
            closed: Notify::new(),
            handler,
        }
    }

    fn close_reason(&self) -> Option<LspError> {
        self.close_reason
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn fail(&self, error: LspError) {
        let mut reason = self
            .close_reason
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if reason.is_none() {
            *reason = Some(error.clone());
        }
        drop(reason);
        let waiting: Vec<Pending> = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            pending.drain().map(|(_, pending)| pending).collect()
        };
        for pending in waiting {
            let _ = pending.sender.send(Err(error.clone()));
        }
        self.closed.notify_waiters();
    }

    async fn wait_closed(&self) {
        loop {
            let notified = self.closed.notified();
            if self.close_reason().is_some() {
                return;
            }
            notified.await;
        }
    }

    async fn dispatch(&self, message: Value, writer: &SharedWriter) {
        let Some(frame) = message.as_object() else {
            return;
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = frame.get("id").cloned();
        if let (Some(method), Some(id)) = (&method, id.clone())
            && (id.is_number() || id.is_string())
        {
            let params = frame.get("params").cloned().unwrap_or(Value::Null);
            let response = match self.handler.answer(method, &params).await {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(message) => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": message}})
                }
            };
            if let Err(error) = send_frame(writer, &response).await {
                self.fail(stdin_failure(&error));
            }
            return;
        }
        if method.is_some() {
            // Server→client notifications (diagnostics, logs) are ignored.
            return;
        }
        let Some(id) = id.as_ref().and_then(Value::as_i64) else {
            return;
        };
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        let Some(pending) = pending else {
            return;
        };
        if let Some(error) = frame.get("error").filter(|error| error.is_object()) {
            let _ = pending
                .sender
                .send(Err(response_error(&pending.method, error)));
        } else {
            let _ = pending
                .sender
                .send(Ok(frame.get("result").cloned().unwrap_or(Value::Null)));
        }
    }
}

/// One live JSON-RPC endpoint over a reader and writer.
pub struct LspConnection {
    state: Arc<State>,
    writer: SharedWriter,
}

impl std::fmt::Debug for LspConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LspConnection")
            .field("failed", &self.failed())
            .finish_non_exhaustive()
    }
}

impl LspConnection {
    /// Bind one connection to the server's streams and spawn the read pump.
    pub fn new<R, W>(reader: R, writer: W, config: ConnectionConfig) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::with_handler(
            reader,
            writer,
            config,
            Arc::new(DefaultServerRequests::default()),
        )
    }

    /// Bind one connection with a custom server-request handler.
    pub fn with_handler<R, W>(
        reader: R,
        writer: W,
        config: ConnectionConfig,
        handler: Arc<dyn ServerRequestHandler>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let state = Arc::new(State::new(handler));
        let writer: SharedWriter = Arc::new(AsyncMutex::new(Box::new(writer)));
        let pump_state = Arc::clone(&state);
        let pump_writer = Arc::clone(&writer);
        tokio::spawn(async move {
            pump(reader, config.max_message_bytes, pump_state, pump_writer).await;
        });
        Self { state, writer }
    }

    /// Whether the transport failed, including failures not yet observed by a
    /// process close.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.state.close_reason().is_some()
    }

    /// The retained fatal cause.
    #[must_use]
    pub fn close_reason(&self) -> Option<LspError> {
        self.state.close_reason()
    }

    /// Wait until the transport closes.
    pub async fn closed(&self) {
        self.state.wait_closed().await;
    }

    /// The id the next [`Self::request`] will use.
    #[must_use]
    pub fn peek_next_id(&self) -> i64 {
        self.state.next_id.load(Ordering::SeqCst)
    }

    /// Send a request and await its result.
    ///
    /// # Errors
    ///
    /// `LSP_SERVER_ERROR` for a JSON-RPC error response, `LSP_SERVER_EXITED`
    /// after close or a write failure, and the decoder's code for a broken
    /// stream.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, LspError> {
        if let Some(reason) = self.state.close_reason() {
            return Err(reason);
        }
        let id = self.state.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.state
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id,
                Pending {
                    method: method.to_owned(),
                    sender,
                },
            );
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write(&message).await?;
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(self
                .state
                .close_reason()
                .unwrap_or_else(|| LspError::server_exited("language server exited"))),
        }
    }

    /// Send a notification.
    ///
    /// # Errors
    ///
    /// `LSP_SERVER_EXITED` after close or a write failure.
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await
    }

    /// Send a best-effort `$/cancelRequest`.
    ///
    /// # Errors
    ///
    /// `LSP_SERVER_EXITED` after close or a write failure.
    pub async fn cancel(&self, request_id: i64) -> Result<(), LspError> {
        self.write(&json!({
            "jsonrpc": "2.0",
            "method": "$/cancelRequest",
            "params": {"id": request_id},
        }))
        .await
    }

    async fn write(&self, message: &Value) -> Result<(), LspError> {
        if let Some(reason) = self.state.close_reason() {
            return Err(reason);
        }
        let bytes = encode_message(message);
        let result = {
            let mut writer = self.writer.lock().await;
            match writer.write_all(&bytes).await {
                Ok(()) => writer.flush().await,
                Err(error) => Err(error),
            }
        };
        if let Err(error) = result {
            let failure = stdin_failure(&error);
            self.state.fail(failure.clone());
            return Err(failure);
        }
        Ok(())
    }
}

async fn send_frame(writer: &SharedWriter, message: &Value) -> std::io::Result<()> {
    let bytes = encode_message(message);
    let mut writer = writer.lock().await;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

async fn pump<R>(mut reader: R, max_message_bytes: usize, state: Arc<State>, writer: SharedWriter)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut decoder = MessageDecoder::new(max_message_bytes);
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => {
                state.fail(LspError::server_exited("language server exited"));
                return;
            }
            Ok(count) => match decoder.push(&chunk[..count]) {
                Ok(messages) => {
                    for message in messages {
                        state.dispatch(message, &writer).await;
                    }
                }
                Err(error) => {
                    state.fail(error);
                    return;
                }
            },
            Err(error) => {
                state.fail(LspError::server_exited(format!(
                    "language server stdout failed: {error}"
                )));
                return;
            }
        }
    }
}

fn stdin_failure(error: &std::io::Error) -> LspError {
    LspError::server_exited(format!("language server stopped accepting input: {error}"))
}

fn response_error(method: &str, error: &Value) -> LspError {
    let code = error
        .get("code")
        .and_then(Value::as_i64)
        .map(|code| format!(" {code}"))
        .unwrap_or_default();
    let detail = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("no message");
    LspError::server_error(format!(
        "language server rejected {method} with JSON-RPC error{code}: {detail}"
    ))
}
