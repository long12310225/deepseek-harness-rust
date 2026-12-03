//! Saved speech-provider/language selection and explicit routing.
//!
//! Ports the pure selection rules of
//! `packages/experimental/speech-to-text/src/index.ts`.

use serde::Serialize;

/// Preference value that follows the automatic order; no provider may use it.
pub const AUTO: &str = "auto";

/// Phases in which a recording starts without preparation.
const RECORDABLE: [&str; 3] = ["ready", "standby", "waking"];

/// Phases that refuse recordings until the user acts or the failure is resolved.
const REFUSING: [&str; 2] = ["unavailable", "failed"];

/// One registered provider's observable facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderInfo {
    /// Provider identity.
    pub id: String,
    /// Language hints the provider lists.
    pub languages: Vec<String>,
    /// Preparation phase.
    pub phase: String,
}

/// The saved selection preferences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionConfig {
    /// Explicit provider id, or [`AUTO`].
    pub default_provider: String,
    /// Providers considered by automatic selection, in preference order.
    pub auto_order: Vec<String>,
    /// Saved language hint.
    pub language: String,
}

/// How the provider was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SelectionMode {
    /// A saved explicit provider.
    Explicit,
    /// The first admitted automatic candidate.
    Auto,
}

/// The current provider and language choice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechSelection {
    /// Explicit or automatic.
    pub mode: SelectionMode,
    /// Chosen provider identity.
    pub provider_id: String,
    /// Saved language, or `auto`.
    pub language: String,
}

/// A selection-refusal.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SelectionError(pub String);

/// The provider and language one request resolves to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedSpec {
    /// Pinned provider identity.
    pub provider_id: String,
    /// Hint the provider receives (`auto` when it lists no requested language).
    pub language: String,
}

/// Validate the construction-time selection preferences.
///
/// # Errors
///
/// A reserved or empty automatic order, or `auto` with no candidates.
pub fn validate_selection_config(config: &SelectionConfig) -> Result<(), SelectionError> {
    if config.auto_order.iter().any(|id| id == AUTO) {
        return Err(SelectionError(
            "Speech autoOrder lists provider ids; `auto` is reserved".to_owned(),
        ));
    }
    if config.auto_order.iter().any(String::is_empty) {
        return Err(SelectionError(
            "Speech autoOrder lists provider ids; an id must not be empty".to_owned(),
        ));
    }
    if config.default_provider == AUTO && config.auto_order.is_empty() {
        return Err(SelectionError(
            "Automatic speech provider selection requires a non-empty autoOrder".to_owned(),
        ));
    }
    Ok(())
}

/// The saved language hint, or `auto` when no registered provider lists it.
#[must_use]
pub fn saved_language(providers: &[ProviderInfo], language: &str) -> String {
    if providers
        .iter()
        .any(|provider| provider.languages.iter().any(|hint| hint == language))
    {
        language.to_owned()
    } else {
        AUTO.to_owned()
    }
}

/// Apply the saved preference to the registered providers.
///
/// An explicit id is kept even while unregistered. `auto` takes the first
/// `auto_order` provider that records without preparation, else the first one
/// that is neither unavailable nor failed, else the first registered one so its
/// state explains the refusal.
///
/// # Errors
///
/// `auto` with an empty candidate order.
pub fn selection(
    providers: &[ProviderInfo],
    config: &SelectionConfig,
) -> Result<SpeechSelection, SelectionError> {
    let language = saved_language(providers, &config.language);
    if config.default_provider != AUTO {
        return Ok(SpeechSelection {
            mode: SelectionMode::Explicit,
            provider_id: config.default_provider.clone(),
            language,
        });
    }
    let registered: Vec<&ProviderInfo> = config
        .auto_order
        .iter()
        .filter_map(|id| providers.iter().find(|provider| &provider.id == id))
        .collect();
    let chosen = registered
        .iter()
        .find(|provider| RECORDABLE.contains(&provider.phase.as_str()))
        .or_else(|| {
            registered
                .iter()
                .find(|provider| !REFUSING.contains(&provider.phase.as_str()))
        })
        .or_else(|| registered.first())
        .copied();
    let Some(chosen) = chosen else {
        let Some(first) = config.auto_order.first() else {
            return Err(SelectionError(
                "Automatic speech provider selection requires a non-empty autoOrder".to_owned(),
            ));
        };
        return Ok(SpeechSelection {
            mode: SelectionMode::Auto,
            provider_id: first.clone(),
            language,
        });
    };
    Ok(SpeechSelection {
        mode: SelectionMode::Auto,
        provider_id: chosen.id.clone(),
        language,
    })
}

/// The first registered provider that lists a language.
fn known_language(providers: &[ProviderInfo], language: &str) -> Result<String, SelectionError> {
    if providers
        .iter()
        .any(|provider| provider.languages.iter().any(|hint| hint == language))
    {
        Ok(language.to_owned())
    } else {
        Err(SelectionError(format!(
            "No registered speech provider supports language: {language}"
        )))
    }
}

/// Resolve a request's provider and language.
///
/// # Errors
///
/// An unavailable provider, an unsupported requested language, or `auto` with
/// no candidate order.
pub fn resolve(
    providers: &[ProviderInfo],
    config: &SelectionConfig,
    requested_provider: Option<&str>,
    requested_language: Option<&str>,
) -> Result<ResolvedSpec, SelectionError> {
    if requested_provider.is_none()
        && config.default_provider == AUTO
        && config.auto_order.is_empty()
    {
        return Err(SelectionError(
            "Automatic speech provider selection requires a non-empty autoOrder".to_owned(),
        ));
    }
    let provider_id = match requested_provider {
        Some(id) => id.to_owned(),
        None => selection(providers, config)?.provider_id,
    };
    let Some(provider) = providers.iter().find(|provider| provider.id == provider_id) else {
        return Err(SelectionError(format!(
            "Speech provider is unavailable: {provider_id}"
        )));
    };
    let language = match requested_language {
        Some(language) => known_language(providers, language)?,
        None => saved_language(providers, &config.language),
    };
    Ok(ResolvedSpec {
        provider_id: provider.id.clone(),
        language: if provider.languages.iter().any(|hint| hint == &language) {
            language
        } else {
            AUTO.to_owned()
        },
    })
}
