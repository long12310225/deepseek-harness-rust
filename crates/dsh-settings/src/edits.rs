//! Path-addressed edits over a namespace's user section.
//!
//! Port of the edit half of `packages/settings/settings/src/index.ts`: the
//! `copyJsonShaped`, `mergeLayers`, `applyPathOp`, and `validatePaths` rules.
//!
//! Path mutation exists for a caller holding an INCOMPLETE view of the section:
//! a configuration UI reads the redacted descriptor, which by construction never
//! received the secret fields, so it can name the field it means without
//! restating the section. A wholesale `replace` rebuilt from a redacted document
//! would silently delete every secret the wire never returned.

use serde_json::Value;

use crate::error::{SettingsError, codes};
use crate::schema::{Schema, SchemaKind, is_volatile_path};

/// Detach and validate one write input before persistence.
///
/// The oracle also rejects non-finite numbers, cycles, and non-JSON object
/// prototypes here; a `serde_json::Value` cannot carry any of them, so the type
/// enforces those rules at the boundary and only the root check remains.
///
/// # Errors
///
/// Fails with the oracle's `Config $ contains a non-plain root` text when the
/// input is not a JSON object.
pub fn clone_json_shaped(value: &Value) -> Result<Value, SettingsError> {
    if !value.is_object() {
        return Err(SettingsError::new(
            codes::INVALID_INPUT,
            "Config $ contains a non-plain root",
        ));
    }
    Ok(value.clone())
}

/// Apply one mutation to the current section, resolving `unset` against the
/// inherited layer the way the oracle's `mutate` does.
///
/// # Errors
///
/// Propagates the path-op failures.
pub fn apply_mutation(
    current: &Value,
    base: &Value,
    op: &SettingsPathOpRef<'_>,
    schema: &Schema,
) -> Result<Value, SettingsError> {
    if matches!(op, SettingsPathOpRef::Set { .. }) {
        return apply_path_op(current, op, schema);
    }
    let parent = parent_of(current, op.path());
    if matches!(parent, Some(Value::Array(_))) {
        return apply_path_op(current, op, schema);
    }
    let inherited = descendant(base, op.path(), true).cloned();
    match inherited {
        Some(restored) => {
            // The base layer still supplies the value, so the edit restores it
            // rather than deleting the key outright.
            apply_path_op(
                current,
                &SettingsPathOpRef::Set {
                    path: op.path(),
                    value: &restored,
                },
                schema,
            )
        }
        None => apply_path_op(current, op, schema),
    }
}

/// A borrowed view of one path edit, so callers need not clone values.
#[derive(Clone, Copy, Debug)]
pub enum SettingsPathOpRef<'a> {
    /// Write the value at the path.
    Set {
        /// Path from the section root.
        path: &'a [String],
        /// The value to write.
        value: &'a Value,
    },
    /// Remove the value at the path.
    Unset {
        /// Path from the section root.
        path: &'a [String],
    },
}

impl<'a> SettingsPathOpRef<'a> {
    /// The path this op addresses.
    #[must_use]
    pub fn path(&self) -> &'a [String] {
        match self {
            Self::Set { path, .. } | Self::Unset { path } => path,
        }
    }
}

/// Apply one path op to a detached section, returning the next section.
///
/// # Errors
///
/// Fails with the oracle's `Config array index "<head>" is out of range` text
/// for an invalid array index, and `Config root must be a plain object` when the
/// op would leave a non-object root.
pub fn apply_path_op(
    section: &Value,
    op: &SettingsPathOpRef<'_>,
    schema: &Schema,
) -> Result<Value, SettingsError> {
    match edit(Some(section), op.path(), Some(schema), op)? {
        Some(value) if value.is_object() => Ok(value),
        _ => Err(SettingsError::new(
            codes::INVALID_INPUT,
            "Config root must be a plain object",
        )),
    }
}

/// Apply one edit at one path.
fn edit(
    input: Option<&Value>,
    path: &[String],
    node: Option<&Schema>,
    op: &SettingsPathOpRef<'_>,
) -> Result<Option<Value>, SettingsError> {
    let Some((head, rest)) = path.split_first() else {
        return Ok(match op {
            SettingsPathOpRef::Set { value, .. } => Some((*value).clone()),
            SettingsPathOpRef::Unset { .. } => None,
        });
    };
    let value = input
        .cloned()
        .or_else(|| node.and_then(|node| node.meta.default.clone()));
    if let Some(Value::Array(items)) = &value {
        let valid = is_array_index(head);
        let index = head.parse::<usize>().ok();
        let out_of_range = match index {
            None => true,
            Some(index) => {
                index > items.len()
                    || (index == items.len()
                        && (!rest.is_empty() || matches!(op, SettingsPathOpRef::Unset { .. })))
            }
        };
        if !valid || out_of_range {
            return Err(SettingsError::new(
                codes::INVALID_INPUT,
                format!("Config array index \"{head}\" is out of range"),
            ));
        }
        let index = index.expect("a valid index");
        let mut result = items.clone();
        if rest.is_empty() && matches!(op, SettingsPathOpRef::Unset { .. }) {
            result.remove(index);
        } else {
            let child = edit(
                items.get(index),
                rest,
                child_schema(node, head).as_ref(),
                op,
            )?;
            match child {
                Some(child) if index == result.len() => result.push(child),
                Some(child) => result[index] = child,
                None if index < result.len() => {
                    result.remove(index);
                }
                None => {}
            }
        }
        return Ok(Some(Value::Array(result)));
    }
    let mut result = value
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let child = edit(
        result.get(head),
        rest,
        child_schema(node, head).as_ref(),
        op,
    )?;
    match child {
        Some(child) => {
            result.insert(head.clone(), child);
        }
        None => {
            result.remove(head);
        }
    }
    Ok(Some(Value::Object(result)))
}

/// Whether a path segment is a canonical array index (`0` or no leading zero).
fn is_array_index(segment: &str) -> bool {
    !segment.is_empty()
        && segment.chars().all(|char| char.is_ascii_digit())
        && (segment == "0" || !segment.starts_with('0'))
}

/// Read one member of a plain object or array; `own` limits the read to own
/// properties.
fn member<'a>(node: Option<&'a Value>, key: &str, own: bool) -> Option<&'a Value> {
    match node? {
        Value::Object(map) => {
            if own && !map.contains_key(key) {
                None
            } else {
                map.get(key)
            }
        }
        Value::Array(items) => key.parse::<usize>().ok().and_then(|index| items.get(index)),
        _ => None,
    }
}

/// The container one path segment addresses.
fn parent_of<'a>(current: &'a Value, path: &[String]) -> Option<&'a Value> {
    descendant(current, &path[..path.len().saturating_sub(1)], false)
}

/// Walk `path` from `root`, reading one member per segment.
fn descendant<'a>(root: &'a Value, path: &[String], own: bool) -> Option<&'a Value> {
    let mut node = Some(root);
    for key in path {
        node = member(node, key, own);
    }
    node
}

/// The child schema one segment names: an object's property, else the node's
/// element schema.
fn child_schema(node: Option<&Schema>, key: &str) -> Option<Schema> {
    let node = node?;
    match &node.kind {
        SchemaKind::Object(properties) => properties.get(key).cloned(),
        SchemaKind::Array(inner) | SchemaKind::Dict(inner) | SchemaKind::Transform(inner) => {
            Some((**inner).clone())
        }
        _ => None,
    }
}

/// Reject a field path the schema does not declare volatile.
///
/// # Errors
///
/// Fails with the oracle's `Config field "<path>" is not volatile` text.
pub fn validate_paths(
    schema: &Schema,
    form: &Schema,
    value: &Value,
    path: &mut Vec<String>,
) -> Result<(), SettingsError> {
    let Some(entries) = value.as_object() else {
        return Ok(());
    };
    for (key, child) in entries {
        path.push(key.clone());
        if is_volatile_path(schema, path) {
            path.pop();
            continue;
        }
        let field = match &form.kind {
            SchemaKind::Object(properties) => properties.get(key).cloned(),
            _ => None,
        };
        if let (true, Some(field)) = (child.is_object(), field) {
            validate_paths(schema, &field, child, path)?;
            path.pop();
            continue;
        }
        return Err(not_volatile(path));
    }
    Ok(())
}

/// The refusal for a non-volatile field path.
#[must_use]
pub fn not_volatile(path: &[String]) -> SettingsError {
    SettingsError::new(
        codes::NOT_VOLATILE,
        format!("Config field \"{}\" is not volatile", path.join(".")),
    )
}
