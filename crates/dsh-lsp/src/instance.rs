//! One language-server instance: the initialize handshake, the serialized
//! query queue, the transient `didOpen`→request→`didClose` lifecycle, bounded
//! cancellation, and graceful teardown.
//!
//! Ports `packages/lsp/lsp-stdio/src/instance.ts`. One instance owns one
//! `(provider, canonical workspace)` process. Unlike the oracle, the handshake
//! starts lazily on the first query rather than in the constructor; the result
//! (including a failure) is cached for the instance's lifetime.

use crate::connection::LspConnection;
use crate::error::LspError;
use crate::process::{LspProcess, LspProcessSpec};
use crate::seam::{LspOperation, LspPosition, LspProviderQuery, LspQueryResult};
use crate::translate::{
    initialize_capabilities, negotiate_position_encoding, normalize_hover, normalize_locations,
    request_method, supports_operation, supports_transient_open,
};
use serde_json::{Value, json};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// A pre-validated, already-read source document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostSource {
    /// Canonical `file:` URI of the document.
    pub file_url: String,
    /// Full document text.
    pub text: String,
}

/// Everything an instance needs beyond the process spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceSpec {
    /// How to launch the server.
    pub process: LspProcessSpec,
    /// Canonical workspace file URI.
    pub workspace_uri: String,
    /// Static `initialize` options forwarded to the server.
    pub initialization_options: Value,
    /// Graceful `shutdown`/`exit` budget before escalation.
    pub shutdown_timeout_ms: u64,
    /// Grace for a server to honor `$/cancelRequest` before termination.
    pub cancel_grace_ms: u64,
}

impl Default for InstanceSpec {
    fn default() -> Self {
        Self {
            process: LspProcessSpec::default(),
            workspace_uri: String::new(),
            initialization_options: Value::Null,
            shutdown_timeout_ms: 5_000,
            cancel_grace_ms: 2_000,
        }
    }
}

enum Ready {
    Pending,
    Ok(Value),
    Failed(LspError),
}

/// A single initialized server process.
pub struct LspInstance {
    process: LspProcess,
    spec: InstanceSpec,
    queue: AsyncMutex<()>,
    ready: AsyncMutex<Ready>,
    disposed: AtomicBool,
    teardown_done: AsyncMutex<bool>,
}

impl std::fmt::Debug for LspInstance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LspInstance")
            .field("dead", &self.dead())
            .finish_non_exhaustive()
    }
}

impl LspInstance {
    /// Spawn the server and prepare the lazy handshake.
    ///
    /// # Errors
    ///
    /// `LSP_SPAWN_FAILED` when the child cannot be started.
    pub fn new(spec: InstanceSpec) -> Result<Self, LspError> {
        let process = LspProcess::spawn(spec.process.clone())?;
        Ok(Self {
            process,
            spec,
            queue: AsyncMutex::new(()),
            ready: AsyncMutex::new(Ready::Pending),
            disposed: AtomicBool::new(false),
            teardown_done: AsyncMutex::new(false),
        })
    }

    /// The JSON-RPC connection (for diagnostics and tests).
    #[must_use]
    pub fn connection(&self) -> &LspConnection {
        self.process.connection()
    }

    /// Whether the process closed, the connection failed, or disposal started.
    #[must_use]
    pub fn dead(&self) -> bool {
        self.disposed.load(Ordering::SeqCst)
            || self.process.exited()
            || self.process.connection().failed()
    }

    /// Run one query through the serialized queue.
    ///
    /// # Errors
    ///
    /// `LSP_DISPOSED`, `LSP_UNSUPPORTED_OPERATION`, `LSP_MALFORMED_RESPONSE`,
    /// `LSP_SERVER_*`, or `CANCELLED`.
    pub async fn query(
        &self,
        request: &LspProviderQuery,
        source: &HostSource,
        cancellation: Option<&CancellationToken>,
    ) -> Result<LspQueryResult, LspError> {
        let _guard = match cancellation {
            Some(token) => tokio::select! {
                biased;
                () = token.cancelled() => {
                    return Err(LspError::cancelled("LSP query aborted"));
                }
                guard = self.queue.lock() => guard,
            },
            None => self.queue.lock().await,
        };
        self.run_query(request, source, cancellation).await
    }

    /// Stop the instance: best-effort `shutdown`/`exit`, then terminate the
    /// process range. Idempotent; concurrent callers await the same teardown.
    pub async fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        let mut done = self.teardown_done.lock().await;
        if *done {
            return;
        }
        let connection = self.process.connection();
        let shutdown = async {
            let _ = connection.request("shutdown", Value::Null).await;
            let _ = connection.notify("exit", Value::Null).await;
            connection.closed().await;
        };
        let _ = timeout(
            Duration::from_millis(self.spec.shutdown_timeout_ms),
            shutdown,
        )
        .await;
        self.process.terminate().await;
        *done = true;
    }

    async fn run_query(
        &self,
        request: &LspProviderQuery,
        source: &HostSource,
        cancellation: Option<&CancellationToken>,
    ) -> Result<LspQueryResult, LspError> {
        if self.disposed.load(Ordering::SeqCst) {
            return Err(LspError::disposed());
        }
        let capabilities = match self.guard(self.ensure_ready(), cancellation).await {
            Ok(capabilities) => capabilities,
            Err(error) => {
                if !self.dead() {
                    self.dispose().await;
                }
                return Err(error);
            }
        };
        if !supports_operation(&capabilities, request.operation) {
            return Err(LspError::unsupported_operation(format!(
                "server does not support {}",
                request.operation.as_str()
            )));
        }
        if !supports_transient_open(capabilities.get("textDocumentSync")) {
            return Err(LspError::unsupported_operation(
                "server does not support the transient textDocument/didOpen this host requires",
            ));
        }
        let uri = &source.file_url;
        let open = json!({
            "textDocument": {
                "uri": uri,
                "languageId": request.language_id,
                "version": 1,
                "text": source.text,
            }
        });
        if let Err(error) = self
            .guard(
                self.process
                    .connection()
                    .notify("textDocument/didOpen", open),
                cancellation,
            )
            .await
        {
            if !self.dead() {
                self.dispose().await;
            }
            return Err(error);
        }
        let outcome = self
            .send_request(request.operation, uri, request.position, cancellation)
            .await;
        if outcome.is_err() && self.process.connection().failed() {
            self.dispose().await;
        }
        if !self.dead() {
            let close = json!({"textDocument": {"uri": uri}});
            if self
                .process
                .connection()
                .notify("textDocument/didClose", close)
                .await
                .is_err()
            {
                self.dispose().await;
            }
        }
        let payload = outcome?;
        self.normalize(request.operation, payload)
    }

    async fn ensure_ready(&self) -> Result<Value, LspError> {
        let mut ready = self.ready.lock().await;
        match &*ready {
            Ready::Ok(capabilities) => return Ok(capabilities.clone()),
            Ready::Failed(error) => return Err(error.clone()),
            Ready::Pending => {}
        }
        let result = self.handshake().await;
        *ready = match &result {
            Ok(capabilities) => Ready::Ok(capabilities.clone()),
            Err(error) => Ready::Failed(error.clone()),
        };
        result
    }

    async fn handshake(&self) -> Result<Value, LspError> {
        let result = self
            .process
            .connection()
            .request(
                "initialize",
                json!({
                    "processId": null,
                    "rootUri": self.spec.workspace_uri,
                    "workspaceFolders": [{"uri": self.spec.workspace_uri, "name": "workspace"}],
                    "capabilities": client_capabilities(),
                    "initializationOptions": self.spec.initialization_options,
                }),
            )
            .await?;
        let capabilities = initialize_capabilities(&result)?;
        negotiate_position_encoding(capabilities.get("positionEncoding").and_then(Value::as_str))?;
        self.process
            .connection()
            .notify("initialized", json!({}))
            .await?;
        Ok(Value::Object(capabilities.clone()))
    }

    async fn send_request(
        &self,
        operation: LspOperation,
        uri: &str,
        position: LspPosition,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Value, LspError> {
        let mut params = json!({
            "textDocument": {"uri": uri},
            "position": {"line": position.line, "character": position.character},
        });
        if operation == LspOperation::FindReferences {
            params["context"] = json!({"includeDeclaration": true});
        }
        let id = self.process.connection().peek_next_id();
        let request = self
            .process
            .connection()
            .request(request_method(operation), params);
        let Some(token) = cancellation else {
            return request.await;
        };
        tokio::pin!(request);
        tokio::select! {
            biased;
            result = &mut request => result,
            () = token.cancelled() => {
                let _ = self.process.connection().cancel(id).await;
                match timeout(
                    Duration::from_millis(self.spec.cancel_grace_ms),
                    &mut request,
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => {
                        self.dispose().await;
                        Err(LspError::cancelled("LSP query aborted"))
                    }
                }
            }
        }
    }

    fn normalize(
        &self,
        operation: LspOperation,
        payload: Value,
    ) -> Result<LspQueryResult, LspError> {
        if operation == LspOperation::Hover {
            return Ok(LspQueryResult::Hover {
                hover: normalize_hover(Some(&payload))?,
            });
        }
        Ok(LspQueryResult::Locations {
            locations: normalize_locations(Some(&payload))?,
            resolved_workspace_uri: self.spec.workspace_uri.clone(),
        })
    }

    async fn guard<T>(
        &self,
        future: impl Future<Output = Result<T, LspError>>,
        cancellation: Option<&CancellationToken>,
    ) -> Result<T, LspError> {
        match cancellation {
            Some(token) => tokio::select! {
                biased;
                () = token.cancelled() => Err(LspError::cancelled("LSP query aborted")),
                result = future => result,
            },
            None => future.await,
        }
    }
}

fn client_capabilities() -> Value {
    json!({
        "general": {"positionEncodings": ["utf-16"]},
        "workspace": {"workspaceFolders": true, "configuration": true},
        "textDocument": {
            "synchronization": {"dynamicRegistration": false},
            "hover": {"contentFormat": ["markdown", "plaintext"]},
            "definition": {"linkSupport": true},
            "implementation": {"linkSupport": true},
            "references": {},
        },
    })
}
