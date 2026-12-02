//! The two credential key spaces, the stored-record union, and the UI-safe views.
//!
//! Port of `packages/credentials/credentials/src/types.ts` plus the branding
//! helpers of its `index.ts`. Two grammars stay disjoint: a [`CredentialRef`]
//! is a POSIX shell identifier (it doubles as the environment name it may
//! resolve through), and a [`CredentialKey`] is `<scope>/<id>` where both
//! segments are lowercase hyphenated identifiers.

use std::collections::BTreeMap;
use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use crate::error::{CredentialsError, codes};

/// Source layer id used when the managed document supplied a value.
pub const SOURCE_FILE: &str = "file";
/// Source layer id used when the inherited process environment supplied a value.
pub const SOURCE_ENV: &str = "env";
/// Source layer id used when the invoking directory's `.env` supplied a value.
pub const SOURCE_PROJECT_ENV: &str = "project-env";
/// Source layer id used when the harness home's `.env` supplied a value.
pub const SOURCE_USER_ENV: &str = "user-env";
/// Source layer id used when the OS keychain backend supplied a value.
pub const SOURCE_KEYCHAIN: &str = "keychain";

/// The reference grammar, as the oracle prints it inside its diagnostic.
pub const REF_PATTERN: &str = "/^[A-Za-z_][A-Za-z0-9_]*$/";
/// The key-segment grammar, as the oracle prints it inside its diagnostic.
pub const KEY_SEGMENT_PATTERN: &str = "/^[a-z][a-z0-9-]*$/";

/// Whether a raw string could name a reference at all.
#[must_use]
pub fn is_credential_ref_name(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|char| char.is_ascii_alphanumeric() || char == '_')
}

/// Whether a raw string could be one segment of a [`CredentialKey`].
#[must_use]
pub fn is_credential_key_segment(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-')
}

/// Nominal reference to one credential: a POSIX-style environment-variable name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CredentialRef(String);

impl CredentialRef {
    /// Brand one raw reference.
    ///
    /// # Errors
    ///
    /// Fails when `value` is not a POSIX shell identifier.
    pub fn parse(value: &str) -> Result<Self, CredentialsError> {
        if !is_credential_ref_name(value) {
            return Err(CredentialsError::new(
                codes::INVALID_REF,
                format!("credential ref \"{value}\" must match {REF_PATTERN}"),
            ));
        }
        Ok(Self(value.to_owned()))
    }

    /// The raw name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CredentialRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Nominal address of one stored credential record: `<scope>/<id>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CredentialKey {
    scope: String,
    id: String,
}

impl CredentialKey {
    /// Brand a scope and an id.
    ///
    /// # Errors
    ///
    /// Fails when either segment is not a lowercase hyphenated identifier.
    pub fn new(scope: &str, id: &str) -> Result<Self, CredentialsError> {
        for segment in [scope, id] {
            if !is_credential_key_segment(segment) {
                return Err(CredentialsError::new(
                    codes::INVALID_KEY,
                    format!(
                        "credential key segment \"{segment}\" must match {KEY_SEGMENT_PATTERN}"
                    ),
                ));
            }
        }
        Ok(Self {
            scope: scope.to_owned(),
            id: id.to_owned(),
        })
    }

    /// Brand a stored `<scope>/<id>` string.
    ///
    /// # Errors
    ///
    /// Fails when `value` is not exactly two valid segments.
    pub fn parse(value: &str) -> Result<Self, CredentialsError> {
        let segments: Vec<&str> = value.split('/').collect();
        if segments.len() != 2 {
            return Err(CredentialsError::new(
                codes::INVALID_KEY,
                format!("credential key \"{value}\" must be \"<scope>/<id>\""),
            ));
        }
        Self::new(segments[0], segments[1])
    }

    /// The owning plugin's registered name.
    #[must_use]
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// The owning plugin's own addressing unit.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The joined `<scope>/<id>` form.
    #[must_use]
    pub fn as_key(&self) -> String {
        format!("{}/{}", self.scope, self.id)
    }
}

impl fmt::Display for CredentialKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.scope, self.id)
    }
}

impl Serialize for CredentialKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.as_key())
    }
}

impl<'de> Deserialize<'de> for CredentialKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Discriminant of one stored credential record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordKind {
    /// An API key and/or provider environment values.
    ApiKey,
    /// The verbatim product of an authorization grant.
    Grant,
}

impl RecordKind {
    /// The wire tag.
    #[must_use]
    pub fn as_tag(self) -> &'static str {
        match self {
            Self::ApiKey => "api-key",
            Self::Grant => "grant",
        }
    }
}

impl fmt::Display for RecordKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_tag())
    }
}

/// One durable credential record, tagged by what the seam may do with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CredentialRecord {
    /// An API key, provider environment values, or both; every field may be absent.
    ApiKey {
        /// The non-empty secret value, when this credential is a key at all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        /// Provider environment values; names are POSIX identifiers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<BTreeMap<String, String>>,
    },
    /// The verbatim product of one authorization grant.
    Grant {
        /// Owner-defined JSON value; opaque to the seam.
        payload: Value,
    },
}

impl CredentialRecord {
    /// Build an api-key record.
    #[must_use]
    pub fn api_key(key: Option<String>, env: Option<BTreeMap<String, String>>) -> Self {
        Self::ApiKey { key, env }
    }

    /// Build a grant record.
    #[must_use]
    pub fn grant(payload: Value) -> Self {
        Self::Grant { payload }
    }

    /// The record's discriminant.
    #[must_use]
    pub fn kind(&self) -> RecordKind {
        match self {
            Self::ApiKey { .. } => RecordKind::ApiKey,
            Self::Grant { .. } => RecordKind::Grant,
        }
    }

    /// The api-key secret, when this record carries one.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::ApiKey { key, .. } => key.as_deref(),
            Self::Grant { .. } => None,
        }
    }

    /// The provider environment values, when this record carries any.
    #[must_use]
    pub fn env(&self) -> Option<&BTreeMap<String, String>> {
        match self {
            Self::ApiKey { env, .. } => env.as_ref(),
            Self::Grant { .. } => None,
        }
    }

    /// The grant payload, when this record is a grant.
    #[must_use]
    pub fn payload(&self) -> Option<&Value> {
        match self {
            Self::Grant { payload } => Some(payload),
            Self::ApiKey { .. } => None,
        }
    }
}

/// One resolved credential value and the source layer that supplied it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCredential {
    /// The non-empty secret value.
    pub value: String,
    /// Provider-defined source layer id.
    pub source: String,
}

/// Presence and writability facts for one record, safe for configuration UIs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialRecordInfo {
    /// Whether a record is stored; presence is the whole fact.
    pub configured: bool,
    /// Discriminant of the stored record; absent while none is stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RecordKind>,
    /// Whether a record write would currently succeed.
    pub writable: bool,
}

impl CredentialRecordInfo {
    /// A record that is not stored.
    #[must_use]
    pub fn absent(writable: bool) -> Self {
        Self {
            configured: false,
            kind: None,
            writable,
        }
    }

    /// A record that is stored.
    #[must_use]
    pub fn stored(kind: RecordKind, writable: bool) -> Self {
        Self {
            configured: true,
            kind: Some(kind),
            writable,
        }
    }
}

/// One stored record's address and tag, for enumeration — never its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialRecordEntry {
    /// The record's address.
    pub key: CredentialKey,
    /// Discriminant of the stored record.
    pub kind: RecordKind,
}

/// Configuration facts and an optional provider-masked preview for one reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialInfo {
    /// Whether resolving the reference would currently return a value.
    pub configured: bool,
    /// Source layer currently supplying the value; absent while unconfigured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Whether the active provider can write this reference.
    pub writable: bool,
    /// Provider-generated masked preview of a stored value; never the full value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masked: Option<String>,
}

impl CredentialInfo {
    /// A reference no layer supplies.
    #[must_use]
    pub fn unconfigured(writable: bool) -> Self {
        Self {
            configured: false,
            source: None,
            writable,
            masked: None,
        }
    }

    /// A reference supplied by a layer, with an optional stored-value preview.
    #[must_use]
    pub fn configured(source: &str, masked: Option<String>) -> Self {
        Self {
            configured: true,
            source: Some(source.to_owned()),
            writable: true,
            masked,
        }
    }
}

/// One committed change to the provider-managed store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CredentialsEvent {
    /// A reference's stored value changed.
    ReferenceUpdated(CredentialRef),
    /// A stored record was written or removed.
    RecordUpdated(CredentialKey),
}

impl CredentialsEvent {
    /// The oracle event name this change would be published under.
    #[must_use]
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::ReferenceUpdated(_) => "credentials/reference-updated",
            Self::RecordUpdated(_) => "credentials/record-updated",
        }
    }
}

/// A provider diagnostic (the oracle's `ctx.logger` lines), never containing a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialDiagnostic {
    /// Severity the oracle would log at.
    pub level: DiagnosticLevel,
    /// Stable port-only code.
    pub code: &'static str,
    /// The message text.
    pub message: String,
}

/// Severity of one provider diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticLevel {
    /// `logger.info`.
    Info,
    /// `logger.warn`.
    Warn,
}

/// Insertion-ordered map of stored records, as the document holds them.
pub type RecordMap = IndexMap<String, CredentialRecord>;
