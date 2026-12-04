//! Skill catalog vocabulary shared by providers and consumers.
//!
//! Ports the types of `packages/skill/skill/src/index.ts`. The oracle's
//! `SkillSource` is an open string union and its `locator`/`metadata` are
//! provider-owned values; here the source is a string and the locator is the
//! closed enum a provider or the runtime can describe without downcasting.

use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::error::{SKILL_INVALID_DEFINITION, SkillError};

/// Standard precedence rank for packaged skill providers and bundled roots.
pub const BUNDLED_SKILL_RANK: i32 = 600;
/// Precedence rank of registry-owned runtime skill contributions.
pub const RUNTIME_SKILL_RANK: i32 = 250;
/// Provider label reserved for registry-owned runtime skills.
pub const RUNTIME_PROVIDER: &str = "runtime";

/// Return whether a string is a valid kebab-case skill name.
#[must_use]
pub fn is_skill_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    name.split('-').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

/// Resolved model and user invocation controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillInvocationPolicy {
    /// Whether model-facing catalogs and loaders include this skill.
    pub model_invocable: bool,
    /// Whether human-facing catalogs and loaders include this skill.
    pub user_invocable: bool,
}

impl SkillInvocationPolicy {
    /// Both surfaces enabled, the default for a registration.
    pub const BOTH: Self = Self {
        model_invocable: true,
        user_invocable: true,
    };
}

impl Default for SkillInvocationPolicy {
    fn default() -> Self {
        Self::BOTH
    }
}

/// Provider-specific base used by loaded skill bodies to resolve resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillResourceBase {
    /// Files under a directory.
    Directory(PathBuf),
    /// Files under a URL.
    Url(String),
    /// A provider-defined opaque base.
    Opaque(String),
}

/// Invocation-neutral skill metadata returned by `SkillRegistry::list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillSummary {
    /// Absolute instruction file path when the provider supplies one.
    pub path: Option<PathBuf>,
    /// Kebab-case identifier used to address the skill.
    pub name: String,
    /// Short routing description.
    pub description: String,
    /// Optional extra routing guidance.
    pub when_to_use: Option<String>,
    /// Resolved invocation controls.
    pub invocation: SkillInvocationPolicy,
    /// Discovery source that produced this winning skill.
    pub source: String,
    /// Provider that owns this skill body.
    pub provider: String,
    /// Provider-specific base for relative resources.
    pub resource_base: Option<SkillResourceBase>,
}

/// Opaque provider-owned handle passed back to a provider's `get`.
#[derive(Clone, Debug, PartialEq)]
pub enum SkillLocator {
    /// A provider-defined string locator.
    Opaque(String),
    /// The definition owned by a runtime registration.
    Runtime(Box<SkillDefinition>),
}

/// Provider catalog entry used by the registry to merge and later load skills.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillCandidate {
    /// Absolute instruction file path when the provider supplies one.
    pub path: Option<PathBuf>,
    /// Kebab-case identifier used to address the skill.
    pub name: String,
    /// Short routing description.
    pub description: String,
    /// Optional extra routing guidance.
    pub when_to_use: Option<String>,
    /// Resolved invocation controls.
    pub invocation: SkillInvocationPolicy,
    /// Discovery source that produced this skill.
    pub source: String,
    /// Provider that owns this skill body.
    pub provider: String,
    /// Provider-specific base for relative resources.
    pub resource_base: Option<SkillResourceBase>,
    /// Lower ranks win duplicate names before registration order.
    pub rank: i32,
    /// Opaque provider-owned handle.
    pub locator: SkillLocator,
    /// Optional provider-specific metadata.
    pub metadata: Option<serde_json::Value>,
}

impl SkillCandidate {
    /// The invocation-neutral summary of this candidate.
    #[must_use]
    pub fn summary(&self) -> SkillSummary {
        SkillSummary {
            path: self.path.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            when_to_use: self.when_to_use.clone(),
            invocation: self.invocation,
            source: self.source.clone(),
            provider: self.provider.clone(),
            resource_base: self.resource_base.clone(),
        }
    }
}

/// Complete parsed skill definition, including the loaded body.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillDefinition {
    /// Absolute instruction file path when the provider supplies one.
    pub path: Option<PathBuf>,
    /// Kebab-case identifier used to address the skill.
    pub name: String,
    /// Short routing description.
    pub description: String,
    /// Optional extra routing guidance.
    pub when_to_use: Option<String>,
    /// Resolved invocation controls.
    pub invocation: SkillInvocationPolicy,
    /// Discovery source that produced this skill.
    pub source: String,
    /// Provider that owns this skill body.
    pub provider: String,
    /// Provider-specific base for relative resources.
    pub resource_base: Option<SkillResourceBase>,
    /// Markdown instruction body.
    pub content: String,
    /// Optional provider-specific metadata.
    pub metadata: Option<serde_json::Value>,
}

impl SkillDefinition {
    /// The invocation-neutral summary of this definition.
    #[must_use]
    pub fn summary(&self) -> SkillSummary {
        SkillSummary {
            path: self.path.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            when_to_use: self.when_to_use.clone(),
            invocation: self.invocation,
            source: self.source.clone(),
            provider: self.provider.clone(),
            resource_base: self.resource_base.clone(),
        }
    }
}

/// Provider candidates plus whether discovery was authoritative.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkillProviderObservation {
    /// Candidates available from the current discovery.
    pub candidates: Vec<SkillCandidate>,
    /// Whether discovery completed and these candidates may be cached.
    pub complete: bool,
}

impl From<Vec<SkillCandidate>> for SkillProviderObservation {
    fn from(candidates: Vec<SkillCandidate>) -> Self {
        Self {
            candidates,
            complete: true,
        }
    }
}

/// Caller context used for cwd-sensitive and abortable provider work.
#[derive(Clone, Debug, Default)]
pub struct SkillLookupOptions {
    /// Workspace selector for the current lookup.
    pub cwd: Option<PathBuf>,
    /// Cancels discovery or loading work.
    pub signal: Option<CancellationToken>,
}

/// A runtime skill contribution accepted by `SkillRegistry::register`.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillRegistration {
    /// Absolute instruction file path when one exists.
    pub path: Option<PathBuf>,
    /// Kebab-case identifier.
    pub name: String,
    /// Short routing description.
    pub description: String,
    /// Optional extra routing guidance.
    pub when_to_use: Option<String>,
    /// Invocation controls; omission enables both surfaces.
    pub invocation: Option<SkillInvocationPolicy>,
    /// Discovery source.
    pub source: String,
    /// Provider label; omission uses the registry-owned runtime provider.
    pub provider: Option<String>,
    /// Base for relative resources.
    pub resource_base: Option<SkillResourceBase>,
    /// Markdown body.
    pub content: String,
    /// Optional provider-specific metadata.
    pub metadata: Option<serde_json::Value>,
}

impl SkillRegistration {
    /// Build the runtime definition, filling the oracle's defaults.
    #[must_use]
    pub fn definition(&self) -> SkillDefinition {
        SkillDefinition {
            path: self.path.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            when_to_use: self.when_to_use.clone(),
            invocation: self.invocation.unwrap_or(SkillInvocationPolicy::BOTH),
            source: self.source.clone(),
            provider: self
                .provider
                .clone()
                .unwrap_or_else(|| RUNTIME_PROVIDER.to_owned()),
            resource_base: self.resource_base.clone(),
            content: self.content.clone(),
            metadata: self.metadata.clone(),
        }
    }
}

/// The runtime candidate that exposes a definition through the catalog.
#[must_use]
pub fn runtime_candidate(definition: &SkillDefinition) -> SkillCandidate {
    SkillCandidate {
        path: definition.path.clone(),
        name: definition.name.clone(),
        description: definition.description.clone(),
        when_to_use: definition.when_to_use.clone(),
        invocation: definition.invocation,
        source: definition.source.clone(),
        provider: definition.provider.clone(),
        resource_base: definition.resource_base.clone(),
        rank: RUNTIME_SKILL_RANK,
        locator: SkillLocator::Runtime(Box::new(definition.clone())),
        metadata: definition.metadata.clone(),
    }
}

/// Validate a provider candidate before it enters the catalog.
///
/// # Errors
///
/// A name outside the skill-name grammar, an empty description, or a candidate
/// whose provider label differs from the provider that listed it.
pub fn validate_candidate(
    candidate: &SkillCandidate,
    provider_name: &str,
) -> Result<(), SkillError> {
    if !is_skill_name(&candidate.name) {
        return Err(SkillError::invalid(format!(
            "skill provider \"{provider_name}\" returned invalid skill name \"{}\"",
            candidate.name
        )));
    }
    if candidate.description.is_empty() {
        return Err(SkillError::invalid(format!(
            "skill provider \"{provider_name}\" returned skill \"{}\" without a description",
            candidate.name
        )));
    }
    if candidate.provider != provider_name {
        return Err(SkillError::invalid(format!(
            "skill provider \"{provider_name}\" returned skill \"{}\" for provider \"{}\"",
            candidate.name, candidate.provider
        )));
    }
    Ok(())
}

/// Validate a loaded definition before it reaches a consumer.
///
/// # Errors
///
/// A name outside the skill-name grammar or an empty description.
pub fn validate_definition(definition: &SkillDefinition) -> Result<(), SkillError> {
    if !is_skill_name(&definition.name) {
        return Err(SkillError::invalid(format!(
            "loaded skill has invalid name \"{}\"",
            definition.name
        )));
    }
    if definition.description.is_empty() {
        return Err(SkillError::invalid(format!(
            "loaded skill \"{}\" requires a description",
            definition.name
        )));
    }
    Ok(())
}

/// Validate a runtime registration.
///
/// # Errors
///
/// A name outside the skill-name grammar or an empty description.
pub fn validate_registration(registration: &SkillRegistration) -> Result<(), SkillError> {
    if !is_skill_name(&registration.name) {
        return Err(SkillError::new(
            SKILL_INVALID_DEFINITION,
            format!("invalid skill name \"{}\"", registration.name),
        ));
    }
    if registration.description.is_empty() {
        return Err(SkillError::new(
            SKILL_INVALID_DEFINITION,
            format!("skill \"{}\" requires a description", registration.name),
        ));
    }
    Ok(())
}
