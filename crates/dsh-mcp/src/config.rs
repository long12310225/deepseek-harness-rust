//! MCP server configuration, defaults, and validation.
//!
//! The two transports and their defaults mirror the oracle package
//! `@deepseek-ai/dsh-mcp-client` (`src/index.ts`, `src/config.ts`,
//! `src/connection.ts`). Defaults and bounds are explicit configuration, not
//! hidden tunables: [`McpServerConfig::validate`] rejects every out-of-range
//! value before a process starts.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Default timeout for one `tools/call` or resource request (ms).
pub const DEFAULT_TOOL_CALL_TIMEOUT_MS: u64 = 60_000;

/// Default budget for transport closure and local cleanup (ms).
pub const DEFAULT_CLOSE_TIMEOUT_MS: u64 = 5_000;

/// Default cap on attributed UTF-8 bytes of server instructions.
pub const DEFAULT_MAX_INSTRUCTION_BYTES: usize = 32_768;

/// Default cap on each tool summary in an on-demand server's catalog.
pub const DEFAULT_CATALOG_DESCRIPTION_MAX_LENGTH: usize = 160;

/// Node's largest timer delay; the oracle validates reconnect fields against it.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Longest accepted `serverName`, kept below the public tool-name budget.
pub const SERVER_NAME_MAX_LENGTH: usize = 32;

/// How a server publishes its tools.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolLoading {
    /// Register every discovered tool eagerly (the oracle default).
    #[default]
    Eager,
    /// Keep tools out of the tool list until an agent loads them.
    OnDemand,
}

/// Automatic reconnect policy after a lost connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconnectConfig {
    /// Reconnect automatically after a lost connection.
    pub enabled: bool,
    /// First reconnect delay; doubles per consecutive failed attempt.
    pub initial_delay_ms: u64,
    /// Backoff ceiling; also the uptime after which the attempt budget resets.
    pub max_delay_ms: u64,
    /// Consecutive failed attempts per outage before giving up.
    pub max_attempts: u64,
}

impl Default for ReconnectConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            initial_delay_ms: 500,
            max_delay_ms: 30_000,
            max_attempts: 10,
        }
    }
}

/// A validated reconnect policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedReconnectPolicy {
    /// Reconnect automatically after a lost connection.
    pub enabled: bool,
    /// First reconnect delay.
    pub initial_delay_ms: u64,
    /// Backoff ceiling.
    pub max_delay_ms: u64,
    /// Attempt budget per outage.
    pub max_attempts: u64,
}

/// Default timeout for one authorization-server request (ms).
pub const DEFAULT_OAUTH_REQUEST_TIMEOUT_MS: u64 = 10_000;

/// Default deadline through a browser callback and token exchange (ms).
pub const DEFAULT_OAUTH_AUTHORIZATION_TIMEOUT_MS: u64 = 600_000;

/// Explicit MCP OAuth authorization configuration.
///
/// The interactive browser flow is owned by the desktop/sidecar; the Rust CLI
/// client consumes and refreshes the same `credentialKey` grant, so both
/// surfaces share one authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthConfig {
    /// Stable `mcp-client/<id>` credential-record address.
    pub credential_key: String,
    /// Pre-registered public client; omission uses the grant's client.
    pub client_id: Option<String>,
    /// Requested scope; omission uses the server's challenge.
    pub scope: Option<String>,
    /// Deadline for each authorization-server request (ms).
    pub request_timeout_ms: u64,
    /// Deadline through a browser callback and token exchange (ms).
    pub authorization_timeout_ms: u64,
}

impl OAuthConfig {
    /// One OAuth configuration with the oracle defaults.
    #[must_use]
    pub fn new(credential_key: impl Into<String>) -> Self {
        Self {
            credential_key: credential_key.into(),
            client_id: None,
            scope: None,
            request_timeout_ms: DEFAULT_OAUTH_REQUEST_TIMEOUT_MS,
            authorization_timeout_ms: DEFAULT_OAUTH_AUTHORIZATION_TIMEOUT_MS,
        }
    }

    /// Set the pre-registered client id.
    #[must_use]
    pub fn with_client_id(mut self, client_id: impl Into<String>) -> Self {
        self.client_id = Some(client_id.into());
        self
    }

    /// Set the requested scope.
    #[must_use]
    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        self.scope = Some(scope.into());
        self
    }

    /// Set the per-request authorization timeout.
    #[must_use]
    pub fn with_request_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.request_timeout_ms = timeout_ms;
        self
    }

    /// Set the interactive authorization timeout.
    #[must_use]
    pub fn with_authorization_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.authorization_timeout_ms = timeout_ms;
        self
    }

    fn validate(&self) -> Result<(), String> {
        if !self.credential_key.starts_with("mcp-client/")
            || self.credential_key.len() <= "mcp-client/".len()
        {
            return Err(format!(
                "mcp-client oauth.credentialKey \"{}\" must start with \"mcp-client/\"",
                self.credential_key
            ));
        }
        if self.client_id.as_deref().is_some_and(str::is_empty) {
            return Err("mcp-client oauth.clientId must be non-empty".to_owned());
        }
        assert_timer_delay(self.request_timeout_ms, "mcp-client oauth.requestTimeoutMs")?;
        assert_timer_delay(
            self.authorization_timeout_ms,
            "mcp-client oauth.authorizationTimeoutMs",
        )?;
        Ok(())
    }
}

/// Where one server runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpTransport {
    /// A spawned child process speaking newline-delimited JSON-RPC on stdio.
    Stdio {
        /// Executable used to start the server.
        command: String,
        /// Arguments passed directly, without shell interpolation.
        args: Vec<String>,
        /// Extra env vars merged on top of the scrubbed ambient environment.
        env: BTreeMap<String, String>,
        /// Working directory for the child process.
        cwd: Option<PathBuf>,
    },
    /// An MCP Streamable HTTP endpoint.
    StreamableHttp {
        /// MCP endpoint URL.
        url: String,
        /// Additional request headers.
        headers: BTreeMap<String, String>,
    },
}

/// One MCP server's complete configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerConfig {
    /// Stable local namespace for this server's model-facing tool names.
    pub server_name: String,
    /// Transport and its connection settings.
    pub transport: McpTransport,
    /// Timeout per tool call or resource request (ms).
    pub tool_call_timeout_ms: u64,
    /// Optional budget for template resolution, negotiation, connection, and
    /// the initial tool synchronization (ms).
    pub startup_timeout_ms: Option<u64>,
    /// Budget for transport closure and local cleanup (ms).
    pub close_timeout_ms: u64,
    /// Fail activation when the initial connection or tool synchronization fails.
    pub fail_on_startup_error: bool,
    /// Maximum UTF-8 bytes of attributed server instructions.
    pub max_instruction_bytes: usize,
    /// Automatic reconnect policy.
    pub reconnect: ReconnectConfig,
    /// Eager or on-demand tool loading.
    pub tool_loading: ToolLoading,
    /// Maximum characters of each tool summary in an on-demand catalog.
    pub catalog_description_max_length: usize,
    /// Explicit OAuth authorization for a Streamable HTTP server.
    pub oauth: Option<OAuthConfig>,
}

impl McpServerConfig {
    /// One stdio server with the oracle defaults.
    #[must_use]
    pub fn stdio(server_name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            transport: McpTransport::Stdio {
                command: command.into(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: None,
            },
            tool_call_timeout_ms: DEFAULT_TOOL_CALL_TIMEOUT_MS,
            startup_timeout_ms: None,
            close_timeout_ms: DEFAULT_CLOSE_TIMEOUT_MS,
            fail_on_startup_error: false,
            max_instruction_bytes: DEFAULT_MAX_INSTRUCTION_BYTES,
            reconnect: ReconnectConfig::default(),
            tool_loading: ToolLoading::Eager,
            catalog_description_max_length: DEFAULT_CATALOG_DESCRIPTION_MAX_LENGTH,
            oauth: None,
        }
    }

    /// One Streamable HTTP server with the oracle defaults.
    #[must_use]
    pub fn streamable_http(server_name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            transport: McpTransport::StreamableHttp {
                url: url.into(),
                headers: BTreeMap::new(),
            },
            tool_call_timeout_ms: DEFAULT_TOOL_CALL_TIMEOUT_MS,
            startup_timeout_ms: None,
            close_timeout_ms: DEFAULT_CLOSE_TIMEOUT_MS,
            fail_on_startup_error: false,
            max_instruction_bytes: DEFAULT_MAX_INSTRUCTION_BYTES,
            reconnect: ReconnectConfig::default(),
            tool_loading: ToolLoading::Eager,
            catalog_description_max_length: DEFAULT_CATALOG_DESCRIPTION_MAX_LENGTH,
            oauth: None,
        }
    }

    /// Set the child arguments (stdio only).
    #[must_use]
    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        if let McpTransport::Stdio {
            args: ref mut current,
            ..
        } = self.transport
        {
            *current = args.into_iter().map(Into::into).collect();
        }
        self
    }

    /// Set one child environment value (stdio only).
    #[must_use]
    pub fn with_env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        if let McpTransport::Stdio {
            env: ref mut current,
            ..
        } = self.transport
        {
            current.insert(name.into(), value.into());
        }
        self
    }

    /// Set the child working directory (stdio only).
    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        if let McpTransport::Stdio {
            cwd: ref mut current,
            ..
        } = self.transport
        {
            *current = Some(cwd.into());
        }
        self
    }

    /// Set one HTTP request header (Streamable HTTP only).
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        if let McpTransport::StreamableHttp {
            headers: ref mut current,
            ..
        } = self.transport
        {
            current.insert(name.into(), value.into());
        }
        self
    }

    /// Override the per-call timeout.
    #[must_use]
    pub fn with_tool_call_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.tool_call_timeout_ms = timeout_ms;
        self
    }

    /// Override the whole-attempt startup budget.
    #[must_use]
    pub fn with_startup_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.startup_timeout_ms = Some(timeout_ms);
        self
    }

    /// Override the cleanup budget.
    #[must_use]
    pub fn with_close_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.close_timeout_ms = timeout_ms;
        self
    }

    /// Override the instructions byte cap.
    #[must_use]
    pub fn with_max_instruction_bytes(mut self, bytes: usize) -> Self {
        self.max_instruction_bytes = bytes;
        self
    }

    /// Override the on-demand catalog description cap.
    #[must_use]
    pub fn with_catalog_description_max_length(mut self, length: usize) -> Self {
        self.catalog_description_max_length = length;
        self
    }

    /// Override the reconnect policy.
    #[must_use]
    pub fn with_reconnect(mut self, reconnect: ReconnectConfig) -> Self {
        self.reconnect = reconnect;
        self
    }

    /// Select eager or on-demand tool loading.
    #[must_use]
    pub fn with_tool_loading(mut self, tool_loading: ToolLoading) -> Self {
        self.tool_loading = tool_loading;
        self
    }

    /// Whether the initial failure rejects activation.
    #[must_use]
    pub fn with_fail_on_startup_error(mut self, fail: bool) -> Self {
        self.fail_on_startup_error = fail;
        self
    }

    /// Attach explicit OAuth authorization (Streamable HTTP only).
    #[must_use]
    pub fn with_oauth(mut self, oauth: OAuthConfig) -> Self {
        self.oauth = Some(oauth);
        self
    }

    /// Resolve and validate every bound this configuration owns.
    ///
    /// Messages name the offending field, following the oracle's resolve step.
    pub fn validate(&self) -> Result<(), String> {
        let label = format!("mcp-client({})", self.server_name);
        if !is_valid_server_name(&self.server_name) {
            return Err(format!(
                "mcp-client: serverName \"{}\" must match [A-Za-z0-9_-]{{1,{SERVER_NAME_MAX_LENGTH}}}",
                self.server_name
            ));
        }
        if let Some(timeout_ms) = self.startup_timeout_ms {
            assert_timer_delay(timeout_ms, &format!("{label}: startupTimeoutMs"))?;
        }
        assert_timer_delay(self.close_timeout_ms, &format!("{label}: closeTimeoutMs"))?;
        if self.max_instruction_bytes == 0 {
            return Err(format!(
                "{label}: maxInstructionBytes must be a positive integer"
            ));
        }
        if self.catalog_description_max_length < 4 {
            return Err(format!(
                "{label}: catalogDescriptionMaxLength must be an integer of at least 4"
            ));
        }
        resolve_reconnect_policy(Some(&self.reconnect), &format!("{label}: reconnect"))?;
        if let Some(oauth) = &self.oauth {
            if !matches!(self.transport, McpTransport::StreamableHttp { .. }) {
                return Err(format!("{label}: oauth is only valid for Streamable HTTP"));
            }
            oauth.validate()?;
        }
        Ok(())
    }
}

/// Validate and resolve one reconnect section.
///
/// `path` names the configuration path, for example
/// `mcp-client(github): reconnect`.
pub fn resolve_reconnect_policy(
    config: Option<&ReconnectConfig>,
    path: &str,
) -> Result<ResolvedReconnectPolicy, String> {
    let defaults = ReconnectConfig::default();
    let config = config.unwrap_or(&defaults);
    if config.initial_delay_ms == 0 || config.initial_delay_ms > MAX_TIMER_DELAY_MS {
        return Err(format!(
            "{path}.initialDelayMs must be a positive finite number no greater than {MAX_TIMER_DELAY_MS}"
        ));
    }
    if config.max_delay_ms == 0 || config.max_delay_ms > MAX_TIMER_DELAY_MS {
        return Err(format!(
            "{path}.maxDelayMs must be a positive finite number no greater than {MAX_TIMER_DELAY_MS}"
        ));
    }
    if config.initial_delay_ms > config.max_delay_ms {
        return Err(format!(
            "{path}.initialDelayMs must be less than or equal to maxDelayMs"
        ));
    }
    if config.max_attempts < 1 {
        return Err(format!("{path}.maxAttempts must be a positive integer"));
    }
    Ok(ResolvedReconnectPolicy {
        enabled: config.enabled,
        initial_delay_ms: config.initial_delay_ms,
        max_delay_ms: config.max_delay_ms,
        max_attempts: config.max_attempts,
    })
}

fn assert_timer_delay(value: u64, name: &str) -> Result<(), String> {
    if value == 0 || value > MAX_TIMER_DELAY_MS {
        return Err(format!(
            "{name} must be a positive finite number no greater than {MAX_TIMER_DELAY_MS}"
        ));
    }
    Ok(())
}

/// Parse one deployment JSON document of `mcp-client` server entries.
///
/// This is a Rust-port-only seam: the oracle reads its servers from the Cordis
/// profile (`cordis.yml`), and this port has no profile source yet (Wave 7), so
/// a deployment can hand the same configuration to the binary as JSON under the
/// same `mcp-client` key names:
///
/// ```json
/// {
///   "servers": [
///     {"serverName": "fixture", "command": "node", "args": ["server.mjs"]},
///     {"serverName": "docs", "url": "https://example.test/mcp"}
///   ]
/// }
/// ```
///
/// Either `{"servers": [...]}` or a bare array of entries is accepted. Each
/// entry names exactly one transport: `command` (stdio) or `url` (Streamable
/// HTTP). Every other field is optional and uses the oracle's camelCase names.
/// Unknown keys are rejected like every other configuration surface, and each
/// entry is validated with [`McpServerConfig::validate`] before it is returned.
pub fn parse_server_configs(value: &Value) -> Result<Vec<McpServerConfig>, String> {
    let entries = match value {
        Value::Array(entries) => entries,
        Value::Object(object) => match object.get("servers") {
            Some(Value::Array(entries)) => {
                for key in object.keys() {
                    if key != "servers" {
                        return Err(format!(
                            "mcp-client config: unknown key \"{key}\"; the document accepts only \"servers\""
                        ));
                    }
                }
                entries
            }
            Some(_) => return Err("mcp-client config: servers must be an array".to_owned()),
            None => {
                return Err("mcp-client config: the document names no \"servers\" array".to_owned());
            }
        },
        _ => {
            return Err(
                "mcp-client config: the document must be a server array or {\"servers\": [...]}"
                    .to_owned(),
            );
        }
    };
    let mut configs = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let config = parse_server_config(entry, index)?;
        config.validate()?;
        configs.push(config);
    }
    Ok(configs)
}

/// Parse one deployment JSON document from text.
///
/// A leading UTF-8 byte-order mark is tolerated because the deployment files
/// this seam reads are often written by Windows tooling that emits one.
pub fn parse_server_configs_json(text: &str) -> Result<Vec<McpServerConfig>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("mcp-client config: invalid JSON: {error}"))?;
    parse_server_configs(&value)
}

const SERVER_CONFIG_KEYS: &[&str] = &[
    "serverName",
    "command",
    "args",
    "env",
    "cwd",
    "url",
    "headers",
    "toolCallTimeoutMs",
    "startupTimeoutMs",
    "closeTimeoutMs",
    "failOnStartupError",
    "maxInstructionBytes",
    "toolLoading",
    "catalogDescriptionMaxLength",
    "reconnect",
    "oauth",
];

const RECONNECT_KEYS: &[&str] = &["enabled", "initialDelayMs", "maxDelayMs", "maxAttempts"];

const OAUTH_KEYS: &[&str] = &[
    "credentialKey",
    "clientId",
    "scope",
    "requestTimeoutMs",
    "authorizationTimeoutMs",
];

fn parse_server_config(value: &Value, index: usize) -> Result<McpServerConfig, String> {
    let path = format!("mcp-client config: servers[{index}]");
    let object = value
        .as_object()
        .ok_or_else(|| format!("{path} must be an object"))?;
    for key in object.keys() {
        if !SERVER_CONFIG_KEYS.contains(&key.as_str()) {
            return Err(format!("{path}: unknown key \"{key}\""));
        }
    }
    let server_name = required_string(object.get("serverName"), &format!("{path}.serverName"))?;
    let command = optional_string(object.get("command"), &format!("{path}.command"))?;
    let url = optional_string(object.get("url"), &format!("{path}.url"))?;
    let mut config = match (command, url) {
        (Some(command), None) => McpServerConfig::stdio(server_name, command),
        (None, Some(url)) => McpServerConfig::streamable_http(server_name, url),
        (Some(_), Some(_)) => {
            return Err(format!(
                "{path} names both \"command\" and \"url\"; an entry has exactly one transport"
            ));
        }
        (None, None) => {
            return Err(format!(
                "{path} names neither \"command\" (stdio) nor \"url\" (Streamable HTTP)"
            ));
        }
    };
    if let Some(args) = object.get("args") {
        let args = string_array(args, &format!("{path}.args"))?;
        config = config.with_args(args);
    }
    if let Some(env) = object.get("env") {
        for (name, value) in string_map(env, &format!("{path}.env"))? {
            config = config.with_env(name, value);
        }
    }
    if let Some(cwd) = optional_string(object.get("cwd"), &format!("{path}.cwd"))? {
        config = config.with_cwd(cwd);
    }
    if let Some(headers) = object.get("headers") {
        for (name, value) in string_map(headers, &format!("{path}.headers"))? {
            config = config.with_header(name, value);
        }
    }
    if let Some(timeout) = optional_u64(
        object.get("toolCallTimeoutMs"),
        &format!("{path}.toolCallTimeoutMs"),
    )? {
        config = config.with_tool_call_timeout_ms(timeout);
    }
    if let Some(timeout) = optional_u64(
        object.get("startupTimeoutMs"),
        &format!("{path}.startupTimeoutMs"),
    )? {
        config = config.with_startup_timeout_ms(timeout);
    }
    if let Some(timeout) = optional_u64(
        object.get("closeTimeoutMs"),
        &format!("{path}.closeTimeoutMs"),
    )? {
        config = config.with_close_timeout_ms(timeout);
    }
    if let Some(fail) = optional_bool(
        object.get("failOnStartupError"),
        &format!("{path}.failOnStartupError"),
    )? {
        config = config.with_fail_on_startup_error(fail);
    }
    if let Some(bytes) = optional_u64(
        object.get("maxInstructionBytes"),
        &format!("{path}.maxInstructionBytes"),
    )? {
        config = config.with_max_instruction_bytes(usize::try_from(bytes).map_err(|_| {
            format!("{path}.maxInstructionBytes does not fit this platform's address space")
        })?);
    }
    if let Some(loading) = object.get("toolLoading") {
        let loading = loading
            .as_str()
            .ok_or_else(|| format!("{path}.toolLoading must be a string"))?;
        config = config.with_tool_loading(match loading {
            "eager" => ToolLoading::Eager,
            "on-demand" => ToolLoading::OnDemand,
            other => {
                return Err(format!(
                    "{path}.toolLoading must be \"eager\" or \"on-demand\" (got \"{other}\")"
                ));
            }
        });
    }
    if let Some(length) = optional_u64(
        object.get("catalogDescriptionMaxLength"),
        &format!("{path}.catalogDescriptionMaxLength"),
    )? {
        config = config.with_catalog_description_max_length(
            usize::try_from(length)
                .map_err(|_| format!("{path}.catalogDescriptionMaxLength is out of range"))?,
        );
    }
    if let Some(reconnect) = object.get("reconnect") {
        config = config.with_reconnect(parse_reconnect(reconnect, &format!("{path}.reconnect"))?);
    }
    if let Some(oauth) = object.get("oauth") {
        config = config.with_oauth(parse_oauth(oauth, &format!("{path}.oauth"))?);
    }
    Ok(config)
}

fn parse_oauth(value: &Value, path: &str) -> Result<OAuthConfig, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{path} must be an object"))?;
    for key in object.keys() {
        if !OAUTH_KEYS.contains(&key.as_str()) {
            return Err(format!("{path}: unknown key \"{key}\""));
        }
    }
    let key = required_string(
        object.get("credentialKey"),
        &format!("{path}.credentialKey"),
    )?;
    let mut config = OAuthConfig::new(key);
    if let Some(client_id) = optional_string(object.get("clientId"), &format!("{path}.clientId"))? {
        config = config.with_client_id(client_id);
    }
    if let Some(scope) = optional_string(object.get("scope"), &format!("{path}.scope"))? {
        config = config.with_scope(scope);
    }
    if let Some(timeout) = optional_u64(
        object.get("requestTimeoutMs"),
        &format!("{path}.requestTimeoutMs"),
    )? {
        config = config.with_request_timeout_ms(timeout);
    }
    if let Some(timeout) = optional_u64(
        object.get("authorizationTimeoutMs"),
        &format!("{path}.authorizationTimeoutMs"),
    )? {
        config = config.with_authorization_timeout_ms(timeout);
    }
    Ok(config)
}

fn parse_reconnect(value: &Value, path: &str) -> Result<ReconnectConfig, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{path} must be an object"))?;
    for key in object.keys() {
        if !RECONNECT_KEYS.contains(&key.as_str()) {
            return Err(format!("{path}: unknown key \"{key}\""));
        }
    }
    let defaults = ReconnectConfig::default();
    Ok(ReconnectConfig {
        enabled: optional_bool(object.get("enabled"), &format!("{path}.enabled"))?
            .unwrap_or(defaults.enabled),
        initial_delay_ms: optional_u64(
            object.get("initialDelayMs"),
            &format!("{path}.initialDelayMs"),
        )?
        .unwrap_or(defaults.initial_delay_ms),
        max_delay_ms: optional_u64(object.get("maxDelayMs"), &format!("{path}.maxDelayMs"))?
            .unwrap_or(defaults.max_delay_ms),
        max_attempts: optional_u64(object.get("maxAttempts"), &format!("{path}.maxAttempts"))?
            .unwrap_or(defaults.max_attempts),
    })
}

fn required_string(value: Option<&Value>, path: &str) -> Result<String, String> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        Some(Value::String(_)) => Err(format!("{path} must not be empty")),
        Some(_) => Err(format!("{path} must be a string")),
        None => Err(format!("{path} is required")),
    }
}

fn optional_string(value: Option<&Value>, path: &str) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) if !text.is_empty() => Ok(Some(text.clone())),
        Some(Value::String(_)) => Err(format!("{path} must not be empty")),
        Some(_) => Err(format!("{path} must be a string")),
    }
}

fn optional_u64(value: Option<&Value>, path: &str) -> Result<Option<u64>, String> {
    match value {
        None => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{path} must be a non-negative integer")),
        Some(_) => Err(format!("{path} must be a non-negative integer")),
    }
}

fn optional_bool(value: Option<&Value>, path: &str) -> Result<Option<bool>, String> {
    match value {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{path} must be a boolean")),
    }
}

fn string_array(value: &Value, path: &str) -> Result<Vec<String>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("{path} must be an array of strings"))?;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{path}[{index}] must be a string"))
        })
        .collect()
}

fn string_map(value: &Value, path: &str) -> Result<Vec<(String, String)>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{path} must be an object of strings"))?;
    object
        .iter()
        .map(|(name, value)| {
            value
                .as_str()
                .map(|value| (name.clone(), value.to_owned()))
                .ok_or_else(|| format!("{path}.{name} must be a string"))
        })
        .collect()
}

/// Whether `name` matches the oracle's `[A-Za-z0-9_-]{1,32}` server namespace.
#[must_use]
pub fn is_valid_server_name(name: &str) -> bool {
    let mut count = 0;
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            count += 1;
        } else {
            return false;
        }
    }
    (1..=SERVER_NAME_MAX_LENGTH).contains(&count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_oracle() {
        let config = McpServerConfig::stdio("srv", "node");
        assert_eq!(config.tool_call_timeout_ms, 60_000);
        assert_eq!(config.startup_timeout_ms, None);
        assert_eq!(config.close_timeout_ms, 5_000);
        assert!(!config.fail_on_startup_error);
        assert_eq!(config.max_instruction_bytes, 32_768);
        assert_eq!(config.reconnect, ReconnectConfig::default());
        assert_eq!(config.tool_loading, ToolLoading::Eager);
        assert_eq!(config.catalog_description_max_length, 160);
        config.validate().expect("defaults are valid");
    }

    #[test]
    fn server_names_follow_the_oracle_pattern() {
        for name in ["github", "web-1", "A_b", "a"] {
            assert!(is_valid_server_name(name), "{name}");
        }
        for name in ["", "has space", "dotted.name", &"a".repeat(33)] {
            assert!(!is_valid_server_name(name), "{name}");
        }
    }

    #[test]
    fn reconnect_bounds_name_the_field() {
        let path = "mcp-client(srv): reconnect";
        let zero = ReconnectConfig {
            initial_delay_ms: 0,
            ..ReconnectConfig::default()
        };
        assert_eq!(
            resolve_reconnect_policy(Some(&zero), path).unwrap_err(),
            "mcp-client(srv): reconnect.initialDelayMs must be a positive finite number no greater than 2147483647"
        );
        let inverted = ReconnectConfig {
            initial_delay_ms: 2_000,
            max_delay_ms: 1_000,
            ..ReconnectConfig::default()
        };
        assert_eq!(
            resolve_reconnect_policy(Some(&inverted), path).unwrap_err(),
            "mcp-client(srv): reconnect.initialDelayMs must be less than or equal to maxDelayMs"
        );
        let no_attempts = ReconnectConfig {
            max_attempts: 0,
            ..ReconnectConfig::default()
        };
        assert_eq!(
            resolve_reconnect_policy(Some(&no_attempts), path).unwrap_err(),
            "mcp-client(srv): reconnect.maxAttempts must be a positive integer"
        );
    }

    #[test]
    fn instructions_and_catalog_caps_are_rejected() {
        assert_eq!(
            McpServerConfig::stdio("srv", "node")
                .with_max_instruction_bytes(0)
                .validate()
                .unwrap_err(),
            "mcp-client(srv): maxInstructionBytes must be a positive integer"
        );
    }

    #[test]
    fn the_deployment_document_parses_both_transports() {
        let text = r#"{
            "servers": [
                {
                    "serverName": "fixture",
                    "command": "node",
                    "args": ["server.mjs", "--quiet"],
                    "env": {"TOKEN": "x"},
                    "cwd": "/tmp/work",
                    "toolCallTimeoutMs": 1000,
                    "startupTimeoutMs": 2000,
                    "closeTimeoutMs": 3000,
                    "failOnStartupError": true,
                    "maxInstructionBytes": 1024,
                    "toolLoading": "on-demand",
                    "catalogDescriptionMaxLength": 32,
                    "reconnect": {"enabled": false, "initialDelayMs": 10, "maxDelayMs": 20, "maxAttempts": 3}
                },
                {"serverName": "docs", "url": "https://example.test/mcp", "headers": {"Authorization": "Bearer t"}}
            ]
        }"#;
        let configs = parse_server_configs_json(text).expect("parses");
        assert_eq!(configs.len(), 2);
        let stdio = &configs[0];
        assert_eq!(stdio.server_name, "fixture");
        assert_eq!(stdio.tool_call_timeout_ms, 1000);
        assert_eq!(stdio.startup_timeout_ms, Some(2000));
        assert_eq!(stdio.close_timeout_ms, 3000);
        assert!(stdio.fail_on_startup_error);
        assert_eq!(stdio.max_instruction_bytes, 1024);
        assert_eq!(stdio.tool_loading, ToolLoading::OnDemand);
        assert_eq!(stdio.catalog_description_max_length, 32);
        assert_eq!(
            stdio.reconnect,
            ReconnectConfig {
                enabled: false,
                initial_delay_ms: 10,
                max_delay_ms: 20,
                max_attempts: 3,
            }
        );
        match &stdio.transport {
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                assert_eq!(command, "node");
                assert_eq!(args, &vec!["server.mjs".to_owned(), "--quiet".to_owned()]);
                assert_eq!(env.get("TOKEN").map(String::as_str), Some("x"));
                assert_eq!(cwd.as_deref(), Some(std::path::Path::new("/tmp/work")));
            }
            other => panic!("expected stdio, got {other:?}"),
        }
        match &configs[1].transport {
            McpTransport::StreamableHttp { url, headers } => {
                assert_eq!(url, "https://example.test/mcp");
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer t")
                );
            }
            other => panic!("expected streamable-http, got {other:?}"),
        }
    }

    #[test]
    fn a_bare_array_is_the_same_document() {
        let configs = parse_server_configs_json(r#"[{"serverName": "one", "command": "node"}]"#)
            .expect("parse");
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0], McpServerConfig::stdio("one", "node"));
        // A Windows-written file may start with a UTF-8 byte-order mark.
        let marked =
            parse_server_configs_json("\u{feff}[{\"serverName\": \"one\", \"command\": \"node\"}]")
                .expect("parse");
        assert_eq!(marked, configs);
    }

    #[test]
    fn the_deployment_document_rejects_ambiguity_and_unknown_keys() {
        assert_eq!(
            parse_server_configs_json(r#"[{"serverName": "x"}]"#).unwrap_err(),
            "mcp-client config: servers[0] names neither \"command\" (stdio) nor \"url\" (Streamable HTTP)"
        );
        assert_eq!(
            parse_server_configs_json(
                r#"[{"serverName": "x", "command": "node", "url": "https://e.test/mcp"}]"#
            )
            .unwrap_err(),
            "mcp-client config: servers[0] names both \"command\" and \"url\"; an entry has exactly one transport"
        );
        assert_eq!(
            parse_server_configs_json(r#"[{"serverName": "x", "command": "node", "extra": 1}]"#)
                .unwrap_err(),
            "mcp-client config: servers[0]: unknown key \"extra\""
        );
        assert_eq!(
            parse_server_configs_json(r#"{"servers": [], "other": []}"#).unwrap_err(),
            "mcp-client config: unknown key \"other\"; the document accepts only \"servers\""
        );
        assert!(
            parse_server_configs_json(r#"{"servers": []"#)
                .unwrap_err()
                .starts_with("mcp-client config: invalid JSON: ")
        );
        // Validation runs on each entry, so an invalid name is refused here.
        assert_eq!(
            parse_server_configs_json(r#"[{"serverName": "bad name", "command": "node"}]"#)
                .unwrap_err(),
            "mcp-client: serverName \"bad name\" must match [A-Za-z0-9_-]{1,32}"
        );
    }

    #[test]
    fn parses_oauth_and_rejects_it_on_stdio() {
        let configs = parse_server_configs_json(
            r#"[{"serverName": "docs", "url": "https://mcp.test/mcp", "oauth": {"credentialKey": "mcp-client/docs", "clientId": "client", "scope": "read", "requestTimeoutMs": 5000}}]"#,
        )
        .expect("config");
        let oauth = configs[0].oauth.as_ref().expect("oauth");
        assert_eq!(oauth.credential_key, "mcp-client/docs");
        assert_eq!(oauth.client_id.as_deref(), Some("client"));
        assert_eq!(oauth.scope.as_deref(), Some("read"));
        assert_eq!(oauth.request_timeout_ms, 5000);

        assert_eq!(
            parse_server_configs_json(
                r#"[{"serverName": "docs", "command": "node", "oauth": {"credentialKey": "mcp-client/docs"}}]"#
            )
            .unwrap_err(),
            "mcp-client(docs): oauth is only valid for Streamable HTTP"
        );
        assert!(
            parse_server_configs_json(
                r#"[{"serverName": "docs", "url": "https://mcp.test/mcp", "oauth": {"credentialKey": "wrong"}}]"#
            )
            .unwrap_err()
            .contains("must start with")
        );
    }
}
