//! `web_fetch`, `web_search`, and the loopback web host.
//!
//! The tools and providers are ports of the pinned oracle packages
//! `@deepseek-ai/dsh-web` (the capability seam), `dsh-web-fetch-http` (the
//! anonymous HTTP fetch provider), `dsh-web-search-deepseek` (the DeepSeek
//! Messages search provider), and `dsh-tool-web` (the model-facing tools).
//! The loopback host speaks the oracle's Web RPC/WebSocket protocol:
//! `POST /api/<namespace>/<method>` with the `client-request` /
//! `server-response` envelopes, the `/api/remote.mux` stream multiplexer, the
//! launch-token/cookie authentication of the loopback host, the
//! index-injection table the vendored client boots from, and the client-module
//! boot protocol (`__ModuleLoader__`, `__DSH_BOOT__`, and `/plugins`).

#![forbid(unsafe_code)]

mod auth;
mod binary;
mod boot;
mod client_modules;
mod credentials;
mod fetch_http;
mod html;
mod market;
mod media;
mod mux;
mod onboarding;
mod read_aloud;
mod rpc;
mod search_deepseek;
mod server;
mod sessions;
mod settings_view;
mod text;
mod tool_fetch;
mod tool_search;
mod upload;
mod web;
mod workspace_bytes;

pub use auth::{
    AuthResponse, CONNECT_PATH, COOKIE_PREFIX, DEFAULT_COOKIE_MAX_AGE_DAYS, INDEX_PATH,
    INTERACTIONS_BODY, IndexOutcome, LaunchAuth, TOKEN_QUERY, UNAUTHORIZED_BODY, cookie_name,
    query_values, request_audience,
};
pub use binary::{
    BINARY_PART_PREFIX, BYTES_CODEC, BinaryAttachment, METADATA_PART, MULTIPART_CONTENT_TYPE,
    MultipartBody, PathSegment, binary_metadata, frame_multipart, random_boundary,
    render_multipart,
};
pub use boot::{
    BOOT_GLOBAL, BootGraph, BootRelease, IndexInjection, IndexInjectionPlacement, READY_MARKUP,
    REMOTE_ACCESS_GLOBAL, escape_html_attribute, insert_base_href, owner_injections, render_index,
    render_index_injections, render_row,
};
pub use client_modules::{
    CLIENT_MODULE_MANIFEST, CLIENT_MODULES_ID, ClientIsolation, ClientModuleInventory,
    ClientModuleRow, ClientModuleSource, ClientModuleTable, EmptyClientModules,
    HASH_REVISION_LENGTH, IMMUTABLE_CACHE, MAX_COMBO_URL_BYTES, ManifestClientModules,
    PACKAGE_ASSET_SEGMENT, PLUGIN_ROUTE, PluginResponse, QUEUE_SCRIPT, RESOURCE_METHODS,
    WebBootBatch, WebBootBatchPhase, WebBootEntry, WebBootGraph, artifact_revision,
    boot_injections, framed_hash, order_by_module_graph, package_asset_media_type, short_hash,
    strip_client_suffix,
};
pub use credentials::{
    ABSENT_PROVIDER_MESSAGE as CREDENTIAL_PROVIDER_ABSENT_MESSAGE, BAD_REQUEST_CODE,
    CredentialStore, CredentialsApi, INTERNAL_CODE, MAX_DESCRIBE_REFS, REJECTED_CODE,
    invalid_describe, invalid_set, invalid_unset, project_info, rejected,
};
pub use fetch_http::{
    CharsetDecoder, DEFAULT_MAX_BODY_CHARS, DEFAULT_MAX_REDIRECTS, DEFAULT_MAX_RESPONSE_BYTES,
    DEFAULT_TIMEOUT_MS, DEFAULT_USER_AGENT, FETCH_PROVIDER_DESCRIPTION, HttpFetchLimits,
    HttpFetchProvider, LOCAL_FETCH_PROVIDER_ID, WEB_FETCH_MAX_URL_LENGTH, classify_content_type,
    decoder_for_charset, is_same_origin, parse_charset, validate_fetch_url,
};
pub use market::{MARKET_METHODS, MarketApi};
pub use media::{
    ABSOLUTE_PATH_REQUIRED, DEFAULT_MEDIA_TYPE, FILE_TOO_LARGE, MEDIA_FILE_PATH, MISSING_PATH,
    MediaFileFailure, MediaFileInfo, MediaFileKind, MediaFiles, MediaResponse,
    NO_STORE as MEDIA_NO_STORE, NOSNIFF, NOT_A_REGULAR_FILE, SANDBOX_POLICY, VERSIONED_CACHE,
    media_type, serve_file as serve_media_file,
};
pub use mux::{
    CLOSE_BINARY, CLOSE_BINARY_REASON, CLOSE_FAILURE, CLOSE_FAILURE_REASON, CLOSE_INVALID,
    CLOSE_INVALID_REASON, ClientFrame, EVENT_CHANNEL_CAPACITY, EventClient, EventHub, EventOutcome,
    Live, OutcomeKind, PendingEvent, RemoteEvents, ServerFrame, SessionEventNotice, event_frame,
    parse_client_frame, parse_event_result,
};
pub use onboarding::{
    ConfigurableProvider, DEEPSEEK_ACCOUNT_PROVIDER, DEEPSEEK_OFFICIAL_PROVIDER,
    DEEPSEEK_SETTINGS_NS, DEFAULT_DEEPSEEK_REFERENCE, MISSING_CREDENTIAL_CODE, ModelsJoin,
    ModelsStatus, OnboardingReadiness, OnboardingUnavailable, PI_AI_ADAPTER_NS,
    ProviderDirectoryEntry, ProviderRow, RegisteredProvider, WELCOME_NOTICE_ACK_FIELD,
    WELCOME_NOTICE_SETTINGS_NAMESPACE, WELCOME_NOTICE_VERSION, derive_key_ref,
    join_provider_directory, missing_credential, onboarding_readiness, provider_usable,
    welcome_notice_acknowledgement, welcome_notice_pending,
};
pub use read_aloud::{READ_ALOUD_METHODS, ReadAloudApi, SessionReplies};
pub use rpc::{
    CREDENTIAL_METHODS, CallOutcome, Dispatcher, EVENT_RESULT_ENDPOINT, EVENT_STREAM_ENDPOINT,
    GATEWAY_METHODS, MethodSpec, RpcFailure, SESSION_METHODS, SETTINGS_METHODS, SettingsView,
    WORKSPACE_METHODS, address_session_id, assert_arguments, decode_payload, decode_prompt,
    empty_event_payload, expected_revision, find_method, follow_snapshot, optional_count, path_ops,
    quoted, request_object, request_string, required_arg, required_object_arg, session_state,
    split_endpoint, tail_records,
};
pub use search_deepseek::{
    DEEPSEEK_DEFAULT_API_VERSION, DEEPSEEK_DEFAULT_BASE_URL, DEEPSEEK_DEFAULT_MAX_TOKENS,
    DEEPSEEK_DEFAULT_MAX_USES, DEEPSEEK_DEFAULT_MODEL, DEEPSEEK_PROVIDER_ID, DEFAULT_API_KEY_ENV,
    DeepSeekSearchConfig, DeepSeekSearchProvider, SEARCH_BASE_URL_ENV, SEARCH_PROVIDER_DESCRIPTION,
    citation_snippets, map_anthropic_response,
};
pub use server::{ServerState, WebAuth, WebServerConfig, WebServerHandle, start_server};
pub use sessions::{
    MemorySessions, PromptRequest, SESSION_LIST_LIMIT, SessionDirectory, SessionFailure,
    SessionSource, SessionSummary, append_prompt, artifact_cursor, artifact_is_blank,
    artifact_updated_at, projection_baseline as session_projection_baseline, summary_of,
    wire_event, wire_header, wire_record,
};
pub use settings_view::{
    ABSENT_PROVIDER_MESSAGE as SETTINGS_PROVIDER_ABSENT_MESSAGE, SettingsWrite, SettingsWriteMode,
    namespace_view,
};
pub use tool_fetch::{
    EXTERNAL_WEB_CONTENT_NOTICE, RenderedFetch, TRUNCATION_FOOTER, WebFetchTool,
    fetch_meta_from_value, format_fetch_output, parse_fetch_args, render_fetch_output,
};
pub use tool_search::{
    WEB_SEARCH_MAX_QUERIES, WEB_SEARCH_MAX_RESULTS, WEB_SEARCH_SUMMARY_MAX_CHARS, WebSearchTool,
    WebSearchToolConfig, format_search_output, parse_search_args, search_meta_from_value,
};
pub use upload::{
    ATTACHMENT_INVALID_CODE, CONTENT_TYPE_REFUSAL, DEFAULT_MAX_IMAGE_BYTES,
    DEFAULT_MAX_IMAGE_DIMENSION, DEFAULT_MAX_IMAGE_PIXELS, DEFAULT_MAX_IMAGES_PER_MESSAGE,
    DEFAULT_MAX_MESSAGE_IMAGE_BYTES, FILE_UPLOAD_PATH, FILE_UPLOAD_ROUTE, FileUploads,
    IMAGE_MEDIA_TYPES, IMAGE_TOO_LARGE_MESSAGE, IMAGE_TOO_LARGE_REASON, ImageLimits,
    JSON_CONTENT_TYPE as UPLOAD_JSON_CONTENT_TYPE, NOT_FOUND_BODY, SESSION_ID_REFUSAL,
    SUBAGENT_FILE_UNSUPPORTED_MESSAGE, SUBAGENT_FILE_UNSUPPORTED_REASON,
    UNSUPPORTED_IMAGE_TYPE_REASON, UPLOAD_CACHE_CONTROL, UPLOAD_REQUEST_CONTENT_TYPE, UploadKind,
    UploadRequest, UploadResponse, admit_image, as_rpc_failure, handle_upload, read_at_most,
};
pub use web::{
    DEEPSEEK_MODEL_ROUTES, DEEPSEEK_ROUTE_SEARCH_PROVIDER, OTHER_ROUTE_SEARCH_PROVIDER, WebError,
    WebFetchBody, WebFetchProvider, WebFetchRequest, WebFetchResult, WebProviderInfo,
    WebProviderList, WebRuntime, WebSearchProvider, WebSearchRequest, WebSearchResult,
    WebSearchSource, cap_sources,
};
pub use workspace_bytes::{
    READ_BYTES_ENDPOINT, WorkspaceByteRequest, WorkspaceByteValue, WorkspaceBytes,
    decode_read_bytes, framed as framed_workspace_bytes,
};

use dsh_tools::ToolRegistry;
use std::sync::Arc;

/// Default cooperative tool-call timeout budget (ms) for the web tools.
pub const DEFAULT_WEB_TOOL_TIMEOUT_MS: u64 = 30_000;

/// Default cap on one `web_fetch` output and on source characters converted
/// synchronously.
pub const DEFAULT_FETCH_MAX_OUTPUT_CHARS: usize = 200_000;

/// Fetch tool defaults.
#[derive(Clone, Copy, Debug)]
pub struct FetchConfig {
    /// Maximum characters returned.
    pub max_chars: usize,
    /// Request timeout.
    pub timeout_ms: u64,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            max_chars: DEFAULT_FETCH_MAX_OUTPUT_CHARS,
            timeout_ms: DEFAULT_WEB_TOOL_TIMEOUT_MS,
        }
    }
}

/// Plugin config: which web tools to register, search bounds, per-tool
/// budgets, and the fetch output cap.
#[derive(Clone, Debug)]
pub struct ToolWebConfig {
    /// Register `web_search`. Defaults to true.
    pub search: bool,
    /// Register `web_fetch`. Defaults to true.
    pub fetch: bool,
    /// Upper bound on sources returned by one `web_search` call. Defaults to 10.
    pub search_max_results: usize,
    /// Upper bound on queries accepted by one `web_search` call. Defaults to 10.
    pub search_max_queries: usize,
    /// Cap on each source summary in `web_search` output. Defaults to 800.
    pub search_summary_max_chars: usize,
    /// Cooperative timeout budget (ms) for `web_fetch`. Defaults to 30000.
    pub fetch_timeout_ms: u64,
    /// Cooperative timeout budget (ms) for `web_search`. Defaults to 30000.
    pub search_timeout_ms: u64,
    /// Cap on source characters converted and complete `web_fetch` output
    /// characters. Defaults to 200000.
    pub fetch_max_output_chars: usize,
}

impl Default for ToolWebConfig {
    fn default() -> Self {
        Self {
            search: true,
            fetch: true,
            search_max_results: WEB_SEARCH_MAX_RESULTS,
            search_max_queries: WEB_SEARCH_MAX_QUERIES,
            search_summary_max_chars: WEB_SEARCH_SUMMARY_MAX_CHARS,
            fetch_timeout_ms: DEFAULT_WEB_TOOL_TIMEOUT_MS,
            search_timeout_ms: DEFAULT_WEB_TOOL_TIMEOUT_MS,
            fetch_max_output_chars: DEFAULT_FETCH_MAX_OUTPUT_CHARS,
        }
    }
}

impl ToolWebConfig {
    /// Reject configured count, timeout, and character caps that are not
    /// positive integers.
    pub fn validate(&self) -> Result<(), String> {
        assert_positive_integer("searchMaxResults", self.search_max_results)?;
        assert_positive_integer("searchMaxQueries", self.search_max_queries)?;
        assert_positive_integer("searchSummaryMaxChars", self.search_summary_max_chars)?;
        assert_positive_integer_u64("fetchTimeoutMs", self.fetch_timeout_ms)?;
        assert_positive_integer_u64("searchTimeoutMs", self.search_timeout_ms)?;
        assert_positive_integer("fetchMaxOutputChars", self.fetch_max_output_chars)?;
        Ok(())
    }
}

fn assert_positive_integer(name: &str, value: usize) -> Result<(), String> {
    if value == 0 {
        return Err(format!("tool-web: {name} must be a positive integer"));
    }
    Ok(())
}

fn assert_positive_integer_u64(name: &str, value: u64) -> Result<(), String> {
    if value == 0 {
        return Err(format!("tool-web: {name} must be a positive integer"));
    }
    Ok(())
}

/// Register the web tools with the shipped defaults.
pub fn register_tools(
    registry: &mut ToolRegistry,
    config: FetchConfig,
    search: Option<Box<dyn WebSearchProvider>>,
) -> Result<(), String> {
    let tool_config = ToolWebConfig {
        fetch_timeout_ms: config.timeout_ms,
        fetch_max_output_chars: config.max_chars,
        ..ToolWebConfig::default()
    };
    register_tools_with_config(registry, tool_config, search)
}

/// Register the enabled web tools.
///
/// The fetch tool always gets the anonymous HTTP provider. A search provider is
/// optional: the tool schema follows enablement, not availability, so
/// `web_search` still registers and reports the structured unavailability at
/// execution time when none was supplied.
pub fn register_tools_with_config(
    registry: &mut ToolRegistry,
    tool_config: ToolWebConfig,
    search: Option<Box<dyn WebSearchProvider>>,
) -> Result<(), String> {
    tool_config.validate()?;
    let runtime = WebRuntime::with_config(None, None);
    let limits = HttpFetchLimits {
        timeout_ms: tool_config.fetch_timeout_ms,
        ..HttpFetchLimits::default()
    };
    runtime
        .register_fetch_provider(Arc::new(HttpFetchProvider::new(limits)))
        .map_err(|error| error.to_string())?;
    if let Some(provider) = search {
        let provider: Arc<dyn WebSearchProvider> = Arc::from(provider);
        runtime
            .register_search_provider(provider)
            .map_err(|error| error.to_string())?;
    }
    let runtime = Arc::new(runtime);
    if tool_config.search {
        let search_config = WebSearchToolConfig {
            max_results: tool_config.search_max_results,
            max_queries: tool_config.search_max_queries,
            summary_max_chars: tool_config.search_summary_max_chars,
            llm_provider: None,
        };
        registry
            .register(Arc::new(WebSearchTool::with_runtime(
                Arc::clone(&runtime),
                search_config,
            )))
            .map_err(|error| format!("tool-web: {error}"))?;
    }
    if tool_config.fetch {
        registry
            .register(Arc::new(WebFetchTool::with_runtime(
                runtime,
                tool_config.fetch_max_output_chars,
            )))
            .map_err(|error| format!("tool-web: {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_positive_tool_limits() {
        let cases: [(ToolWebConfig, &str); 5] = [
            (
                ToolWebConfig {
                    search_max_results: 0,
                    ..ToolWebConfig::default()
                },
                "searchMaxResults",
            ),
            (
                ToolWebConfig {
                    search_summary_max_chars: 0,
                    ..ToolWebConfig::default()
                },
                "searchSummaryMaxChars",
            ),
            (
                ToolWebConfig {
                    fetch_timeout_ms: 0,
                    ..ToolWebConfig::default()
                },
                "fetchTimeoutMs",
            ),
            (
                ToolWebConfig {
                    search_timeout_ms: 0,
                    ..ToolWebConfig::default()
                },
                "searchTimeoutMs",
            ),
            (
                ToolWebConfig {
                    fetch_max_output_chars: 0,
                    ..ToolWebConfig::default()
                },
                "fetchMaxOutputChars",
            ),
        ];
        for (config, name) in cases {
            let error = config.validate().expect_err(name);
            assert_eq!(
                error,
                format!("tool-web: {name} must be a positive integer")
            );
        }
        ToolWebConfig::default().validate().expect("defaults");
    }

    #[test]
    fn registers_both_tools_by_default() {
        let mut registry = ToolRegistry::new();
        register_tools(&mut registry, FetchConfig::default(), None).expect("register");
        assert_eq!(registry.names(), vec!["web_fetch", "web_search"]);
        let fetch = registry.get("web_fetch").expect("fetch");
        assert_eq!(
            fetch.description(),
            "Fetch the content of a specific HTTP(S) URL and return it decoded to text."
        );
        let search = registry.get("web_search").expect("search");
        assert_eq!(
            search.description(),
            "Search the web for current information. Returns an optional summary answer and a list of source URLs."
        );
        assert_eq!(
            search.parameters()["properties"]["queries"]["description"],
            "1–10 search queries; their results are merged."
        );
    }

    #[test]
    fn registers_only_enabled_tools() {
        let mut registry = ToolRegistry::new();
        register_tools_with_config(
            &mut registry,
            ToolWebConfig {
                search: true,
                fetch: false,
                ..ToolWebConfig::default()
            },
            None,
        )
        .expect("register");
        assert_eq!(registry.names(), vec!["web_search"]);

        let mut registry = ToolRegistry::new();
        register_tools_with_config(
            &mut registry,
            ToolWebConfig {
                search: false,
                fetch: true,
                ..ToolWebConfig::default()
            },
            None,
        )
        .expect("register");
        assert_eq!(registry.names(), vec!["web_fetch"]);
    }
}
