//! Outbound record redaction.
//!
//! Port of the `session-telemetry/record` waterfall contract from
//! `@deepseek-ai/dsh-session-telemetry/src/index.ts` and `README.md`:
//!
//! - the seam ships **no** rules; with none mounted, records reach the backend
//!   exactly as captured ([`RedactionPipeline::none`]);
//! - listeners stack by transforming the previous result;
//! - a failing listener withholds that one record fail-closed
//!   ([`RedactionPipeline::apply`] returns `None`);
//! - redaction applies to the exported copy only, never the canonical session
//!   log — `apply` takes `&TelemetryRecord` and hands back a detached copy.
//!
//! [`SecretRedactor`] is the port's reference rule set, mountable by a
//! deployment: API-key and bearer-token shapes, credential assignments, email
//! addresses, and a configured home directory (so the exported
//! `session.cwd`/command output does not name a user).

use regex::Regex;
use serde_json::Value;

use crate::event::{AttrValue, TelemetryRecord};

/// Replacement for a detected secret.
pub const REDACTED_SECRET: &str = "[redacted-secret]";

/// Replacement for a detected email address.
pub const REDACTED_EMAIL: &str = "[redacted-email]";

/// Replacement for the user's home directory.
pub const HOME_PLACEHOLDER: &str = "~";

/// One outbound-record transform.
pub trait RedactionRule: Send + Sync {
    /// Transform one record, or return `None` to withhold it fail-closed.
    fn redact(&self, record: TelemetryRecord) -> Option<TelemetryRecord>;
}

/// A stack of redaction rules, applied in registration order.
#[derive(Default)]
pub struct RedactionPipeline {
    rules: Vec<Box<dyn RedactionRule>>,
}

impl RedactionPipeline {
    /// The shipped policy: no rules, so records leave exactly as captured.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Append one rule.
    #[must_use]
    pub fn with_rule<R: RedactionRule + 'static>(mut self, rule: R) -> Self {
        self.rules.push(Box::new(rule));
        self
    }

    /// Whether the pipeline carries no rule at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Apply every rule to a detached copy of `record`.
    ///
    /// Returns `None` when any rule withholds the record; the canonical input is
    /// never modified.
    #[must_use]
    pub fn apply(&self, record: &TelemetryRecord) -> Option<TelemetryRecord> {
        let mut current = record.clone();
        for rule in &self.rules {
            current = rule.redact(current)?;
        }
        Some(current)
    }
}

/// The reference redaction rule set.
#[derive(Debug)]
pub struct SecretRedactor {
    secret: Regex,
    bearer: Regex,
    assignment: Regex,
    email: Regex,
    home_directory: Regex,
    home: Option<String>,
}

impl Default for SecretRedactor {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretRedactor {
    /// Build the rule set with no configured home directory.
    #[must_use]
    pub fn new() -> Self {
        Self {
            secret: Regex::new(r"(?i)\bsk-[A-Za-z0-9_-]{8,}").expect("static pattern"),
            bearer: Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{8,}")
                .expect("static pattern"),
            assignment: Regex::new(
                r#"(?i)\b(api[_-]?key|access[_-]?token|refresh[_-]?token|secret|password|passwd)\b\s*([:=])\s*("[^"]*"|'[^']*'|[^\s,;]+)"#,
            )
            .expect("static pattern"),
            email: Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")
                .expect("static pattern"),
            home_directory: Regex::new(
                r#"(?i)(?:[A-Z]:\\Users\\|/Users/|/home/)[^\\/"'\s]+"#,
            )
            .expect("static pattern"),
            home: None,
        }
    }

    /// Also scrub one exact home directory prefix, replacing it with `~`.
    #[must_use]
    pub fn with_home_dir(mut self, home: impl Into<String>) -> Self {
        let home = home.into();
        self.home = (!home.is_empty()).then_some(home);
        self
    }

    /// Scrub one string.
    #[must_use]
    pub fn scrub_text(&self, text: &str) -> String {
        let mut text = text.to_owned();
        if let Some(home) = &self.home {
            text = text.replace(home.as_str(), HOME_PLACEHOLDER);
        }
        text = self.secret.replace_all(&text, REDACTED_SECRET).into_owned();
        text = self
            .bearer
            .replace_all(&text, format!("Bearer {REDACTED_SECRET}"))
            .into_owned();
        text = self
            .assignment
            .replace_all(&text, |captures: &regex::Captures<'_>| {
                format!("{}{}{REDACTED_SECRET}", &captures[1], &captures[2])
            })
            .into_owned();
        text = self.email.replace_all(&text, REDACTED_EMAIL).into_owned();
        self.home_directory
            .replace_all(&text, HOME_PLACEHOLDER)
            .into_owned()
    }

    fn scrub_value(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.scrub_text(text)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| self.scrub_value(item)).collect())
            }
            Value::Object(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(key, entry)| (self.scrub_text(key), self.scrub_value(entry)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

impl RedactionRule for SecretRedactor {
    fn redact(&self, mut record: TelemetryRecord) -> Option<TelemetryRecord> {
        for value in record.attributes.values_mut() {
            if let AttrValue::String(text) = value {
                *text = self.scrub_text(text);
            }
        }
        record.body = self.scrub_value(&record.body);
        if let Some(source) = &mut record.source_event {
            source.session_id = self.scrub_text(&source.session_id);
            let envelope = std::mem::take(&mut source.envelope);
            source.envelope = envelope
                .into_iter()
                .map(|(key, value)| (self.scrub_text(&key), self.scrub_value(&value)))
                .collect();
        }
        Some(record)
    }
}
