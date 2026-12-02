//! The wire views, path edits, and change notifications of the settings seam.
//!
//! Port of `packages/settings/settings/src/types.ts` plus the descriptor and
//! path-op types of its `index.ts`. Every JSON-valued field is a
//! `serde_json::Value` because the Remote boundary admits no unconstrained
//! data; the schema field is the serialized schema envelope a page renders its
//! form from.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::redact::RedactedSecret;

/// One schema-declared secret slot inside a redacted namespace value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsSecretView {
    /// Path from the section root to the removed field.
    pub path: Vec<String>,
    /// Whether the slot currently holds a value; the value itself never rides.
    pub set: bool,
}

impl From<&RedactedSecret> for SettingsSecretView {
    fn from(secret: &RedactedSecret) -> Self {
        Self {
            path: secret.path.clone(),
            set: secret.set,
        }
    }
}

/// Wire view of one profile plugin entry, always read under `redactSecrets`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsNamespaceView {
    /// Generate a page if no custom page is registered for this instance.
    pub auto_generate: bool,
    /// Namespace key (`llm-deepseek`, `llm-pi-ai`, ...).
    pub ns: String,
    /// Serialized schema envelope; rehydrate with the schema model.
    pub schema: Value,
    /// Redacted resolved value (schema defaults, then composition base, then user layer).
    pub value: Value,
    /// Redacted composition base layer, with defaults resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Value>,
    /// Redacted raw user section, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<Value>,
    /// When the owner applies changes.
    pub applies: String,
    /// Every schema-declared secret slot with its configured state.
    #[serde(default)]
    pub secrets: Vec<SettingsSecretView>,
    /// Monotonic revision of the raw entry configuration this view was read at.
    pub revision: u64,
}

/// One path-addressed edit carried by a settings write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum SettingsPathOp {
    /// Write the value at the path, creating intermediate objects.
    Set {
        /// Path from the section root; the empty path addresses the root.
        path: Vec<String>,
        /// The value to write.
        value: Value,
    },
    /// Remove the value at the path.
    Unset {
        /// Path from the section root; the empty path addresses the root.
        path: Vec<String>,
    },
}

impl SettingsPathOp {
    /// Build a `set` op.
    #[must_use]
    pub fn set(path: impl IntoIterator<Item = impl Into<String>>, value: Value) -> Self {
        Self::Set {
            path: path.into_iter().map(Into::into).collect(),
            value,
        }
    }

    /// Build an `unset` op.
    #[must_use]
    pub fn unset(path: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::Unset {
            path: path.into_iter().map(Into::into).collect(),
        }
    }

    /// The path this op addresses.
    #[must_use]
    pub fn path(&self) -> &[String] {
        match self {
            Self::Set { path, .. } | Self::Unset { path } => path,
        }
    }
}

/// Every profile plugin entry with the deployment facts a configuration page
/// renders around them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsDescribeValue {
    /// Whether the profile accepts writes; `false` disables every write control.
    pub writable: bool,
    /// Whether the configuration editor owns a local document.
    pub has_document: bool,
    /// One view per profile plugin entry.
    pub namespaces: Vec<SettingsNamespaceView>,
}

/// One committed change to the settings document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsEvent {
    /// Profile entry id.
    pub ns: String,
    /// The entry's new revision.
    pub revision: u64,
}

impl SettingsEvent {
    /// The oracle event name this change is published under.
    #[must_use]
    pub fn event_name(&self) -> &'static str {
        "settings/document-updated"
    }
}

/// A settings diagnostic (the oracle's `ctx.logger` lines), never containing a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsDiagnostic {
    /// Severity the oracle would log at.
    pub level: DiagnosticLevel,
    /// Stable port-only code.
    pub code: &'static str,
    /// The message text.
    pub message: String,
}

/// Severity of one settings diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticLevel {
    /// `logger.info`.
    Info,
    /// `logger.warn`.
    Warn,
    /// `logger.error`.
    Error,
}

/// A registered page policy; pass it to `release_policy` to undo the policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PagePolicyToken {
    /// The namespace the policy belongs to.
    pub ns: String,
    /// The policy's identity.
    pub token: u64,
}
