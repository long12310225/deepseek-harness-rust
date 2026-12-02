//! Load-time validation and routed-model policy resolution.

use crate::error::CompactionError;
use serde_json::{Map, Value};

/// Default request-pressure fraction for every routed model.
pub const DEFAULT_THRESHOLD_RATIO: f64 = 0.8;

/// Default verbatim-tail fraction for every routed model.
pub const DEFAULT_RETAIN_RATIO: f64 = 0.16;

/// Default pressure headroom beyond the routed output reservation.
pub const DEFAULT_HEADROOM_TOKENS: u64 = 65_536;

/// Default extra attempts after the first compaction.
pub const DEFAULT_COMPACTION_RETRIES: u32 = 1;

/// Default retries after a canonical context overflow.
pub const DEFAULT_MAX_OVERFLOW_RETRIES: u32 = 1;

/// Policy fields shared by the default policy and exact model overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompactionPolicyConfig {
    /// Window fraction for pressure.
    pub threshold_ratio: Option<f64>,
    /// Additional pressure headroom beyond the routed output reservation.
    pub headroom_tokens: Option<u64>,
    /// Recent context retained as a fraction of the message budget.
    pub retain_ratio: Option<f64>,
    /// Absolute recent-context budget; mutually exclusive with `retain_ratio`.
    pub retain_tokens: Option<u64>,
    /// Summary provider; set together with `summarization_model`.
    pub summarization_provider: Option<String>,
    /// Summary model; set together with `summarization_provider`.
    pub summarization_model: Option<String>,
    /// Provider generation cap for summarization.
    pub max_tokens: Option<u64>,
    /// Extra attempts after the first compaction.
    pub compaction_retries: Option<u32>,
    /// Maximum retries after canonical context overflow.
    pub max_overflow_retries: Option<u32>,
}

/// Exact provider/model override merged over the default compaction policy.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelCompactPolicyConfig {
    /// Registered provider route to match.
    pub provider: String,
    /// Exact routed model id to match within `provider`.
    pub model: String,
    /// Partial policy fields overriding the service defaults.
    pub policy: CompactionPolicyConfig,
}

/// Basic compaction configuration with an optional exact-target policy table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BasicCompactionConfig {
    /// Service-wide policy fields.
    pub policy: CompactionPolicyConfig,
    /// Exact provider/model overrides; duplicate targets fail resolution.
    pub model_policies: Vec<ModelCompactPolicyConfig>,
    /// Enable automatic triggers; defaults to `true`.
    pub auto: Option<bool>,
}

/// Exactly one validated retention form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResolvedRetention {
    /// Recent-context budget as a fraction of the message budget.
    Ratio(f64),
    /// Absolute recent-context budget.
    Tokens(u64),
}

impl ResolvedRetention {
    /// Fraction form, when this retention is ratio-based.
    #[must_use]
    pub fn ratio(self) -> Option<f64> {
        match self {
            Self::Ratio(ratio) => Some(ratio),
            Self::Tokens(_) => None,
        }
    }
}

/// Validated immutable configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedConfig {
    /// Pressure fraction.
    pub threshold_ratio: f64,
    /// Pressure headroom.
    pub headroom_tokens: u64,
    /// Retention form.
    pub retention: ResolvedRetention,
    /// Configured summary provider (`''` inherits the conversation route).
    pub summarization_provider: String,
    /// Configured summary model (`''` inherits the conversation route).
    pub summarization_model: String,
    /// Summary generation cap.
    pub max_tokens: u64,
    /// Extra compaction attempts.
    pub compaction_retries: u32,
    /// Context-overflow recovery retries.
    pub max_overflow_retries: u32,
    /// Validated exact-target overrides.
    pub model_policies: Vec<ModelCompactPolicyConfig>,
    /// Whether automatic triggers are installed.
    pub auto: bool,
}

/// Fully merged policy for one routed conversation target, before capacity scaling.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedTargetPolicy {
    /// Exact provider/model route.
    pub provider: String,
    /// Exact model id.
    pub model: String,
    /// Pressure fraction.
    pub threshold_ratio: f64,
    /// Pressure headroom.
    pub headroom_tokens: u64,
    /// Retention form.
    pub retention: ResolvedRetention,
    /// Summary provider, empty to inherit.
    pub summarization_provider: String,
    /// Summary model, empty to inherit.
    pub summarization_model: String,
    /// Summary generation cap.
    pub max_tokens: u64,
    /// Extra compaction attempts.
    pub compaction_retries: u32,
    /// Context-overflow recovery retries.
    pub max_overflow_retries: u32,
}

/// One routed model's concrete pressure and retention budget.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedCompactSpec {
    /// Exact routed provider/model.
    pub provider: String,
    /// Exact routed model id.
    pub model: String,
    /// Adapter-declared full window.
    pub context_window: u64,
    /// Pressure fraction that produced the threshold.
    pub threshold_ratio: f64,
    /// Pressure threshold in tokens.
    pub threshold_tokens: u64,
    /// Recent tail retained verbatim.
    pub retain_tokens: u64,
    /// Summary provider, empty to inherit.
    pub summarization_provider: String,
    /// Summary model, empty to inherit.
    pub summarization_model: String,
    /// Summary generation cap.
    pub max_tokens: u64,
    /// Extra compaction attempts.
    pub compaction_retries: u32,
    /// Context-overflow recovery retries.
    pub max_overflow_retries: u32,
}

/// Resolve and validate service defaults plus exact-target partial overrides.
pub fn resolve_config(config: &BasicCompactionConfig) -> Result<ResolvedConfig, CompactionError> {
    validate_policy(&config.policy, "BasicCompactionConfig")?;

    let headroom_tokens = config
        .policy
        .headroom_tokens
        .unwrap_or(DEFAULT_HEADROOM_TOKENS);
    let max_tokens = config.policy.max_tokens.unwrap_or(headroom_tokens);
    assert_positive_integer(
        "BasicCompactionConfig.maxTokens (explicit or from headroomTokens)",
        max_tokens,
    )?;
    let threshold_ratio = config
        .policy
        .threshold_ratio
        .unwrap_or(DEFAULT_THRESHOLD_RATIO);
    let retention = resolve_retention(
        &config.policy,
        ResolvedRetention::Ratio(DEFAULT_RETAIN_RATIO),
    );
    validate_ratio_retention(threshold_ratio, retention, "BasicCompactionConfig")?;

    let mut model_policies = resolve_model_policies(&config.model_policies)?;
    let inherited = retention;
    for (index, policy) in model_policies.iter_mut().enumerate() {
        if policy.policy.max_tokens.is_none()
            && config.policy.max_tokens.is_none()
            && let Some(headroom) = policy.policy.headroom_tokens
        {
            policy.policy.max_tokens = Some(headroom);
        }
        assert_positive_integer(
            &format!(
                "BasicCompactionConfig: modelPolicies[{index}].maxTokens (explicit or from headroomTokens)"
            ),
            policy.policy.max_tokens.unwrap_or(max_tokens),
        )?;
        validate_ratio_retention(
            policy.policy.threshold_ratio.unwrap_or(threshold_ratio),
            resolve_retention(&policy.policy, inherited),
            &format!("BasicCompactionConfig: modelPolicies[{index}]"),
        )?;
    }

    Ok(ResolvedConfig {
        threshold_ratio,
        headroom_tokens,
        retention,
        summarization_provider: config
            .policy
            .summarization_provider
            .clone()
            .unwrap_or_default(),
        summarization_model: config
            .policy
            .summarization_model
            .clone()
            .unwrap_or_default(),
        max_tokens,
        compaction_retries: config
            .policy
            .compaction_retries
            .unwrap_or(DEFAULT_COMPACTION_RETRIES),
        max_overflow_retries: config
            .policy
            .max_overflow_retries
            .unwrap_or(DEFAULT_MAX_OVERFLOW_RETRIES),
        model_policies,
        auto: config.auto.unwrap_or(true),
    })
}

/// Merge the exact provider/model override over the validated default policy.
#[must_use]
pub fn resolve_target_policy(
    config: &ResolvedConfig,
    provider: &str,
    model: &str,
) -> ResolvedTargetPolicy {
    let overridden = config
        .model_policies
        .iter()
        .find(|policy| policy.provider == provider && policy.model == model);
    let policy = overridden.map(|policy| &policy.policy);
    ResolvedTargetPolicy {
        provider: provider.to_owned(),
        model: model.to_owned(),
        threshold_ratio: policy
            .and_then(|policy| policy.threshold_ratio)
            .unwrap_or(config.threshold_ratio),
        headroom_tokens: policy
            .and_then(|policy| policy.headroom_tokens)
            .unwrap_or(config.headroom_tokens),
        retention: policy.map_or(config.retention, |policy| {
            resolve_retention(policy, config.retention)
        }),
        summarization_provider: policy
            .and_then(|policy| policy.summarization_provider.clone())
            .unwrap_or_else(|| config.summarization_provider.clone()),
        summarization_model: policy
            .and_then(|policy| policy.summarization_model.clone())
            .unwrap_or_else(|| config.summarization_model.clone()),
        max_tokens: policy
            .and_then(|policy| policy.max_tokens)
            .unwrap_or(config.max_tokens),
        compaction_retries: policy
            .and_then(|policy| policy.compaction_retries)
            .unwrap_or(config.compaction_retries),
        max_overflow_retries: policy
            .and_then(|policy| policy.max_overflow_retries)
            .unwrap_or(config.max_overflow_retries),
    }
}

/// Scale one routed policy into concrete token budgets for its model capacity.
pub fn resolve_compact_spec(
    policy: &ResolvedTargetPolicy,
    context_window: u64,
    reserved_completion_tokens: u64,
) -> Result<ResolvedCompactSpec, CompactionError> {
    let target_key = format!("{}/{}", policy.provider, policy.model);
    if context_window == 0 {
        return Err(CompactionError::config(format!(
            "BasicCompactionConfig: contextWindow ({context_window}) must be a positive integer"
        )));
    }
    let message_budget_tokens = context_window.saturating_sub(reserved_completion_tokens);
    if message_budget_tokens == 0 {
        return Err(CompactionError::config(format!(
            "compaction-basic: {target_key} reserves {reserved_completion_tokens} completion tokens \
             of its {context_window}-token context window, leaving no message budget; configure \
             the adapter model's contextWindow above the effective request maxTokens"
        )));
    }
    let pressure_budget_tokens = message_budget_tokens.saturating_sub(policy.headroom_tokens);
    if pressure_budget_tokens == 0 {
        return Err(CompactionError::config(format!(
            "compaction-basic: {target_key} reserves {reserved_completion_tokens} completion tokens \
             and {} headroom tokens of its {context_window}-token context window, leaving no pressure \
             budget; reduce the effective request maxTokens or compaction headroomTokens, or \
             configure a larger adapter model contextWindow",
            policy.headroom_tokens
        )));
    }
    let window_threshold = scale_window(context_window, policy.threshold_ratio);
    let threshold_tokens = window_threshold.min(pressure_budget_tokens);
    let retain_tokens = match policy.retention {
        ResolvedRetention::Tokens(tokens) => tokens,
        ResolvedRetention::Ratio(ratio) => scale_window(message_budget_tokens, ratio),
    };
    if retain_tokens >= threshold_tokens {
        return Err(CompactionError::config(format!(
            "BasicCompactionConfig: {}/{} retainTokens ({retain_tokens}) must be less than \
             threshold tokens {threshold_tokens}",
            policy.provider, policy.model
        )));
    }
    Ok(ResolvedCompactSpec {
        provider: policy.provider.clone(),
        model: policy.model.clone(),
        context_window,
        threshold_ratio: policy.threshold_ratio,
        threshold_tokens,
        retain_tokens,
        summarization_provider: policy.summarization_provider.clone(),
        summarization_model: policy.summarization_model.clone(),
        max_tokens: policy.max_tokens,
        compaction_retries: policy.compaction_retries,
        max_overflow_retries: policy.max_overflow_retries,
    })
}

/// Parse one untrusted JSON configuration object, rejecting unknown keys.
pub fn config_from_json(value: &Value) -> Result<BasicCompactionConfig, CompactionError> {
    let object = value
        .as_object()
        .ok_or_else(|| CompactionError::config("BasicCompactionConfig must be an object"))?;
    validate_keys(object, BASIC_COMPACT_CONFIG_KEYS, "BasicCompactionConfig")?;
    let policy = policy_from_json(object, "BasicCompactionConfig")?;
    let auto = match object.get("auto") {
        None => None,
        Some(Value::Bool(auto)) => Some(*auto),
        Some(_) => {
            return Err(CompactionError::config(
                "BasicCompactionConfig: auto must be a boolean",
            ));
        }
    };
    let model_policies = match object.get("modelPolicies") {
        None => Vec::new(),
        Some(Value::Array(entries)) => {
            let mut policies = Vec::new();
            for (index, entry) in entries.iter().enumerate() {
                let name = format!("BasicCompactionConfig: modelPolicies[{index}]");
                let entry = entry
                    .as_object()
                    .ok_or_else(|| CompactionError::config(format!("{name} must be an object")))?;
                validate_keys(entry, MODEL_POLICY_KEYS, &name)?;
                let provider =
                    non_empty_string(entry.get("provider"), &format!("{name}.provider"))?;
                let model = non_empty_string(entry.get("model"), &format!("{name}.model"))?;
                let policy = policy_from_json(entry, &name)?;
                policies.push(ModelCompactPolicyConfig {
                    provider,
                    model,
                    policy,
                });
            }
            policies
        }
        Some(_) => {
            return Err(CompactionError::config(
                "BasicCompactionConfig: modelPolicies must be an array",
            ));
        }
    };
    Ok(BasicCompactionConfig {
        policy,
        model_policies,
        auto,
    })
}

/// Choose an explicit retention form or inherit the already-resolved fallback.
#[must_use]
pub fn resolve_retention(
    config: &CompactionPolicyConfig,
    fallback: ResolvedRetention,
) -> ResolvedRetention {
    if let Some(tokens) = config.retain_tokens {
        return ResolvedRetention::Tokens(tokens);
    }
    if let Some(ratio) = config.retain_ratio {
        return ResolvedRetention::Ratio(ratio);
    }
    fallback
}

const BASIC_COMPACT_CONFIG_KEYS: &[&str] = &[
    "thresholdRatio",
    "headroomTokens",
    "retainRatio",
    "retainTokens",
    "summarizationProvider",
    "summarizationModel",
    "maxTokens",
    "compactionRetries",
    "maxOverflowRetries",
    "modelPolicies",
    "auto",
];

const MODEL_POLICY_KEYS: &[&str] = &[
    "provider",
    "model",
    "thresholdRatio",
    "headroomTokens",
    "retainRatio",
    "retainTokens",
    "summarizationProvider",
    "summarizationModel",
    "maxTokens",
    "compactionRetries",
    "maxOverflowRetries",
];

fn validate_keys(
    object: &Map<String, Value>,
    keys: &[&str],
    name: &str,
) -> Result<(), CompactionError> {
    for key in object.keys() {
        if !keys.contains(&key.as_str()) {
            return Err(CompactionError::config(format!(
                "{name}: unknown key \"{key}\""
            )));
        }
    }
    Ok(())
}

fn policy_from_json(
    object: &Map<String, Value>,
    name: &str,
) -> Result<CompactionPolicyConfig, CompactionError> {
    let policy = CompactionPolicyConfig {
        threshold_ratio: optional_ratio(
            object.get("thresholdRatio"),
            &format!("{name}.thresholdRatio"),
        )?,
        headroom_tokens: optional_u64(
            object.get("headroomTokens"),
            &format!("{name}.headroomTokens"),
        )?,
        retain_ratio: optional_ratio(object.get("retainRatio"), &format!("{name}.retainRatio"))?,
        retain_tokens: optional_u64(object.get("retainTokens"), &format!("{name}.retainTokens"))?,
        summarization_provider: optional_string(
            object.get("summarizationProvider"),
            &format!("{name}.summarizationProvider"),
        )?,
        summarization_model: optional_string(
            object.get("summarizationModel"),
            &format!("{name}.summarizationModel"),
        )?,
        max_tokens: optional_u64(object.get("maxTokens"), &format!("{name}.maxTokens"))?,
        compaction_retries: optional_u32(
            object.get("compactionRetries"),
            &format!("{name}.compactionRetries"),
        )?,
        max_overflow_retries: optional_u32(
            object.get("maxOverflowRetries"),
            &format!("{name}.maxOverflowRetries"),
        )?,
    };
    validate_policy(&policy, name)?;
    Ok(policy)
}

/// Validate, detach, and reject duplicate exact-target policies.
fn resolve_model_policies(
    configured: &[ModelCompactPolicyConfig],
) -> Result<Vec<ModelCompactPolicyConfig>, CompactionError> {
    let mut seen = std::collections::BTreeSet::new();
    for (index, source) in configured.iter().enumerate() {
        let name = format!("BasicCompactionConfig: modelPolicies[{index}]");
        assert_non_empty_string(&format!("{name}.provider"), &source.provider)?;
        assert_non_empty_string(&format!("{name}.model"), &source.model)?;
        validate_policy(&source.policy, &name)?;
        if !seen.insert((source.provider.clone(), source.model.clone())) {
            return Err(CompactionError::config(format!(
                "BasicCompactionConfig: duplicate model policy for {}/{}",
                source.provider, source.model
            )));
        }
    }
    Ok(configured.to_vec())
}

/// Validate the fields common to defaults and exact-target partial overrides.
///
/// `headroom_tokens`, `retain_tokens`, and both retry counts are unsigned, so
/// their non-negative contract is carried by the field types.
pub fn validate_policy(config: &CompactionPolicyConfig, name: &str) -> Result<(), CompactionError> {
    if let Some(ratio) = config.threshold_ratio {
        assert_ratio(&format!("{name}.thresholdRatio"), ratio)?;
    }
    if let Some(ratio) = config.retain_ratio {
        assert_ratio(&format!("{name}.retainRatio"), ratio)?;
    }
    if config.retain_ratio.is_some() && config.retain_tokens.is_some() {
        return Err(CompactionError::config(format!(
            "{name}: retainRatio and retainTokens are mutually exclusive"
        )));
    }
    if let Some(max_tokens) = config.max_tokens {
        assert_positive_integer(&format!("{name}.maxTokens"), max_tokens)?;
    }
    validate_summarization_pair(config, name)
}

/// Require one scope to omit, clear, or replace the summarization target as a pair.
fn validate_summarization_pair(
    config: &CompactionPolicyConfig,
    name: &str,
) -> Result<(), CompactionError> {
    let (Some(provider), Some(model)) = (
        config.summarization_provider.as_ref(),
        config.summarization_model.as_ref(),
    ) else {
        if config.summarization_provider.is_some() || config.summarization_model.is_some() {
            return Err(CompactionError::config(format!(
                "{name}: summarizationProvider and summarizationModel must be set together \
                 as an empty or non-empty pair"
            )));
        }
        return Ok(());
    };
    if provider.is_empty() != model.is_empty() {
        return Err(CompactionError::config(format!(
            "{name}: summarizationProvider and summarizationModel must be set together \
             as an empty or non-empty pair"
        )));
    }
    Ok(())
}

/// Reject a capacity-independent retention conflict at plugin load.
pub fn validate_ratio_retention(
    threshold_ratio: f64,
    retention: ResolvedRetention,
    name: &str,
) -> Result<(), CompactionError> {
    if let Some(retain_ratio) = retention.ratio()
        && retain_ratio >= threshold_ratio
    {
        return Err(CompactionError::config(format!(
            "{name}: retainRatio ({retain_ratio}) must be less than the resolved thresholdRatio \
             ({threshold_ratio})"
        )));
    }
    Ok(())
}

/// Scale a ratio over a token budget, flooring like the oracle.
#[must_use]
pub fn scale_window(budget: u64, ratio: f64) -> u64 {
    let scaled = ratio * budget as f64;
    if scaled <= 0.0 {
        return 0;
    }
    if scaled >= u64::MAX as f64 {
        return u64::MAX;
    }
    scaled.floor() as u64
}

fn assert_positive_integer(name: &str, value: u64) -> Result<(), CompactionError> {
    if value == 0 {
        return Err(CompactionError::config(format!(
            "{name} ({value}) must be a positive integer"
        )));
    }
    Ok(())
}

fn assert_ratio(name: &str, value: f64) -> Result<(), CompactionError> {
    if !value.is_finite() || value <= 0.0 || value > 1.0 {
        return Err(CompactionError::config(format!(
            "{name} ({value}) must be a number in (0, 1]"
        )));
    }
    Ok(())
}

fn assert_non_empty_string(name: &str, value: &str) -> Result<(), CompactionError> {
    if value.is_empty() {
        return Err(CompactionError::config(format!(
            "{name} must be a non-empty string"
        )));
    }
    Ok(())
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(_) | Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn optional_ratio(value: Option<&Value>, name: &str) -> Result<Option<f64>, CompactionError> {
    match value {
        None => Ok(None),
        Some(value) => value.as_f64().map(Some).ok_or_else(|| {
            CompactionError::config(format!(
                "{name} ({}) must be a number in (0, 1]",
                js_string(value)
            ))
        }),
    }
}

fn optional_u64(value: Option<&Value>, name: &str) -> Result<Option<u64>, CompactionError> {
    match value {
        None => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            CompactionError::config(format!(
                "{name} ({}) must be a non-negative integer",
                js_string(value)
            ))
        }),
    }
}

fn optional_u32(value: Option<&Value>, name: &str) -> Result<Option<u32>, CompactionError> {
    match optional_u64(value, name)? {
        None => Ok(None),
        Some(value) => u32::try_from(value).map(Some).map_err(|_| {
            CompactionError::config(format!("{name} ({value}) must be a non-negative integer"))
        }),
    }
}

fn optional_string(value: Option<&Value>, name: &str) -> Result<Option<String>, CompactionError> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(CompactionError::config(format!(
            "{name} must be a string (got {})",
            js_string(other)
        ))),
    }
}

fn non_empty_string(value: Option<&Value>, name: &str) -> Result<String, CompactionError> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        _ => Err(CompactionError::config(format!(
            "{name} must be a non-empty string"
        ))),
    }
}
