//! The first-run onboarding gate: provider readiness, the API-key step, and the
//! host-side "API key required" refusal.
//!
//! Ported from the pinned oracle's `@deepseek-ai/dsh-client-ui-settings-models`
//! browser half (`src/client/store.ts` — `joinProviderDirectory`,
//! `providerUsable`, `onboardingReadiness`; `src/client/index.ts` — which Remote
//! namespaces the step joins; `src/onboarding-copy.ts` — the welcome-notice
//! scope) and from `@deepseek-ai/dsh-llm-deepseek-api-key` (`missingCredential`).
//!
//! ## Which RPCs the first-run UI calls
//!
//! The Models page and the onboarding step both read one join, so the step adds
//! no RPC of its own:
//!
//! 1. `settings/describe` — the shared settings mirror, whose `writable` and
//!    per-namespace views (notably `llm-deepseek`) drive the page;
//! 2. `llm/listProviders` and `llm/listConfigurableProviders` — the registered
//!    routes and the declared configurable directory;
//! 3. `credentials/describe` — presence for every reference the rows name (the
//!    page derives `<PROVIDER>_API_KEY` when the profile names none);
//! 4. on submit, `credentials/set` (or `credentials/unset`) and, for a card,
//!    `settings/mutate`.
//!
//! Namespaces 1 and 3 are served by this crate ([`crate::settings_view`] and
//! [`crate::credentials`]). Namespace 2 belongs to the model-catalog unit
//! (W8.4) and is not exported here yet; until it is, the gate reports
//! `loading`/`unavailable` rather than claiming a provider is ready.
//!
//! ## The state machine
//!
//! `onboardingReadiness` is the step's whole state machine, derived from that
//! one join: wait for the first join, stop as soon as ANY provider can serve
//! requests, and otherwise offer the official DeepSeek key field only when that
//! route is active, its credential is readable and writable, and the settings
//! document accepts writes. Every other outcome is an explicit `unavailable`
//! reason — the step never blocks the product.
//!
//! The gate is not enforced by refusing prompts: the oracle records the turn and
//! the provider reports [`missing_credential`] (`MISSING_CREDENTIAL`) at request
//! time. That refusal is the "API key required" boundary this module pins.

use crate::rpc::RpcFailure;
use dsh_credentials::CredentialInfo;
use serde_json::{Value, json};

/// Durable settings namespace holding product-wide GUI onboarding facts.
pub const WELCOME_NOTICE_SETTINGS_NAMESPACE: &str = "ui-settings-general";

/// Field storing the last welcome notice version the user acknowledged.
pub const WELCOME_NOTICE_ACK_FIELD: &str = "welcomeNoticeVersion";

/// The welcome notice version users must acknowledge; compare for exact equality.
pub const WELCOME_NOTICE_VERSION: &str = "2026-09-28.1";

/// Provider id of the official DeepSeek route the key step can configure.
pub const DEEPSEEK_OFFICIAL_PROVIDER: &str = "deepseek-official";

/// Settings namespace of the official DeepSeek route.
pub const DEEPSEEK_SETTINGS_NS: &str = "llm-deepseek";

/// Settings namespace of the pi-ai adapter, whose `providers` dict holds the
/// routes the page adds itself.
pub const PI_AI_ADAPTER_NS: &str = "llm-pi-ai";

/// Provider id of the account route, which authenticates by account rather than
/// by a stored reference.
pub const DEEPSEEK_ACCOUNT_PROVIDER: &str = "deepseek-account";

/// Reference the official route resolves by default (`apiKeyEnv` schema default).
pub const DEFAULT_DEEPSEEK_REFERENCE: &str = "DEEPSEEK_API_KEY";

/// Failure code the official route reports when no key is configured.
pub const MISSING_CREDENTIAL_CODE: &str = "MISSING_CREDENTIAL";

/// The conventional credential reference for one provider route.
///
/// The page never asks for an environment-variable name: a typed key stores
/// under this derived reference, and the profile records it as `apiKeyEnv`.
#[must_use]
pub fn derive_key_ref(provider: &str) -> String {
    let mut reference = String::new();
    for character in provider.chars() {
        if character.is_ascii_alphanumeric() {
            reference.push(character.to_ascii_uppercase());
        } else {
            reference.push('_');
        }
    }
    format!("{reference}_API_KEY")
}

/// The official route's "no API key" refusal, worded verbatim.
///
/// The oracle raises this as an `LlmError` with code `MISSING_CREDENTIAL` when a
/// model request resolves no key for the route's reference: the turn is already
/// recorded, so this is the request-time gate, not a prompt-time refusal.
#[must_use]
pub fn missing_credential(reference: &str) -> RpcFailure {
    RpcFailure::new(
        MISSING_CREDENTIAL_CODE,
        format!(
            "llm-deepseek: no API key for provider route \"{DEEPSEEK_OFFICIAL_PROVIDER}\"; store {reference} through the credentials service (the web Models page writes it), or export {reference} in the launching environment"
        ),
        json!({}),
    )
}

/// One declared configurable provider, as the provider directory lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigurableProvider {
    /// Provider route id.
    pub provider: String,
    /// Human display name.
    pub display_name: String,
    /// Settings namespace holding the route's profile.
    pub settings_ns: String,
    /// Path from the namespace root to the profile; empty for a whole-namespace row.
    pub settings_path: Vec<String>,
}

/// One registered provider route, as the LLM registry reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredProvider {
    /// Provider route id.
    pub id: String,
    /// Human display name.
    pub name: String,
}

/// One provider row after joining the declared directory with live routes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderDirectoryEntry {
    /// Provider route id.
    pub provider: String,
    /// Human display name.
    pub display_name: String,
    /// Settings namespace holding the route's profile.
    pub settings_ns: String,
    /// Path from the namespace root to the profile.
    pub settings_path: Vec<String>,
    /// Whether the route is registered with the adapter registry.
    pub active: bool,
}

/// Join declared configurable providers with the currently registered routes.
///
/// Account and official routes come first, then every other route in its
/// original order — the order the page renders and the onboarding step scans.
#[must_use]
pub fn join_provider_directory(
    registered: &[RegisteredProvider],
    directory: &[ConfigurableProvider],
) -> Vec<ProviderDirectoryEntry> {
    let active: Vec<&str> = registered.iter().map(|entry| entry.id.as_str()).collect();
    let mut rows: Vec<ProviderDirectoryEntry> = directory
        .iter()
        .map(|entry| ProviderDirectoryEntry {
            provider: entry.provider.clone(),
            display_name: entry.display_name.clone(),
            settings_ns: entry.settings_ns.clone(),
            settings_path: entry.settings_path.clone(),
            active: active.contains(&entry.provider.as_str()),
        })
        .collect();
    for entry in registered {
        if directory
            .iter()
            .any(|declared| declared.provider == entry.id)
        {
            continue;
        }
        rows.push(ProviderDirectoryEntry {
            provider: entry.id.clone(),
            display_name: entry.name.clone(),
            settings_ns: String::new(),
            settings_path: Vec::new(),
            active: true,
        });
    }
    rows.sort_by_key(|row| provider_rank(&row.provider));
    rows
}

fn provider_rank(provider: &str) -> u8 {
    match provider {
        DEEPSEEK_ACCOUNT_PROVIDER => 0,
        DEEPSEEK_OFFICIAL_PROVIDER => 1,
        _ => 2,
    }
}

/// One provider row the readiness projection reads.
///
/// The page renders more fields (`configured`, `removable`, `adapterNs`,
/// `derivedCredential`, `credentialChecks`), but every one of them needs the
/// client's schema operations to derive; the gate itself reads only these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderRow {
    /// The joined directory entry.
    pub entry: ProviderDirectoryEntry,
    /// The credential reference the resolved profile names (`apiKeyEnv`), when
    /// it names one. A row naming none authenticates through the provider's own
    /// path and owes this page no key.
    pub api_key_env: Option<String>,
    /// Credential state for [`ProviderRow::api_key_env`], once described.
    pub credential: Option<CredentialInfo>,
    /// Whether the account route can serve requests right now.
    pub account_available: bool,
}

/// Status of the shared Models join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelsStatus {
    /// No load has run yet.
    Idle,
    /// A load is in flight.
    Loading,
    /// The last load published a join.
    Ready,
    /// The last load failed.
    Error,
}

/// The shared Models join the onboarding step derives readiness from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelsJoin {
    /// Load status.
    pub status: ModelsStatus,
    /// Whole-load failure text.
    pub error: Option<String>,
    /// Credential-enrichment failure text.
    pub credential_error: Option<String>,
    /// Whether the settings provider accepts writes.
    pub writable: bool,
    /// Every joined provider row.
    pub rows: Vec<ProviderRow>,
}

impl Default for ModelsJoin {
    fn default() -> Self {
        Self {
            status: ModelsStatus::Idle,
            error: None,
            credential_error: None,
            writable: false,
            rows: Vec::new(),
        }
    }
}

/// Whether a joined row can serve model requests as it stands.
///
/// A route must be registered, and whatever credential its resolved profile
/// names must be stored. A profile naming no reference authenticates through the
/// provider's own path, as does a live route with no settings address at all, so
/// neither owes this page a key.
#[must_use]
pub fn provider_usable(row: &ProviderRow) -> bool {
    if !row.entry.active {
        return false;
    }
    if row.entry.provider == DEEPSEEK_ACCOUNT_PROVIDER {
        return row.account_available;
    }
    if row.api_key_env.is_none() {
        return true;
    }
    match &row.credential {
        Some(credential) => credential.configured,
        None => false,
    }
}

/// Why the onboarding step cannot help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingUnavailable {
    /// The whole load failed.
    LoadFailed,
    /// The official route is declared but not registered.
    ProviderInactive,
    /// Credential state could not be read.
    CredentialsUnavailable,
    /// The settings document is read-only.
    SettingsReadOnly,
    /// The credential store is read-only.
    CredentialReadOnly,
}

impl OnboardingUnavailable {
    /// The wire reason tag.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LoadFailed => "load-failed",
            Self::ProviderInactive => "provider-inactive",
            Self::CredentialsUnavailable => "credentials-unavailable",
            Self::SettingsReadOnly => "settings-read-only",
            Self::CredentialReadOnly => "credential-read-only",
        }
    }
}

/// First-run onboarding readiness derived only from the shared Models join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingReadiness {
    /// The first join has not arrived.
    Loading,
    /// No official configurable-provider declaration exists, so Models cannot repair it.
    AdapterAbsent,
    /// Some provider can already serve requests; the step ends.
    ProviderReady,
    /// No provider can serve requests and the official key field can fix that.
    CredentialMissing,
    /// The step cannot help; render a diagnostic instead.
    Unavailable(OnboardingUnavailable),
}

impl OnboardingReadiness {
    /// The wire value the step switches on.
    #[must_use]
    pub fn to_wire(self) -> Value {
        match self {
            Self::Loading => json!({ "kind": "loading" }),
            Self::AdapterAbsent => json!({ "kind": "adapter-absent" }),
            Self::ProviderReady => json!({ "kind": "provider-ready" }),
            Self::CredentialMissing => json!({ "kind": "credential-missing" }),
            Self::Unavailable(reason) => {
                json!({ "kind": "unavailable", "reason": reason.as_str() })
            }
        }
    }
}

/// Project first-run readiness from the provider/settings/credential join.
///
/// The step exists so the user leaves with a model to talk to, so any usable
/// provider ends it; only when none exists does the official DeepSeek route —
/// the one route the prompt can offer a key field for — decide whether prompting
/// can help.
#[must_use]
pub fn onboarding_readiness(state: &ModelsJoin) -> OnboardingReadiness {
    if matches!(state.status, ModelsStatus::Idle | ModelsStatus::Loading) && state.rows.is_empty() {
        return OnboardingReadiness::Loading;
    }
    if state.status == ModelsStatus::Error {
        return OnboardingReadiness::Unavailable(OnboardingUnavailable::LoadFailed);
    }
    if state.rows.iter().any(provider_usable) {
        return OnboardingReadiness::ProviderReady;
    }
    let row = state.rows.iter().find(|candidate| {
        candidate.entry.provider == DEEPSEEK_OFFICIAL_PROVIDER
            && candidate.entry.settings_ns == DEEPSEEK_SETTINGS_NS
            && candidate.entry.settings_path.is_empty()
    });
    let Some(row) = row else {
        return OnboardingReadiness::AdapterAbsent;
    };
    if !row.entry.active {
        return OnboardingReadiness::Unavailable(OnboardingUnavailable::ProviderInactive);
    }
    // Past the usable gate an active route names a reference it has no stored
    // credential for, so the remaining questions are all about that credential.
    let Some(credential) = &row.credential else {
        return OnboardingReadiness::Unavailable(OnboardingUnavailable::CredentialsUnavailable);
    };
    if state.credential_error.is_some() {
        return OnboardingReadiness::Unavailable(OnboardingUnavailable::CredentialsUnavailable);
    }
    if !state.writable {
        return OnboardingReadiness::Unavailable(OnboardingUnavailable::SettingsReadOnly);
    }
    if !credential.writable {
        return OnboardingReadiness::Unavailable(OnboardingUnavailable::CredentialReadOnly);
    }
    OnboardingReadiness::CredentialMissing
}

/// Whether the welcome notice still owes the user a dialog.
///
/// The acknowledgement is the section's [`WELCOME_NOTICE_ACK_FIELD`] compared for
/// exact equality against [`WELCOME_NOTICE_VERSION`]; a malformed durable value
/// reads as an empty section, so the notice shows rather than staying silent.
#[must_use]
pub fn welcome_notice_pending(section: &Value) -> bool {
    section
        .as_object()
        .and_then(|section| section.get(WELCOME_NOTICE_ACK_FIELD))
        .and_then(Value::as_str)
        != Some(WELCOME_NOTICE_VERSION)
}

/// The settings path op that persists the welcome acknowledgement.
#[must_use]
pub fn welcome_notice_acknowledgement() -> dsh_settings::SettingsPathOp {
    dsh_settings::SettingsPathOp::set([WELCOME_NOTICE_ACK_FIELD], json!(WELCOME_NOTICE_VERSION))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_credentials::CredentialInfo;

    fn missing_credential_info() -> CredentialInfo {
        CredentialInfo::unconfigured(true)
    }

    fn row() -> ProviderRow {
        ProviderRow {
            entry: ProviderDirectoryEntry {
                provider: DEEPSEEK_OFFICIAL_PROVIDER.to_owned(),
                display_name: "DeepSeek".to_owned(),
                settings_ns: DEEPSEEK_SETTINGS_NS.to_owned(),
                settings_path: Vec::new(),
                active: true,
            },
            api_key_env: Some(DEFAULT_DEEPSEEK_REFERENCE.to_owned()),
            credential: Some(missing_credential_info()),
            account_available: false,
        }
    }

    fn other_row() -> ProviderRow {
        ProviderRow {
            entry: ProviderDirectoryEntry {
                provider: "hfai".to_owned(),
                display_name: "HFAI".to_owned(),
                settings_ns: PI_AI_ADAPTER_NS.to_owned(),
                settings_path: vec!["providers".to_owned(), "hfai".to_owned()],
                active: true,
            },
            api_key_env: Some("HFAI_API_KEY".to_owned()),
            credential: Some(CredentialInfo::configured("file", None)),
            account_available: false,
        }
    }

    fn state(rows: Vec<ProviderRow>) -> ModelsJoin {
        ModelsJoin {
            status: ModelsStatus::Ready,
            writable: true,
            rows,
            ..ModelsJoin::default()
        }
    }

    #[test]
    fn derives_the_conventional_credential_reference() {
        assert_eq!(
            derive_key_ref("deepseek-official"),
            "DEEPSEEK_OFFICIAL_API_KEY"
        );
        assert_eq!(derive_key_ref("minimax-cn"), "MINIMAX_CN_API_KEY");
        assert_eq!(derive_key_ref("hfai"), "HFAI_API_KEY");
    }

    #[test]
    fn joins_the_directory_in_account_official_then_registration_order() {
        let joined = join_provider_directory(
            &[
                RegisteredProvider {
                    id: "deepseek-account".to_owned(),
                    name: "Account".to_owned(),
                },
                RegisteredProvider {
                    id: "zzz".to_owned(),
                    name: "Z".to_owned(),
                },
            ],
            &[
                ConfigurableProvider {
                    provider: "custom".to_owned(),
                    display_name: "Custom".to_owned(),
                    settings_ns: "llm-pi-ai".to_owned(),
                    settings_path: vec!["providers".to_owned(), "custom".to_owned()],
                },
                ConfigurableProvider {
                    provider: DEEPSEEK_OFFICIAL_PROVIDER.to_owned(),
                    display_name: "DeepSeek API".to_owned(),
                    settings_ns: DEEPSEEK_SETTINGS_NS.to_owned(),
                    settings_path: Vec::new(),
                },
            ],
        );
        let order: Vec<&str> = joined.iter().map(|row| row.provider.as_str()).collect();
        assert_eq!(
            order,
            ["deepseek-account", "deepseek-official", "custom", "zzz"]
        );
        assert!(!joined[1].active);
        assert_eq!(joined[3].settings_ns, "");
        assert!(joined[3].active);
    }

    #[test]
    fn provider_usability_requires_a_live_route_and_its_named_credential() {
        assert!(provider_usable(&other_row()));
        let mut inactive = other_row();
        inactive.entry.active = false;
        assert!(!provider_usable(&inactive));
        let mut missing = other_row();
        missing.credential = Some(missing_credential_info());
        assert!(!provider_usable(&missing));
        let mut unnamed = other_row();
        unnamed.credential = None;
        assert!(!provider_usable(&unnamed));
        // A reference-free registered route authenticates natively.
        let mut native = other_row();
        native.api_key_env = None;
        native.credential = None;
        assert!(provider_usable(&native));
    }

    #[test]
    fn waits_for_the_first_join_and_skips_when_the_adapter_is_absent() {
        assert_eq!(
            onboarding_readiness(&ModelsJoin::default()),
            OnboardingReadiness::Loading
        );
        let loading = ModelsJoin {
            status: ModelsStatus::Loading,
            ..ModelsJoin::default()
        };
        assert_eq!(onboarding_readiness(&loading), OnboardingReadiness::Loading);
        assert_eq!(
            onboarding_readiness(&state(Vec::new())),
            OnboardingReadiness::AdapterAbsent
        );
        let mut undeclared = row();
        undeclared.entry.settings_ns = String::new();
        assert_eq!(
            onboarding_readiness(&state(vec![undeclared])),
            OnboardingReadiness::AdapterAbsent
        );
    }

    #[test]
    fn reports_a_missing_writable_effective_credential() {
        assert_eq!(
            onboarding_readiness(&state(vec![row()])).to_wire(),
            json!({ "kind": "credential-missing" })
        );
    }

    #[test]
    fn ends_once_any_other_registered_provider_can_serve_requests() {
        assert_eq!(
            onboarding_readiness(&state(vec![row(), other_row()])),
            OnboardingReadiness::ProviderReady
        );
        let mut unreachable = other_row();
        unreachable.credential = Some(missing_credential_info());
        assert_eq!(
            onboarding_readiness(&state(vec![row(), unreachable])),
            OnboardingReadiness::CredentialMissing
        );
        // A stored file or environment credential opens the gate without prompting.
        let mut stored = row();
        stored.credential = Some(CredentialInfo::configured("file", None));
        assert_eq!(
            onboarding_readiness(&state(vec![stored])),
            OnboardingReadiness::ProviderReady
        );
        let mut ambient = row();
        ambient.credential = Some(CredentialInfo {
            configured: true,
            source: Some("env".to_owned()),
            writable: false,
            masked: None,
        });
        assert_eq!(
            onboarding_readiness(&state(vec![ambient])),
            OnboardingReadiness::ProviderReady
        );
    }

    #[test]
    fn turns_missing_capabilities_into_diagnostics_that_never_block() {
        let failed = ModelsJoin {
            status: ModelsStatus::Error,
            error: Some("settings down".to_owned()),
            ..ModelsJoin::default()
        };
        assert_eq!(
            onboarding_readiness(&failed).to_wire(),
            json!({ "kind": "unavailable", "reason": "load-failed" })
        );
        let mut inactive = row();
        inactive.entry.active = false;
        assert_eq!(
            onboarding_readiness(&state(vec![inactive])).to_wire(),
            json!({ "kind": "unavailable", "reason": "provider-inactive" })
        );
        let unreadable = ModelsJoin {
            credential_error: Some("credentials service is absent".to_owned()),
            ..state(vec![row()])
        };
        assert_eq!(
            onboarding_readiness(&unreadable).to_wire(),
            json!({ "kind": "unavailable", "reason": "credentials-unavailable" })
        );
        let mut unknown = row();
        unknown.credential = None;
        assert_eq!(
            onboarding_readiness(&state(vec![unknown])).to_wire(),
            json!({ "kind": "unavailable", "reason": "credentials-unavailable" })
        );
        let mut read_only = row();
        read_only.credential = Some(CredentialInfo::unconfigured(false));
        assert_eq!(
            onboarding_readiness(&state(vec![read_only])).to_wire(),
            json!({ "kind": "unavailable", "reason": "credential-read-only" })
        );
        let settings_read_only = ModelsJoin {
            writable: false,
            ..state(vec![row()])
        };
        assert_eq!(
            onboarding_readiness(&settings_read_only).to_wire(),
            json!({ "kind": "unavailable", "reason": "settings-read-only" })
        );
    }

    #[test]
    fn the_api_key_gate_is_the_providers_request_time_refusal() {
        let failure = missing_credential(DEFAULT_DEEPSEEK_REFERENCE);
        assert_eq!(failure.code, MISSING_CREDENTIAL_CODE);
        assert_eq!(
            failure.message,
            "llm-deepseek: no API key for provider route \"deepseek-official\"; store DEEPSEEK_API_KEY through the credentials service (the web Models page writes it), or export DEEPSEEK_API_KEY in the launching environment"
        );
        let custom = missing_credential("CUSTOM_REF");
        assert!(
            custom
                .message
                .contains("store CUSTOM_REF through the credentials service")
        );
    }

    #[test]
    fn the_welcome_notice_compares_its_version_exactly() {
        assert!(welcome_notice_pending(&json!({})));
        assert!(welcome_notice_pending(
            &json!({ "welcomeNoticeVersion": "old" })
        ));
        assert!(welcome_notice_pending(&json!("not an object")));
        assert!(!welcome_notice_pending(
            &json!({ "welcomeNoticeVersion": WELCOME_NOTICE_VERSION })
        ));
        assert_eq!(
            welcome_notice_acknowledgement(),
            dsh_settings::SettingsPathOp::set(
                [WELCOME_NOTICE_ACK_FIELD],
                json!(WELCOME_NOTICE_VERSION)
            )
        );
    }
}
