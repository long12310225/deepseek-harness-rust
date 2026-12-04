//! The generic local stdio provider: one configured server, path resolution,
//! source reads through the host filesystem, and one lazily spawned instance per
//! canonical workspace.
//!
//! Ports `packages/lsp/lsp-stdio/{index,host}.ts` minus the Cordis lifecycle.
//! The filesystem seam is the local process filesystem for this port; a remote
//! execution world can implement the same provider with its own reads.

use crate::error::LspError;
use crate::instance::{HostSource, InstanceSpec, LspInstance};
use crate::process::LspProcessSpec;
use crate::registry::LspProvider;
use crate::seam::{LspProviderQuery, LspQueryResult};
use async_trait::async_trait;
use dsh_subprocess::merged_environment;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Largest timer delay the oracle accepts.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// One local server configuration, with the oracle's defaults.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalLspConfig {
    /// Executable to spawn (absolute, or resolved on PATH).
    pub command: String,
    /// Arguments passed to the executable.
    pub args: Vec<String>,
    /// Lowercase leading-dot extension → LSP language id.
    pub extension_to_language: BTreeMap<String, String>,
    /// Extra environment variables merged over the scrubbed ambient env.
    pub env: BTreeMap<String, String>,
    /// Static `initialize` options.
    pub initialization_options: Value,
    /// Static answer to every `workspace/configuration` item.
    pub configuration: Value,
    /// Largest framed message accepted from the server.
    pub max_message_bytes: usize,
    /// Largest stderr tail retained.
    pub max_stderr_bytes: usize,
    /// Largest source file opened.
    pub max_document_bytes: usize,
    /// Graceful `shutdown`/`exit` budget.
    pub shutdown_timeout_ms: u64,
    /// Request-cancel and SIGTERM→SIGKILL grace.
    pub kill_grace_ms: u64,
}

impl Default for LocalLspConfig {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            extension_to_language: BTreeMap::new(),
            env: BTreeMap::new(),
            initialization_options: Value::Null,
            configuration: Value::Null,
            max_message_bytes: 16_000_000,
            max_stderr_bytes: 1_000_000,
            max_document_bytes: 4_000_000,
            shutdown_timeout_ms: 5_000,
            kill_grace_ms: 2_000,
        }
    }
}

impl LocalLspConfig {
    /// Validate the server-local bounds before publishing anything.
    ///
    /// # Errors
    ///
    /// `LSP_INVALID_CONFIG` with the oracle's `servers.<id>.<field>` message.
    pub fn validate(&self, provider_id: &str) -> Result<(), LspError> {
        if self.command.trim().is_empty() {
            return Err(LspError::invalid_config(format!(
                "lsp-stdio: servers.{provider_id}.command must be a non-empty string"
            )));
        }
        for (name, value) in [
            ("shutdownTimeoutMs", self.shutdown_timeout_ms),
            ("killGraceMs", self.kill_grace_ms),
        ] {
            if !(1..=MAX_TIMER_DELAY_MS).contains(&value) {
                return Err(LspError::invalid_config(format!(
                    "lsp-stdio: servers.{provider_id}.{name} must be a positive integer no greater than {MAX_TIMER_DELAY_MS}"
                )));
            }
        }
        for (name, value) in [
            ("maxStderrBytes", self.max_stderr_bytes),
            ("maxMessageBytes", self.max_message_bytes),
            ("maxDocumentBytes", self.max_document_bytes),
        ] {
            if value == 0 {
                return Err(LspError::invalid_config(format!(
                    "lsp-stdio: servers.{provider_id}.{name} must be a positive integer"
                )));
            }
        }
        Ok(())
    }
}

/// Resolve a command on PATH, or accept an explicit path that exists.
///
/// # Errors
///
/// `LSP_INVALID_CONFIG` when no executable is found.
pub fn resolve_executable(
    command: &str,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf, LspError> {
    let explicit = command.contains('/') || command.contains('\\');
    let path = Path::new(command);
    if path.is_absolute() || explicit {
        if is_executable_file(path) {
            return Ok(path.to_path_buf());
        }
        return if path.exists() {
            Err(not_executable(command))
        } else {
            Err(not_found(command))
        };
    }
    let path_var = env
        .get("PATH")
        .cloned()
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    let separator = if cfg!(windows) { ';' } else { ':' };
    for directory in path_var.split(separator).filter(|part| !part.is_empty()) {
        let candidate = Path::new(directory).join(command);
        if is_executable_file(&candidate) {
            return Ok(candidate);
        }
        #[cfg(windows)]
        {
            let extensions = env
                .get("PATHEXT")
                .cloned()
                .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned());
            for extension in extensions.split(';').filter(|part| !part.is_empty()) {
                let candidate = Path::new(directory).join(format!("{command}{extension}"));
                if is_executable_file(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(not_found(command))
}

fn not_found(command: &str) -> LspError {
    LspError::invalid_config(format!(
        "lsp-stdio: command \"{command}\" was not found on PATH"
    ))
}

fn not_executable(command: &str) -> LspError {
    LspError::invalid_config(format!(
        "lsp-stdio: command \"{command}\" is not an executable file"
    ))
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

type PoolEntry = Arc<AsyncMutex<Option<LspInstance>>>;

/// One configured local language server.
pub struct LocalLspProvider {
    id: String,
    config: LocalLspConfig,
    executable: PathBuf,
    pool: AsyncMutex<HashMap<String, PoolEntry>>,
    disposed: AtomicBool,
}

impl std::fmt::Debug for LocalLspProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalLspProvider")
            .field("id", &self.id)
            .field("executable", &self.executable)
            .field("disposed", &self.disposed.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl LocalLspProvider {
    /// Validate, resolve the executable, and build the provider.
    ///
    /// # Errors
    ///
    /// `LSP_INVALID_PROVIDER` for an empty id or malformed extension table,
    /// `LSP_INVALID_CONFIG` for an out-of-range bound or a missing executable.
    pub fn new(provider_id: impl Into<String>, config: LocalLspConfig) -> Result<Self, LspError> {
        let id = provider_id.into();
        if id.trim().is_empty() {
            return Err(LspError::invalid_provider(
                "an LSP provider id must be a non-empty string",
            ));
        }
        if config.extension_to_language.is_empty() {
            return Err(LspError::invalid_provider(format!(
                "LSP provider \"{id}\" registers no file extensions"
            )));
        }
        config.validate(&id)?;
        let environment = merged_environment(Some(&config.env), None);
        let executable = resolve_executable(&config.command, &environment)?;
        Ok(Self {
            id,
            config,
            executable,
            pool: AsyncMutex::new(HashMap::new()),
            disposed: AtomicBool::new(false),
        })
    }

    /// The number of live pooled instances (after pruning dead entries).
    pub async fn live_instances(&self) -> usize {
        let pool = self.pool.lock().await;
        let mut live = 0;
        for entry in pool.values() {
            let slot = entry.lock().await;
            if slot.as_ref().is_some_and(|instance| !instance.dead()) {
                live += 1;
            }
        }
        live
    }

    /// Dispose every pooled instance and refuse later queries.
    pub async fn dispose_all(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        let entries: Vec<PoolEntry> = {
            let mut pool = self.pool.lock().await;
            pool.drain().map(|(_, entry)| entry).collect()
        };
        for entry in entries {
            let mut slot = entry.lock().await;
            if let Some(instance) = slot.take() {
                instance.dispose().await;
            }
        }
    }

    async fn entry(&self, key: &str) -> PoolEntry {
        let mut pool = self.pool.lock().await;
        pool.entry(key.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
            .clone()
    }

    fn instance_spec(&self, workspace: &Path) -> Result<InstanceSpec, LspError> {
        Ok(InstanceSpec {
            process: LspProcessSpec {
                command: self.executable.to_string_lossy().into_owned(),
                args: self.config.args.clone(),
                cwd: workspace.to_path_buf(),
                env: self.config.env.clone(),
                max_message_bytes: self.config.max_message_bytes,
                max_stderr_bytes: self.config.max_stderr_bytes,
                kill_grace_ms: self.config.kill_grace_ms,
                configuration: self.config.configuration.clone(),
            },
            workspace_uri: file_url(workspace)?,
            initialization_options: self.config.initialization_options.clone(),
            shutdown_timeout_ms: self.config.shutdown_timeout_ms,
            cancel_grace_ms: self.config.kill_grace_ms,
        })
    }
}

#[async_trait]
impl LspProvider for LocalLspProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn extension_to_language(&self) -> &BTreeMap<String, String> {
        &self.config.extension_to_language
    }

    async fn query(
        &self,
        request: &LspProviderQuery,
        cancellation: Option<&CancellationToken>,
    ) -> Result<LspQueryResult, LspError> {
        if self.disposed.load(Ordering::SeqCst) {
            return Err(LspError::disposed());
        }
        check_cancelled(cancellation)?;
        let workspace = canonical_workspace(&request.workspace_root).await?;
        check_cancelled(cancellation)?;
        let source = read_source(
            &workspace,
            &request.file_path,
            self.config.max_document_bytes,
        )
        .await?;
        check_cancelled(cancellation)?;
        let key = workspace.to_string_lossy().into_owned();
        let entry = self.entry(&key).await;
        let mut slot = entry.lock().await;
        if slot.as_ref().is_none_or(LspInstance::dead) {
            if let Some(stale) = slot.take() {
                stale.dispose().await;
            }
            let spec = self.instance_spec(&workspace)?;
            *slot = Some(LspInstance::new(spec)?);
        }
        let Some(instance) = slot.as_ref() else {
            return Err(LspError::disposed());
        };
        let result = instance.query(request, &source, cancellation).await;
        let failed = instance.dead();
        if result.is_err()
            && failed
            && let Some(stale) = slot.take()
        {
            stale.dispose().await;
        }
        result
    }
}

fn check_cancelled(cancellation: Option<&CancellationToken>) -> Result<(), LspError> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(LspError::cancelled("LSP query aborted"));
    }
    Ok(())
}

async fn canonical_workspace(root: &str) -> Result<PathBuf, LspError> {
    let path = Path::new(root);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| {
                LspError::coded(
                    "FS_NOT_FOUND",
                    format!("workspace root \"{root}\" cannot be resolved: {error}"),
                )
            })?
            .join(path)
    };
    let canonical = tokio::fs::canonicalize(&path).await.map_err(|_| {
        LspError::coded(
            "FS_NOT_FOUND",
            format!("workspace root \"{root}\" does not exist"),
        )
    })?;
    let metadata = tokio::fs::metadata(&canonical).await.map_err(|error| {
        LspError::coded(
            "FS_NOT_FOUND",
            format!("workspace root \"{root}\" cannot be inspected: {error}"),
        )
    })?;
    if !metadata.is_dir() {
        return Err(LspError::coded(
            "FS_NOT_DIRECTORY",
            format!("workspace root \"{root}\" is not a directory"),
        ));
    }
    Ok(canonical)
}

async fn read_source(
    workspace: &Path,
    file_path: &str,
    max_document_bytes: usize,
) -> Result<HostSource, LspError> {
    let requested = Path::new(file_path);
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        workspace.join(requested)
    };
    let canonical = tokio::fs::canonicalize(&candidate).await.map_err(|_| {
        LspError::coded(
            "FS_NOT_FOUND",
            format!("source \"{file_path}\" cannot be resolved"),
        )
    })?;
    if !canonical.starts_with(workspace) {
        return Err(LspError::file_outside_workspace(format!(
            "source \"{file_path}\" resolves outside the workspace"
        )));
    }
    let metadata = tokio::fs::metadata(&canonical).await.map_err(|error| {
        LspError::coded(
            "FS_NOT_FOUND",
            format!("source \"{file_path}\" cannot be read: {error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(LspError::coded(
            "FS_NOT_FOUND",
            format!("source \"{file_path}\" is not a regular file"),
        ));
    }
    if metadata.len() > max_document_bytes as u64 {
        return Err(LspError::coded(
            "FS_TOO_LARGE",
            format!(
                "source \"{file_path}\" exceeds the {max_document_bytes}-byte limit; reading stopped after {} bytes",
                metadata.len()
            ),
        ));
    }
    let bytes = tokio::fs::read(&canonical).await.map_err(|error| {
        LspError::coded(
            "FS_NOT_FOUND",
            format!("source \"{file_path}\" could not be read: {error}"),
        )
    })?;
    let text = String::from_utf8(bytes).map_err(|_| {
        LspError::coded(
            "FS_INVALID_UTF8",
            format!("source \"{file_path}\" is not valid UTF-8"),
        )
    })?;
    Ok(HostSource {
        file_url: file_url(&canonical)?,
        text,
    })
}

fn file_url(path: &Path) -> Result<String, LspError> {
    Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|()| {
            LspError::coded(
                "FS_NOT_FOUND",
                format!("path \"{}\" has no file URL", path.display()),
            )
        })
}

/// The host configuration table: provider id → local server configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalLspServers {
    /// Non-empty table of stable provider ids to independent server configs.
    pub servers: BTreeMap<String, LocalLspConfig>,
}

impl LocalLspServers {
    /// Parse the JSON configuration document.
    ///
    /// # Errors
    ///
    /// `LSP_INVALID_CONFIG` when the document is not valid JSON for the table.
    pub fn parse(text: &str) -> Result<Self, LspError> {
        serde_json::from_str(text).map_err(|error| {
            LspError::invalid_config(format!("lsp-stdio: invalid config: {error}"))
        })
    }

    /// Validate every server entry before any provider is published.
    ///
    /// # Errors
    ///
    /// `LSP_INVALID_CONFIG` for an empty table, an empty provider id, or a
    /// malformed server bound.
    pub fn validate(&self) -> Result<(), LspError> {
        if self.servers.is_empty() {
            return Err(LspError::invalid_config(
                "lsp-stdio: servers must contain at least one server",
            ));
        }
        for (provider_id, config) in &self.servers {
            if provider_id.trim().is_empty() {
                return Err(LspError::invalid_config(
                    "lsp-stdio: server ids must be non-empty strings",
                ));
            }
            config.validate(provider_id)?;
        }
        Ok(())
    }

    /// Validate every entry, then resolve every executable before returning any
    /// provider, matching the oracle's all-or-nothing setup.
    ///
    /// # Errors
    ///
    /// A validation failure, a malformed extension table, or an executable that
    /// is missing or not executable.
    pub fn build(&self) -> Result<Vec<LocalLspProvider>, LspError> {
        self.validate()?;
        let mut providers = Vec::with_capacity(self.servers.len());
        for (provider_id, config) in &self.servers {
            providers.push(LocalLspProvider::new(provider_id.clone(), config.clone())?);
        }
        Ok(providers)
    }
}

/// The providers and registry routes one server table installed.
#[derive(Debug)]
pub struct LocalLspComposition {
    providers: Vec<Arc<LocalLspProvider>>,
    registrations: Vec<crate::registry::LspRegistration>,
}

impl LocalLspComposition {
    /// The shared providers, for host disposal and inspection.
    #[must_use]
    pub fn providers(&self) -> &[Arc<LocalLspProvider>] {
        &self.providers
    }

    /// The registry routes this composition installed, released on drop.
    #[must_use]
    pub fn registrations(&self) -> &[crate::registry::LspRegistration] {
        &self.registrations
    }

    /// Dispose every live server instance. The registry routes are released
    /// when this composition and its registrations drop.
    pub async fn dispose(&self) {
        for provider in &self.providers {
            provider.dispose_all().await;
        }
    }
}

/// Build the configured providers and register them in one registry.
///
/// Every entry is validated and every executable resolved before the first
/// route is published. A registry conflict releases the routes installed so far
/// and publishes nothing.
///
/// # Errors
///
/// A server-table, executable-resolution, or registry-conflict failure.
pub fn compose_local_servers(
    servers: &LocalLspServers,
    registry: &crate::registry::LspRegistry,
) -> Result<LocalLspComposition, LspError> {
    let built = servers.build()?;
    let mut providers = Vec::with_capacity(built.len());
    let mut registrations = Vec::with_capacity(built.len());
    for provider in built {
        let provider = Arc::new(provider);
        let shared: Arc<dyn crate::registry::LspProvider> = provider.clone();
        match registry.register_provider(shared) {
            Ok(registration) => {
                registrations.push(registration);
                providers.push(provider);
            }
            Err(error) => {
                drop(registrations);
                return Err(error);
            }
        }
    }
    Ok(LocalLspComposition {
        providers,
        registrations,
    })
}
