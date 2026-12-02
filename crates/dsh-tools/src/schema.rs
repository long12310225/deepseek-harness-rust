//! Enforced JSON Schema subset shared by tools and model-facing declarations.
//!
//! The subset accepts any JSON root, annotation-only schemas, one scalar
//! `type`, object `properties`/`required`/boolean `additionalProperties`,
//! array `items`, scalar `enum`/`const`, and exactly-one `oneOf` with at least
//! two branches. Unsupported keywords reject instead of being ignored.

use serde_json::{Map, Value};
use std::collections::HashSet;

const CONSTRAINT_KEYWORDS: &[&str] = &[
    "type",
    "oneOf",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
];
const ANNOTATION_KEYWORDS: &[&str] = &["description", "title", "default", "examples"];
const ONE_OF_SIBLINGS: &[&str] = &[
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
];
const SCHEMA_TYPES: &[&str] = &[
    "object", "array", "string", "number", "integer", "boolean", "null",
];

/// Assert that `schema` is inside the enforced subset.
pub fn assert_supported_json_schema(schema: &Value) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    check_schema(schema, "$", 0, &mut violations);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn check_schema(node: &Value, path: &str, depth: usize, violations: &mut Vec<String>) {
    if depth > 128 {
        violations.push(format!("{path} is nested too deeply"));
        return;
    }
    let Some(object) = node.as_object() else {
        violations.push(format!("{path} must be a schema object"));
        return;
    };
    for key in object.keys() {
        if !CONSTRAINT_KEYWORDS.contains(&key.as_str())
            && !ANNOTATION_KEYWORDS.contains(&key.as_str())
        {
            violations.push(format!("{path}.{key} is not a supported keyword"));
        }
    }
    let kind = object.get("type").and_then(Value::as_str);
    if let Some(kind) = kind {
        if !SCHEMA_TYPES.contains(&kind) {
            violations.push(format!(
                "{path}.type must be one of {}",
                SCHEMA_TYPES.join(", ")
            ));
        }
    } else if !object.contains_key("oneOf") && object.is_empty() {
        // An empty schema accepts any JSON value.
    }

    if let Some(one_of) = object.get("oneOf") {
        let Some(branches) = one_of.as_array() else {
            violations.push(format!("{path}.oneOf must be an array"));
            return;
        };
        if branches.len() < 2 {
            violations.push(format!("{path}.oneOf requires at least two branches"));
        }
        for sibling in ONE_OF_SIBLINGS {
            if object.contains_key(*sibling) {
                violations.push(format!("{path}.{sibling} is not supported beside oneOf"));
            }
        }
        for (index, branch) in branches.iter().enumerate() {
            check_schema(
                branch,
                &format!("{path}.oneOf[{index}]"),
                depth + 1,
                violations,
            );
        }
    }

    if let Some(properties) = object.get("properties") {
        if kind != Some("object") {
            violations.push(format!(
                "{path}.properties is only supported on object schemas"
            ));
        }
        let Some(properties) = properties.as_object() else {
            violations.push(format!("{path}.properties must be an object"));
            return;
        };
        for (name, property) in properties {
            check_schema(
                property,
                &format!("{path}.properties.{name}"),
                depth + 1,
                violations,
            );
        }
        if let Some(required) = object.get("required") {
            let Some(required) = required.as_array() else {
                violations.push(format!("{path}.required must be an array of strings"));
                return;
            };
            for name in required {
                let Some(name) = name.as_str() else {
                    violations.push(format!("{path}.required members must be strings"));
                    continue;
                };
                if !properties.contains_key(name) {
                    violations.push(format!(
                        "{path}.required names {name:?} which is not in properties"
                    ));
                }
            }
        }
    }
    if object.contains_key("required") && object.get("properties").is_none() {
        violations.push(format!("{path}.required requires properties"));
    }
    if let Some(additional) = object.get("additionalProperties") {
        if !additional.is_boolean() {
            violations.push(format!("{path}.additionalProperties must be a boolean"));
        }
        if kind != Some("object") {
            violations.push(format!(
                "{path}.additionalProperties is only supported on object schemas"
            ));
        }
    }
    if let Some(items) = object.get("items") {
        if kind != Some("array") {
            violations.push(format!("{path}.items is only supported on array schemas"));
        }
        check_schema(items, &format!("{path}.items"), depth + 1, violations);
    }
    if let Some(values) = object.get("enum") {
        if matches!(kind, Some("object" | "array")) {
            violations.push(format!("{path}.enum requires a scalar type"));
        }
        let Some(values) = values.as_array() else {
            violations.push(format!("{path}.enum must be an array"));
            return;
        };
        for (index, value) in values.iter().enumerate() {
            if !value.is_string() && !value.is_number() && !value.is_boolean() && !value.is_null() {
                violations.push(format!("{path}.enum[{index}] must be a scalar"));
            }
        }
    }
    if let Some(constant) = object.get("const") {
        if matches!(kind, Some("object" | "array")) {
            violations.push(format!("{path}.const requires a scalar type"));
        }
        if !constant.is_string()
            && !constant.is_number()
            && !constant.is_boolean()
            && !constant.is_null()
        {
            violations.push(format!("{path}.const must be a scalar"));
        }
    }
    if let Some(default) = object.get("default") {
        if !default.is_null()
            && !default.is_string()
            && !default.is_number()
            && !default.is_boolean()
            && !default.is_array()
            && !default.is_object()
        {
            violations.push(format!("{path}.default must be lossless JSON"));
        }
    }
}

/// Validate `value` against a supported schema.
pub fn validate_json_schema_value(schema: &Value, value: &Value) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    validate(schema, value, "$", 0, &mut violations);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn validate(schema: &Value, value: &Value, path: &str, depth: usize, violations: &mut Vec<String>) {
    if depth > 128 {
        violations.push(format!("{path} is nested too deeply"));
        return;
    }
    let Some(object) = schema.as_object() else {
        violations.push(format!("{path} schema must be an object"));
        return;
    };
    if let Some(one_of) = object.get("oneOf").and_then(Value::as_array) {
        let mut matches = 0usize;
        for branch in one_of {
            let mut branch_violations = Vec::new();
            validate(branch, value, path, depth + 1, &mut branch_violations);
            if branch_violations.is_empty() {
                matches += 1;
            }
        }
        if matches != 1 {
            violations.push(format!(
                "{path} must match exactly one oneOf branch (matched {matches})"
            ));
        }
        return;
    }
    if let Some(kind) = object.get("type").and_then(Value::as_str) {
        let matches = match kind {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => false,
        };
        if !matches {
            violations.push(format!("{path} must be of type {kind}"));
            return;
        }
    }
    if let Some(values) = object.get("enum").and_then(Value::as_array) {
        if !values.iter().any(|candidate| candidate == value) {
            violations.push(format!("{path} must be one of the enum values"));
        }
    }
    if let Some(constant) = object.get("const") {
        if constant != value {
            violations.push(format!("{path} must equal the const value"));
        }
    }
    if let Some(properties) = object.get("properties").and_then(Value::as_object) {
        let value_object = value.as_object();
        if let Some(required) = object.get("required").and_then(Value::as_array) {
            for name in required {
                let Some(name) = name.as_str() else {
                    continue;
                };
                if value_object.is_none_or(|object| !object.contains_key(name)) {
                    violations.push(format!("{path}.{name} is required"));
                }
            }
        }
        if let Some(value_object) = value_object {
            for (name, property) in properties {
                if let Some(property_value) = value_object.get(name) {
                    validate(
                        property,
                        property_value,
                        &format!("{path}.{name}"),
                        depth + 1,
                        violations,
                    );
                }
            }
            if object.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
                for key in value_object.keys() {
                    if !properties.contains_key(key) {
                        violations.push(format!("{path}.{key} is not allowed"));
                    }
                }
            }
        }
    }
    if let Some(items) = object.get("items") {
        if let Some(array) = value.as_array() {
            for (index, item) in array.iter().enumerate() {
                validate(
                    items,
                    item,
                    &format!("{path}[{index}]"),
                    depth + 1,
                    violations,
                );
            }
        }
    }
}

/// Assert an object-rooted schema and return it.
pub fn assert_object_json_schema(schema: &Value) -> Result<(), Vec<String>> {
    assert_supported_json_schema(schema)?;
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return Err(vec!["$ must be an object schema".to_owned()]);
    }
    Ok(())
}

/// Collect duplicate names, useful for registry composition.
pub fn duplicate_names(names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut duplicates = Vec::new();
    for name in names {
        if !seen.insert(name) {
            duplicates.push(name.clone());
        }
    }
    duplicates
}

/// Build a closed object schema from property schemas.
#[must_use]
pub fn object_schema(properties: &[(&str, Value)], required: &[&str]) -> Value {
    let mut property_map = Map::new();
    for (name, schema) in properties {
        property_map.insert((*name).to_owned(), schema.clone());
    }
    let mut object = Map::new();
    object.insert("type".to_owned(), Value::String("object".to_owned()));
    object.insert("properties".to_owned(), Value::Object(property_map));
    object.insert(
        "required".to_owned(),
        Value::Array(
            required
                .iter()
                .map(|name| Value::String((*name).to_owned()))
                .collect(),
        ),
    );
    object.insert("additionalProperties".to_owned(), Value::Bool(false));
    Value::Object(object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_supported_schema() {
        let schema = json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "file"},
                "mode": {"oneOf": [{"const": "read"}, {"const": "write"}]},
                "lines": {"type": "array", "items": {"type": "integer"}}
            },
            "required": ["path"],
            "additionalProperties": false
        });
        assert_supported_json_schema(&schema).expect("supported");
    }

    #[test]
    fn rejects_unsupported_combinations() {
        let one_branch = json!({"oneOf": [{"type": "string"}]});
        assert!(assert_supported_json_schema(&one_branch).is_err());
        let sibling = json!({"oneOf": [{"type": "string"}, {"type": "number"}], "enum": ["a"]});
        assert!(assert_supported_json_schema(&sibling).is_err());
        let bad_additional = json!({"type": "object", "additionalProperties": {}});
        assert!(assert_supported_json_schema(&bad_additional).is_err());
        let unknown = json!({"type": "string", "format": "date"});
        assert!(assert_supported_json_schema(&unknown).is_err());
    }

    #[test]
    fn validates_object_and_one_of() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "kind": {"oneOf": [{"const": "a"}, {"const": "b"}]}
            },
            "required": ["name", "kind"],
            "additionalProperties": false
        });
        assert!(validate_json_schema_value(&schema, &json!({"name": "x", "kind": "a"})).is_ok());
        assert!(validate_json_schema_value(&schema, &json!({"name": "x", "kind": "c"})).is_err());
        assert!(
            validate_json_schema_value(&schema, &json!({"name": "x", "kind": "a", "z": 1}))
                .is_err()
        );
        assert!(validate_json_schema_value(&schema, &json!({"kind": "a"})).is_err());
    }
}
