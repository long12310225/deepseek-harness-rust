//! The credentials document: the versioned YAML layout under `$DSH_HOME`.
//!
//! Port of the document half of `packages/credentials/credentials-local/src/index.ts`.
//! The layout is exactly the oracle's:
//!
//! ```yaml
//! version: 1
//!
//! refs:
//!   DEEPSEEK_API_KEY: sk-…
//!
//! records:
//!   llm-pi-ai/openai-codex:
//!     kind: grant
//!     payload: { type: oauth, access: … }
//! ```
//!
//! Everything inside `refs` and `records` is rejected rather than skipped — a
//! silently ignored entry would read as "the credential I stored has no
//! effect" — while an unknown top-level key is kept on disk, resolves nothing,
//! and is reported by name. Diagnostics carry the error class and the position
//! only: a key name is safe to print, a value is not.
//!
//! Not ported, with the oracle behavior recorded: comment and hand-formatting
//! preservation on writes (the oracle edits a comment-preserving YAML tree, so
//! comments survive and a value's original spelling is kept; this port parses
//! to a value tree and re-renders, which preserves every entry, value, and
//! top-level key but drops comments and normalizes quoting).

use indexmap::IndexMap;
use serde_json::{Map as JsonMap, Value as JsonValue};
use serde_yaml_ng::{Mapping, Number as YamlNumber, Value as YamlValue};

use crate::error::{CredentialsError, codes};
use crate::types::{CredentialKey, CredentialRecord, CredentialRef};

/// Basename of the credentials document inside the harness home.
pub const CREDENTIALS_FILENAME: &str = ".credentials.yaml";

/// The document layout this build reads and writes.
pub const DOCUMENT_VERSION: i64 = 1;

/// One parsed credentials document: the two key spaces it stores, keyed as
/// written, plus the top-level keys it does not read.
#[derive(Clone, Debug, Default)]
pub struct CredentialsDocument {
    /// The parsed document, kept whole so top-level keys this build does not
    /// read survive a write.
    root: Mapping,
    /// Reference entries, in document order.
    pub refs: IndexMap<String, String>,
    /// Stored records, in document order.
    pub records: IndexMap<String, CredentialRecord>,
    /// Top-level keys this build does not read; they stay on disk and resolve nothing.
    pub ignored_keys: Vec<String>,
}

/// Parse one credentials document.
///
/// # Errors
///
/// Fails on malformed YAML, a non-mapping root, an unversioned (pre-release
/// flat) layout, a version this build does not read, a `refs`/`records` entry
/// that is not addressable, a wrong-typed or empty value, and an unknown record
/// tag or field.
pub fn parse_credentials_document(
    text: &str,
    filename: &str,
) -> Result<CredentialsDocument, CredentialsError> {
    let parsed = parse_yaml(text, filename)?;
    let root = match parsed {
        YamlValue::Null => Mapping::new(),
        YamlValue::Mapping(mapping) => mapping,
        _ => {
            return Err(CredentialsError::new(
                codes::INVALID_DOCUMENT,
                format!("credentials-local: {filename} must be a mapping"),
            ));
        }
    };
    if root.is_empty() {
        return Ok(CredentialsDocument::default());
    }
    if field(&root, "version").is_none() {
        return Err(flat_layout_error(filename, root.len()));
    }
    let version = field(&root, "version").expect("checked above");
    if !matches!(version, YamlValue::Number(number) if number.as_i64() == Some(DOCUMENT_VERSION)) {
        return Err(CredentialsError::new(
            codes::INVALID_DOCUMENT,
            format!(
                "credentials-local: {filename} declares version {}; this build reads version {DOCUMENT_VERSION}",
                json_display(version)
            ),
        ));
    }
    let refs = parse_refs(field(&root, "refs"), filename)?;
    let records = parse_records(field(&root, "records"), filename)?;
    let ignored_keys = root
        .keys()
        .filter_map(|key| match key {
            YamlValue::String(name) if !matches!(name.as_str(), "version" | "refs" | "records") => {
                Some(name.clone())
            }
            _ => None,
        })
        .collect();
    Ok(CredentialsDocument {
        root,
        refs,
        records,
        ignored_keys,
    })
}

/// Render the version-1 layout for a pre-release flat document, or `None` for
/// anything else.
///
/// The flat layout is recognized exactly — a non-empty top-level mapping of
/// addressable reference names to non-empty string scalars, with no `version`
/// key and no document directives — and the rewrite nests the original lines
/// verbatim under `refs:` at two spaces' indent, so comments, blank lines, and
/// each value's spelling survive byte for byte.
#[must_use]
pub fn render_flat_layout_migration(text: &str) -> Option<String> {
    let parsed: YamlValue = serde_yaml_ng::from_str(text).ok()?;
    let YamlValue::Mapping(flat) = parsed else {
        return None;
    };
    if flat.is_empty() {
        return None;
    }
    for line in text.split('\n') {
        // A directive or document marker would not survive being indented into
        // the `refs:` block; no shipped writer ever emitted one here.
        if line.starts_with('%') || line.starts_with("---") || line.starts_with("...") {
            return None;
        }
    }
    for (key, value) in &flat {
        let YamlValue::String(name) = key else {
            return None;
        };
        if name == "version" || CredentialRef::parse(name).is_err() {
            return None;
        }
        match value {
            YamlValue::String(value) if !value.is_empty() => {}
            _ => return None,
        }
    }
    let body = text
        .split('\n')
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("  {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let suffix = if text.ends_with('\n') { "" } else { "\n" };
    Some(format!(
        "version: {DOCUMENT_VERSION}\nrefs:\n{body}{suffix}"
    ))
}

/// The oracle's pre-release-layout diagnostic, naming the entry count.
fn flat_layout_error(filename: &str, entries: usize) -> CredentialsError {
    let noun = if entries == 1 { "entry" } else { "entries" };
    CredentialsError::new(
        codes::INVALID_DOCUMENT,
        format!(
            "credentials-local: {filename} uses the pre-release flat layout. Add `version: {DOCUMENT_VERSION}` and nest the existing {entries} {noun} under `refs:`. No values need to change."
        ),
    )
}

/// Parse the YAML text, reporting only the error class and position.
fn parse_yaml(text: &str, filename: &str) -> Result<YamlValue, CredentialsError> {
    serde_yaml_ng::from_str(text).map_err(|error| yaml_error(filename, &error))
}

/// Describe one YAML parse failure without quoting the source: the parser's own
/// message can embed the offending line, which in this document is a secret.
fn yaml_error(filename: &str, error: &serde_yaml_ng::Error) -> CredentialsError {
    let classified = classify_yaml_error(&error.to_string());
    let at = match error.location() {
        Some(location) => format!(" at line {}, column {}", location.line(), location.column()),
        None => String::new(),
    };
    CredentialsError::new(
        codes::INVALID_DOCUMENT,
        format!("credentials-local: invalid document at {filename}: {classified}{at}"),
    )
}

/// Map the parser's wording onto a fixed error class, so no parser text — which
/// may quote a value — reaches a diagnostic.
fn classify_yaml_error(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("duplicate entry") {
        "DUPLICATE_KEY"
    } else if lower.contains("unexpected end of stream") {
        "UNEXPECTED_END_OF_STREAM"
    } else if lower.contains("recursion") {
        "RECURSION_LIMIT"
    } else if lower.contains("while scanning") || lower.contains("while parsing") {
        "BAD_SCALAR"
    } else {
        "PARSE_ERROR"
    }
}

/// Admit a `refs` section: POSIX-identifier keys over non-empty string values.
fn parse_refs(
    section: Option<&YamlValue>,
    filename: &str,
) -> Result<IndexMap<String, String>, CredentialsError> {
    let empty = Mapping::new();
    let mapping = as_section(section, "refs", filename)?.unwrap_or(&empty);
    let mut entries = IndexMap::new();
    for (key, value) in mapping {
        let name = yaml_key_text(key);
        // credentialRef rejects anything that is not a POSIX identifier, which
        // is exactly the constraint a stored reference must satisfy.
        CredentialRef::parse(&name)?;
        // The key name is quoted, never the value: a wrong-typed entry is still
        // a secret the user meant to store.
        match value {
            YamlValue::String(value) => {
                if value.is_empty() {
                    return Err(CredentialsError::new(
                        codes::EMPTY_VALUE,
                        format!(
                            "credentials-local: the value for \"{name}\" in {filename} is empty; remove the key instead"
                        ),
                    ));
                }
                entries.insert(name, value.clone());
            }
            _ => {
                return Err(CredentialsError::new(
                    codes::INVALID_DOCUMENT,
                    format!(
                        "credentials-local: the value for \"{name}\" in {filename} must be a string"
                    ),
                ));
            }
        }
    }
    Ok(entries)
}

/// Admit a `records` section: `<scope>/<id>` keys over tagged record mappings.
fn parse_records(
    section: Option<&YamlValue>,
    filename: &str,
) -> Result<IndexMap<String, CredentialRecord>, CredentialsError> {
    let empty = Mapping::new();
    let mapping = as_section(section, "records", filename)?.unwrap_or(&empty);
    let mut entries = IndexMap::new();
    for (key, value) in mapping {
        let name = yaml_key_text(key);
        CredentialKey::parse(&name)?;
        entries.insert(name.clone(), parse_record(&name, value, filename)?);
    }
    Ok(entries)
}

/// One section of the document as a plain mapping; absent and null both mean empty.
fn as_section<'a>(
    section: Option<&'a YamlValue>,
    name: &str,
    filename: &str,
) -> Result<Option<&'a Mapping>, CredentialsError> {
    match section {
        None | Some(YamlValue::Null) => Ok(None),
        Some(YamlValue::Mapping(mapping)) => Ok(Some(mapping)),
        Some(_) => Err(CredentialsError::new(
            codes::INVALID_DOCUMENT,
            format!("credentials-local: \"{name}\" in {filename} must be a mapping"),
        )),
    }
}

/// Admit one record entry, rejecting an unknown tag or field rather than dropping it.
fn parse_record(
    key: &str,
    value: &YamlValue,
    filename: &str,
) -> Result<CredentialRecord, CredentialsError> {
    let YamlValue::Mapping(fields) = value else {
        return Err(invalid_record(format!(
            "credentials-local: record \"{key}\" in {filename} must be a mapping"
        )));
    };
    match field(fields, "kind") {
        Some(YamlValue::String(kind)) if kind == "api-key" => {
            assert_fields(key, fields, &["kind", "key", "env"], filename)?;
            let api_key = match field(fields, "key") {
                None => None,
                Some(YamlValue::String(value)) if !value.is_empty() => Some(value.clone()),
                Some(_) => {
                    return Err(invalid_record(format!(
                        "credentials-local: record \"{key}\" in {filename} has a non-string or empty key"
                    )));
                }
            };
            let env = parse_record_env(key, field(fields, "env"), filename)?;
            Ok(CredentialRecord::api_key(api_key, env))
        }
        Some(YamlValue::String(kind)) if kind == "grant" => {
            assert_fields(key, fields, &["kind", "payload"], filename)?;
            let Some(payload) = field(fields, "payload") else {
                return Err(invalid_record(format!(
                    "credentials-local: record \"{key}\" in {filename} has no payload"
                )));
            };
            let payload =
                yaml_to_json(&format!("record \"{key}\" payload in {filename}"), payload)?;
            Ok(CredentialRecord::grant(payload))
        }
        Some(other) => Err(invalid_record(format!(
            "credentials-local: record \"{key}\" in {filename} has unknown kind {}",
            json_display(other)
        ))),
        None => Err(invalid_record(format!(
            "credentials-local: record \"{key}\" in {filename} has no kind"
        ))),
    }
}

/// Reject a field the tag does not define, so a typo is not silently dropped.
fn assert_fields(
    key: &str,
    fields: &Mapping,
    allowed: &[&str],
    filename: &str,
) -> Result<(), CredentialsError> {
    for field in fields.keys() {
        let name = yaml_key_text(field);
        if allowed.contains(&name.as_str()) {
            continue;
        }
        return Err(invalid_record(format!(
            "credentials-local: record \"{key}\" in {filename} has unknown field \"{name}\""
        )));
    }
    Ok(())
}

/// Admit an api-key record's provider environment: POSIX names over non-empty strings.
fn parse_record_env(
    key: &str,
    env: Option<&YamlValue>,
    filename: &str,
) -> Result<Option<std::collections::BTreeMap<String, String>>, CredentialsError> {
    let Some(env) = env else {
        return Ok(None);
    };
    let YamlValue::Mapping(entries) = env else {
        return Err(invalid_record(format!(
            "credentials-local: record \"{key}\" in {filename} has a non-mapping env"
        )));
    };
    let mut parsed = std::collections::BTreeMap::new();
    for (name, value) in entries {
        let name = yaml_key_text(name);
        CredentialRef::parse(&name)?;
        match value {
            YamlValue::String(value) if !value.is_empty() => {
                parsed.insert(name, value.clone());
            }
            _ => {
                return Err(invalid_record(format!(
                    "credentials-local: record \"{key}\" env \"{name}\" in {filename} must be a non-empty string"
                )));
            }
        }
    }
    Ok(Some(parsed))
}

/// Reject a payload that cannot survive a JSON round trip, on the way in and on
/// the way out. Neither the value nor any nested value is quoted in a diagnostic.
fn yaml_to_json(where_: &str, value: &YamlValue) -> Result<JsonValue, CredentialsError> {
    match value {
        YamlValue::Null => Ok(JsonValue::Null),
        YamlValue::Bool(flag) => Ok(JsonValue::Bool(*flag)),
        YamlValue::Number(number) => number_to_json(where_, number),
        YamlValue::String(text) => Ok(JsonValue::String(text.clone())),
        YamlValue::Sequence(items) => {
            let mut converted = Vec::with_capacity(items.len());
            for item in items {
                converted.push(yaml_to_json(where_, item)?);
            }
            Ok(JsonValue::Array(converted))
        }
        YamlValue::Mapping(entries) => {
            let mut converted = JsonMap::new();
            for (key, value) in entries {
                let YamlValue::String(key) = key else {
                    return Err(not_representable(where_));
                };
                converted.insert(key.clone(), yaml_to_json(where_, value)?);
            }
            Ok(JsonValue::Object(converted))
        }
        YamlValue::Tagged(_) => Err(not_representable(where_)),
    }
}

/// Convert one YAML number, refusing the values JSON has none for.
fn number_to_json(where_: &str, number: &YamlNumber) -> Result<JsonValue, CredentialsError> {
    if let Some(value) = number.as_i64() {
        return Ok(JsonValue::from(value));
    }
    if let Some(value) = number.as_u64() {
        return Ok(JsonValue::from(value));
    }
    let Some(value) = number.as_f64() else {
        return Err(not_representable(where_));
    };
    if !value.is_finite() {
        return Err(invalid_record(format!(
            "credentials-local: {where_} holds a non-finite number"
        )));
    }
    serde_json::Number::from_f64(value)
        .map(JsonValue::Number)
        .ok_or_else(|| not_representable(where_))
}

/// The refusal for a YAML value JSON cannot spell.
fn not_representable(where_: &str) -> CredentialsError {
    invalid_record(format!(
        "credentials-local: {where_} holds a value JSON cannot represent"
    ))
}

/// Build the record failure for a document that cannot be read back.
fn invalid_record(message: String) -> CredentialsError {
    CredentialsError::new(codes::INVALID_RECORD, message)
}

/// Convert one JSON value into its YAML spelling.
#[must_use]
pub fn json_to_yaml(value: &JsonValue) -> YamlValue {
    match value {
        JsonValue::Null => YamlValue::Null,
        JsonValue::Bool(flag) => YamlValue::Bool(*flag),
        JsonValue::Number(number) => {
            if let Some(value) = number.as_i64() {
                YamlValue::Number(value.into())
            } else if let Some(value) = number.as_u64() {
                YamlValue::Number(value.into())
            } else {
                YamlValue::Number(number.as_f64().unwrap_or_default().into())
            }
        }
        JsonValue::String(text) => YamlValue::String(text.clone()),
        JsonValue::Array(items) => YamlValue::Sequence(items.iter().map(json_to_yaml).collect()),
        JsonValue::Object(entries) => YamlValue::Mapping(
            entries
                .iter()
                .map(|(key, value)| (YamlValue::String(key.clone()), json_to_yaml(value)))
                .collect(),
        ),
    }
}

impl CredentialsDocument {
    /// A fresh document carrying only this build's version stamp.
    #[must_use]
    pub fn new_empty() -> Self {
        let mut root = Mapping::new();
        root.insert(
            YamlValue::String("version".to_owned()),
            YamlValue::Number(DOCUMENT_VERSION.into()),
        );
        Self {
            root,
            refs: IndexMap::new(),
            records: IndexMap::new(),
            ignored_keys: Vec::new(),
        }
    }

    /// Set one reference's stored value.
    pub fn set_ref(&mut self, name: &str, value: &str) {
        let section = self.section_mut("refs");
        section.insert(
            YamlValue::String(name.to_owned()),
            YamlValue::String(value.to_owned()),
        );
    }

    /// Delete one reference; returns whether it was stored.
    pub fn remove_ref(&mut self, name: &str) -> bool {
        self.section_mut("refs")
            .remove(YamlValue::String(name.to_owned()))
            .is_some()
    }

    /// Replace one record wholesale.
    pub fn set_record(&mut self, key: &str, record: &CredentialRecord) {
        let section = self.section_mut("records");
        section.insert(YamlValue::String(key.to_owned()), record_to_yaml(record));
    }

    /// Delete one record; returns whether it was stored.
    pub fn remove_record(&mut self, key: &str) -> bool {
        self.section_mut("records")
            .remove(YamlValue::String(key.to_owned()))
            .is_some()
    }

    /// The document's next text.
    ///
    /// # Errors
    ///
    /// Fails only when the YAML emitter itself refuses the tree, which a parsed
    /// document never triggers.
    pub fn render(&mut self) -> Result<String, CredentialsError> {
        self.canonicalize();
        serde_yaml_ng::to_string(&YamlValue::Mapping(self.root.clone())).map_err(|error| {
            CredentialsError::new(
                codes::INVALID_DOCUMENT,
                format!("credentials-local: cannot render the credentials document: {error}"),
            )
        })
    }

    /// The mutable mapping of one section, created on demand.
    fn section_mut(&mut self, name: &str) -> &mut Mapping {
        let key = YamlValue::String(name.to_owned());
        if !matches!(self.root.get(&key), Some(YamlValue::Mapping(_))) {
            self.root
                .insert(key.clone(), YamlValue::Mapping(Mapping::new()));
        }
        match self.root.get_mut(&key) {
            Some(YamlValue::Mapping(mapping)) => mapping,
            _ => unreachable!("a mapping was just inserted"),
        }
    }

    /// Stamp the version first, as every oracle write does.
    fn canonicalize(&mut self) {
        let version_key = YamlValue::String("version".to_owned());
        let version = self
            .root
            .get(&version_key)
            .cloned()
            .unwrap_or(YamlValue::Number(DOCUMENT_VERSION.into()));
        let mut ordered = Mapping::new();
        ordered.insert(version_key.clone(), version);
        for (key, value) in std::mem::take(&mut self.root) {
            if key == version_key {
                continue;
            }
            ordered.insert(key, value);
        }
        self.root = ordered;
    }
}

/// Render one record as the document stores it.
fn record_to_yaml(record: &CredentialRecord) -> YamlValue {
    let mut fields = Mapping::new();
    fields.insert(
        YamlValue::String("kind".to_owned()),
        YamlValue::String(record.kind().as_tag().to_owned()),
    );
    match record {
        CredentialRecord::ApiKey { key, env } => {
            if let Some(key) = key {
                fields.insert(
                    YamlValue::String("key".to_owned()),
                    YamlValue::String(key.clone()),
                );
            }
            if let Some(env) = env {
                let mut entries = Mapping::new();
                for (name, value) in env {
                    entries.insert(
                        YamlValue::String(name.clone()),
                        YamlValue::String(value.clone()),
                    );
                }
                fields.insert(
                    YamlValue::String("env".to_owned()),
                    YamlValue::Mapping(entries),
                );
            }
        }
        CredentialRecord::Grant { payload } => {
            fields.insert(
                YamlValue::String("payload".to_owned()),
                json_to_yaml(payload),
            );
        }
    }
    YamlValue::Mapping(fields)
}

/// Read one field from a mapping.
fn field<'a>(mapping: &'a Mapping, name: &str) -> Option<&'a YamlValue> {
    mapping.get(YamlValue::String(name.to_owned()))
}

/// The text a mapping key is addressed by; the oracle stringifies non-scalar keys.
fn yaml_key_text(key: &YamlValue) -> String {
    match key {
        YamlValue::String(name) => name.clone(),
        other => json_display(other),
    }
}

/// A JSON-shaped rendering of one YAML value for a diagnostic, never a secret
/// position: only key names, tags, and numbers reach this path.
fn json_display(value: &YamlValue) -> String {
    match yaml_to_json("value", value) {
        Ok(json) => serde_json::to_string(&json).unwrap_or_else(|_| "?".to_owned()),
        Err(_) => "?".to_owned(),
    }
}
