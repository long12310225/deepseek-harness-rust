//! Structural secret redaction for settings values.
//!
//! Port of `packages/settings/settings/src/redact.ts`. A `role('secret')` field
//! is removed from a value before it crosses a wire boundary, and the walker
//! records every schema-declared secret position together with whether it
//! currently holds a value, so a configuration surface can render a write-only
//! input without ever receiving the secret itself.
//!
//! The walk mirrors the oracle exactly: object properties are always visited
//! (an unset secret slot still exists, so a form knows it is there), while dict
//! entries and array items are visited only where the value has them. Union and
//! intersection branches are visited in order over the accumulated value, so a
//! field any branch declares secret is removed. Malformed container values pass
//! through untouched, and the input is never mutated.

use serde_json::{Map as JsonMap, Value};

use crate::schema::{Schema, SchemaKind, SchemaRole};

/// One schema-declared secret position inside a redacted value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedactedSecret {
    /// Path from the section root to the removed field, concrete dict keys and
    /// array indexes included.
    pub path: Vec<String>,
    /// Whether the field held a value before redaction.
    pub set: bool,
}

/// A value with every secret field removed, plus the removal record.
#[derive(Clone, Debug, PartialEq)]
pub struct RedactedValue {
    /// Detached copy of the input with secret fields absent.
    pub value: Option<Value>,
    /// Every reachable secret position, in walk order and deduplicated.
    pub secrets: Vec<RedactedSecret>,
}

/// Remove every secret field a schema declares from a value.
#[must_use]
pub fn redact_secrets(schema: &Schema, value: Option<&Value>) -> RedactedValue {
    let mut secrets = Vec::new();
    let mut path = Vec::new();
    let stripped = walk(Some(schema), value, &mut path, &mut secrets);
    RedactedValue {
        value: stripped,
        secrets: merge_positions(secrets),
    }
}

/// Collapse repeated positions, keeping the first one's order and OR-ing `set`.
fn merge_positions(secrets: Vec<RedactedSecret>) -> Vec<RedactedSecret> {
    let mut positions: Vec<RedactedSecret> = Vec::new();
    for secret in secrets {
        match positions
            .iter_mut()
            .find(|existing| existing.path == secret.path)
        {
            Some(existing) => existing.set = existing.set || secret.set,
            None => positions.push(secret),
        }
    }
    positions
}

/// Walk one node, or keep the value when no schema describes it.
fn walk(
    node: Option<&Schema>,
    value: Option<&Value>,
    path: &mut Vec<String>,
    secrets: &mut Vec<RedactedSecret>,
) -> Option<Value> {
    let Some(node) = node else {
        return value.cloned();
    };
    if node.meta.role == Some(SchemaRole::Secret) {
        secrets.push(RedactedSecret {
            path: path.clone(),
            set: value.is_some(),
        });
        return None;
    }
    match &node.kind {
        SchemaKind::Object(properties) => {
            let source = value.and_then(Value::as_object);
            let mut rebuilt = JsonMap::new();
            if let Some(source) = source {
                for (key, entry) in source {
                    if properties.contains_key(key) {
                        continue;
                    }
                    rebuilt.insert(key.clone(), entry.clone());
                }
            }
            for (key, child) in properties {
                path.push(key.clone());
                let stripped = walk(
                    Some(child),
                    source.and_then(|source| source.get(key)),
                    path,
                    secrets,
                );
                path.pop();
                if let Some(stripped) = stripped {
                    rebuilt.insert(key.clone(), stripped);
                }
            }
            if source.is_none() && rebuilt.is_empty() {
                value.cloned()
            } else {
                Some(Value::Object(rebuilt))
            }
        }
        SchemaKind::Dict(inner) => {
            let Some(source) = value.and_then(Value::as_object) else {
                return value.cloned();
            };
            let mut rebuilt = JsonMap::new();
            for (key, entry) in source {
                path.push(key.clone());
                let stripped = walk(Some(inner), Some(entry), path, secrets);
                path.pop();
                if let Some(stripped) = stripped {
                    rebuilt.insert(key.clone(), stripped);
                }
            }
            Some(Value::Object(rebuilt))
        }
        SchemaKind::Array(inner) => {
            let Some(items) = value.and_then(Value::as_array) else {
                return value.cloned();
            };
            let mut rebuilt = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                path.push(index.to_string());
                let stripped = walk(Some(inner), Some(item), path, secrets);
                path.pop();
                rebuilt.push(stripped.unwrap_or(Value::Null));
            }
            Some(Value::Array(rebuilt))
        }
        SchemaKind::Union(branches) | SchemaKind::Intersect(branches) => {
            let mut current = value.cloned();
            for branch in branches {
                current = walk(Some(branch), current.as_ref(), path, secrets);
            }
            current
        }
        SchemaKind::Transform(inner) => walk(Some(inner), value, path, secrets),
        SchemaKind::Any
        | SchemaKind::String
        | SchemaKind::Number { .. }
        | SchemaKind::Boolean
        | SchemaKind::Literal(_) => value.cloned(),
    }
}
