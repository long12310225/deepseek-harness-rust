//! Consent state, sharing policy, and the privacy switches.
//!
//! Port of `@deepseek-ai/dsh-session-telemetry-otel/src/index.ts` (`mode`,
//! `DEFAULT_TELEMETRY_MODE`, `sharingStatusFor`, the disabled-feedback
//! warning), `@deepseek-ai/dsh-session-telemetry/src/index.ts`
//! (`SessionTelemetrySharingStatus`), `@deepseek-ai/dsh-agent-default-model` and
//! the base bundle's `otel` / `session-telemetry-otel` rows for the launch
//! switches.
//!
//! ## Defaults
//!
//! - Session sharing defaults to `FEEDBACK_ONLY`: ordinary activity never
//!   leaves the process; only a new explicit feedback submission authorizes the
//!   canonical prefix through itself.
//! - `DISABLED` constructs no transport and warns when feedback is recorded
//!   locally; `FULL` is rejected rather than treated as an alias.
//! - A non-empty `DSH_TELEMETRY_DISABLED` opts the process out, whatever the
//!   settings document says. `DSH_TELEMETRY_MODE` selects the mode.
//!   `DSH_TELEMETRY_OTLP_URL` overrides the collector endpoint.
//!
//! ## Port-only decision
//!
//! The oracle's mode is composition configuration, so an end user cannot change
//! it in-product. This crate additionally persists consent in the `telemetry`
//! settings namespace (the port's settings service owns live profile values),
//! while every effective read still puts the launch-time privacy switches
//! first. A deployment that never opens the settings store gets the same
//! behavior as the oracle.

use dsh_settings::{NamespaceSpec, Schema, SettingsStore, SettingsStoreConfig};
use serde_json::{Value, json};

use crate::error::TelemetryError;

/// The environment variable that opts a process out of telemetry.
pub const TELEMETRY_DISABLED_ENV: &str = "DSH_TELEMETRY_DISABLED";

/// The environment variable selecting the sharing mode.
pub const TELEMETRY_MODE_ENV: &str = "DSH_TELEMETRY_MODE";

/// The environment variable overriding the collector endpoint.
pub const TELEMETRY_OTLP_URL_ENV: &str = "DSH_TELEMETRY_OTLP_URL";

/// The production collector endpoint the base bundle ships.
pub const DEFAULT_TELEMETRY_OTLP_URL: &str = "https://dsh-otel-collector.deepseeksvc.com/v1/logs";

/// Settings namespace holding the port's persisted consent.
pub const TELEMETRY_SETTINGS_NAMESPACE: &str = "telemetry";

/// Session-sharing policy selected by configuration or settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SessionTelemetryMode {
    /// Capture the canonical prefix only when feedback is explicitly submitted.
    #[default]
    #[serde(rename = "FEEDBACK_ONLY")]
    FeedbackOnly,
    /// Construct no transport and export nothing.
    #[serde(rename = "DISABLED")]
    Disabled,
}

impl SessionTelemetryMode {
    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FeedbackOnly => "FEEDBACK_ONLY",
            Self::Disabled => "DISABLED",
        }
    }

    /// Parse the wire spelling; every other value is refused.
    ///
    /// # Errors
    ///
    /// Reports the oracle's `unsupported mode` text for an unknown value.
    pub fn parse(value: &str) -> Result<Self, TelemetryError> {
        match value {
            "FEEDBACK_ONLY" => Ok(Self::FeedbackOnly),
            "DISABLED" => Ok(Self::Disabled),
            other => Err(TelemetryError::invalid(format!(
                "session-telemetry-otel: unsupported mode {other:?}"
            ))),
        }
    }

    /// The backend-independent sharing disclosure for this mode.
    #[must_use]
    pub const fn sharing(self) -> SharingStatus {
        match self {
            Self::FeedbackOnly => SharingStatus::FeedbackOnly,
            Self::Disabled => SharingStatus::Disabled,
        }
    }
}

/// The default session-sharing policy.
pub const DEFAULT_TELEMETRY_MODE: SessionTelemetryMode = SessionTelemetryMode::FeedbackOnly;

/// Deployment-selected sharing mode, not a delivery receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharingStatus {
    /// Ordinary activity is shared as well as feedback.
    Full,
    /// Only an explicit feedback submission releases history.
    FeedbackOnly,
    /// No transport is constructed.
    Disabled,
}

impl SharingStatus {
    /// The disclosure spelling the seam reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::FeedbackOnly => "feedback-only",
            Self::Disabled => "disabled",
        }
    }
}

/// Launch-time privacy switches, read once at the edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivacySwitches {
    disabled: bool,
    mode: Option<SessionTelemetryMode>,
    otlp_url: String,
}

impl Default for PrivacySwitches {
    fn default() -> Self {
        Self {
            disabled: false,
            mode: None,
            otlp_url: DEFAULT_TELEMETRY_OTLP_URL.to_owned(),
        }
    }
}

impl PrivacySwitches {
    /// Read the switches from the process environment.
    ///
    /// # Errors
    ///
    /// Fails when `DSH_TELEMETRY_MODE` names an unsupported mode.
    pub fn from_env() -> Result<Self, TelemetryError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Read the switches from an arbitrary lookup, for composition and tests.
    ///
    /// A non-empty `DSH_TELEMETRY_DISABLED` wins over everything, including
    /// `'0'` and `'false'`: the value is a switch, not a boolean.
    ///
    /// # Errors
    ///
    /// Fails when `DSH_TELEMETRY_MODE` names an unsupported mode.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, TelemetryError> {
        let disabled = lookup(TELEMETRY_DISABLED_ENV).is_some_and(|value| !value.is_empty());
        let mode = match lookup(TELEMETRY_MODE_ENV) {
            None => None,
            Some(value) => Some(SessionTelemetryMode::parse(&value)?),
        };
        let otlp_url = lookup(TELEMETRY_OTLP_URL_ENV)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_TELEMETRY_OTLP_URL.to_owned());
        Ok(Self {
            disabled,
            mode,
            otlp_url,
        })
    }

    /// Whether the process opted out at launch.
    #[must_use]
    pub fn disabled(&self) -> bool {
        self.disabled
    }

    /// The mode the deployment named, when any.
    #[must_use]
    pub fn mode(&self) -> Option<SessionTelemetryMode> {
        self.mode
    }

    /// The collector endpoint in force.
    #[must_use]
    pub fn otlp_url(&self) -> &str {
        &self.otlp_url
    }

    /// Combine the launch switches with the persisted consent mode.
    ///
    /// The process opt-out wins, then the explicit launch mode, then the
    /// settings mode.
    #[must_use]
    pub fn effective_mode(&self, consent: SessionTelemetryMode) -> SessionTelemetryMode {
        if self.disabled {
            return SessionTelemetryMode::Disabled;
        }
        self.mode.unwrap_or(consent)
    }
}

/// Persisted consent: the sharing mode, the master switch, and the ordinary
/// product-analytics switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsentState {
    /// Whether the user consents to any session sharing.
    pub enabled: bool,
    /// The sharing policy to use when enabled.
    pub mode: SessionTelemetryMode,
    /// Whether ordinary product analytics may be collected.
    pub product_analytics_enabled: bool,
}

impl Default for ConsentState {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: DEFAULT_TELEMETRY_MODE,
            product_analytics_enabled: true,
        }
    }
}

impl ConsentState {
    /// The mode actually in force, after the master switch.
    #[must_use]
    pub fn effective_mode(&self) -> SessionTelemetryMode {
        if self.enabled {
            self.mode
        } else {
            SessionTelemetryMode::Disabled
        }
    }

    /// The sharing disclosure for this consent.
    #[must_use]
    pub fn sharing(&self) -> SharingStatus {
        self.effective_mode().sharing()
    }
}

/// The schema of the `telemetry` settings namespace.
#[must_use]
pub fn telemetry_settings_schema() -> Schema {
    Schema::object([
        ("enabled", Schema::boolean().default(json!(true)).volatile()),
        (
            "mode",
            Schema::union(vec![
                Schema::literal(json!("FEEDBACK_ONLY")),
                Schema::literal(json!("DISABLED")),
            ])
            .default(json!(DEFAULT_TELEMETRY_MODE.as_str()))
            .volatile(),
        ),
        (
            "productAnalytics",
            Schema::boolean().default(json!(true)).volatile(),
        ),
    ])
}

/// Consent backed by the port's settings document.
#[derive(Debug)]
pub struct ConsentStore {
    store: SettingsStore,
}

impl ConsentStore {
    /// Open one profile's settings document and register the `telemetry`
    /// namespace.
    ///
    /// # Errors
    ///
    /// Fails when the settings document cannot be read or trusted.
    pub fn open(
        home: impl Into<std::path::PathBuf>,
        profile: impl Into<String>,
    ) -> Result<Self, TelemetryError> {
        let config = SettingsStoreConfig::new(home, profile).with_namespace(NamespaceSpec::new(
            TELEMETRY_SETTINGS_NAMESPACE,
            telemetry_settings_schema(),
        ));
        Ok(Self {
            store: SettingsStore::open(config)?,
        })
    }

    /// The consent this document currently records.
    #[must_use]
    pub fn consent(&mut self) -> ConsentState {
        let value = self
            .store
            .describe(true)
            .into_iter()
            .find(|view| view.ns == TELEMETRY_SETTINGS_NAMESPACE)
            .map(|view| view.value)
            .unwrap_or(Value::Null);
        self.consent_of(&value)
    }

    /// The consent actually in force after the launch-time privacy switches.
    #[must_use]
    pub fn effective_consent(&mut self, switches: &PrivacySwitches) -> ConsentState {
        let mut consent = self.consent();
        if switches.disabled() {
            consent.mode = SessionTelemetryMode::Disabled;
        } else if let Some(mode) = switches.mode() {
            consent.mode = mode;
        }
        consent
    }

    /// Persist the master switch.
    ///
    /// # Errors
    ///
    /// Fails when the document refuses the write.
    pub fn set_enabled(&mut self, enabled: bool) -> Result<(), TelemetryError> {
        self.store.update(
            TELEMETRY_SETTINGS_NAMESPACE,
            &json!({ "enabled": enabled }),
            None,
        )?;
        Ok(())
    }

    /// Persist the sharing mode.
    ///
    /// # Errors
    ///
    /// Fails when the document refuses the write.
    pub fn set_mode(&mut self, mode: SessionTelemetryMode) -> Result<(), TelemetryError> {
        self.store.update(
            TELEMETRY_SETTINGS_NAMESPACE,
            &json!({ "mode": mode.as_str() }),
            None,
        )?;
        Ok(())
    }

    /// Persist the product-analytics consent.
    ///
    /// # Errors
    ///
    /// Fails when the document refuses the write.
    pub fn set_product_analytics(&mut self, enabled: bool) -> Result<(), TelemetryError> {
        self.store.update(
            TELEMETRY_SETTINGS_NAMESPACE,
            &json!({ "productAnalytics": enabled }),
            None,
        )?;
        Ok(())
    }

    /// The settings store behind this consent, for a composition that owns the
    /// document as well.
    #[must_use]
    pub fn settings(&self) -> &SettingsStore {
        &self.store
    }

    /// The settings store, mutably.
    #[must_use]
    pub fn settings_mut(&mut self) -> &mut SettingsStore {
        &mut self.store
    }

    fn consent_of(&self, value: &Value) -> ConsentState {
        let enabled = value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mode = value
            .get("mode")
            .and_then(Value::as_str)
            .and_then(|text| SessionTelemetryMode::parse(text).ok())
            .unwrap_or(DEFAULT_TELEMETRY_MODE);
        let product_analytics_enabled = value
            .get("productAnalytics")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        ConsentState {
            enabled,
            mode,
            product_analytics_enabled,
        }
    }
}
