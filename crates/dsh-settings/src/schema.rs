//! A small typed schema per settings namespace.
//!
//! The oracle derives its forms from schemastery (`@deepseek-ai/schemastery`)
//! instances attached to Cordis plugin entries. The port cannot load
//! schemastery, so this module models the parts the settings service actually
//! walks:
//!
//! - the node kinds `object`, `dict`, `array`, `union`, `intersect`,
//!   `transform`, `any`, and the scalar leaves, with `default`, `required`,
//!   `volatile`, and `role` metadata;
//! - [`volatile_form`] — the projection that keeps only fields whose nearest
//!   volatile ancestor makes them editable without remounting;
//! - [`project_form`] — projection of only schema-declared fields, keeping a
//!   whole `!!js` expression node instead of projecting into it;
//! - [`is_volatile_path`] — whether a path-addressed edit lies beneath a
//!   declared volatile node;
//! - [`resolve_config`] and [`validate_value`] — defaults resolution and the
//!   validation every write performs.
//!
//! Not ported, with the oracle behavior recorded: schemastery's runtime
//! instance semantics (a `Schema` callable that parses a value), and the
//! oracle's exact validation wording, which comes from schemastery. The port
//! words its own validation failures and reports them under
//! `SETTINGS_INVALID_VALUE`.

use indexmap::IndexMap;
use serde_json::{Map as JsonMap, Value};

use crate::error::{SettingsError, codes};
use crate::redact::redact_secrets;

/// A schema-declared field role the settings service treats specially.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaRole {
    /// The field holds a secret and is removed before crossing a wire boundary.
    Secret,
    /// The field names a credential reference.
    CredentialRef,
}

impl SchemaRole {
    /// The tag a schema envelope carries.
    #[must_use]
    pub fn as_tag(self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::CredentialRef => "credential-ref",
        }
    }
}

/// The node kinds the projection and redaction walks understand.
#[derive(Clone, Debug, PartialEq)]
pub enum SchemaKind {
    /// No declared type; the value rides as it is.
    Any,
    /// A string leaf.
    String,
    /// A numeric leaf with optional bounds.
    Number {
        /// Inclusive lower bound.
        min: Option<f64>,
        /// Inclusive upper bound.
        max: Option<f64>,
    },
    /// A boolean leaf.
    Boolean,
    /// A fixed literal value, as `z.union(['one', 'two'])` branches are.
    Literal(Value),
    /// An array of one element schema.
    Array(Box<Schema>),
    /// A mapping of one element schema, keyed by the document.
    Dict(Box<Schema>),
    /// A fixed set of named properties.
    Object(IndexMap<String, Schema>),
    /// One of several branches.
    Union(Vec<Schema>),
    /// Every branch layered together.
    Intersect(Vec<Schema>),
    /// A transformed inner schema.
    Transform(Box<Schema>),
}

/// The metadata every schema node carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SchemaMeta {
    /// The declared role, when one is set.
    pub role: Option<SchemaRole>,
    /// The default value, when one is declared.
    pub default: Option<Value>,
    /// Whether the field must resolve to a value.
    pub required: bool,
    /// Whether the field is editable without remounting its plugin.
    pub volatile: bool,
}

/// One schema node.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    /// The node kind.
    pub kind: SchemaKind,
    /// The node metadata.
    pub meta: SchemaMeta,
}

impl Schema {
    /// A node of one kind with no metadata.
    #[must_use]
    pub fn new(kind: SchemaKind) -> Self {
        Self {
            kind,
            meta: SchemaMeta::default(),
        }
    }

    /// No declared type.
    #[must_use]
    pub fn any() -> Self {
        Self::new(SchemaKind::Any)
    }

    /// A string leaf.
    #[must_use]
    pub fn string() -> Self {
        Self::new(SchemaKind::String)
    }

    /// A numeric leaf.
    #[must_use]
    pub fn number() -> Self {
        Self::new(SchemaKind::Number {
            min: None,
            max: None,
        })
    }

    /// A boolean leaf.
    #[must_use]
    pub fn boolean() -> Self {
        Self::new(SchemaKind::Boolean)
    }

    /// A fixed literal value.
    #[must_use]
    pub fn literal(value: Value) -> Self {
        Self::new(SchemaKind::Literal(value))
    }

    /// An array of `inner`.
    #[must_use]
    pub fn array(inner: Schema) -> Self {
        Self::new(SchemaKind::Array(Box::new(inner)))
    }

    /// A mapping of `inner`.
    #[must_use]
    pub fn dict(inner: Schema) -> Self {
        Self::new(SchemaKind::Dict(Box::new(inner)))
    }

    /// A fixed property set, in declaration order.
    #[must_use]
    pub fn object(entries: impl IntoIterator<Item = (impl Into<String>, Schema)>) -> Self {
        let dict = entries
            .into_iter()
            .map(|(key, schema)| (key.into(), schema))
            .collect();
        Self::new(SchemaKind::Object(dict))
    }

    /// A union of branches.
    #[must_use]
    pub fn union(branches: Vec<Schema>) -> Self {
        Self::new(SchemaKind::Union(branches))
    }

    /// An intersection of branches.
    #[must_use]
    pub fn intersect(branches: Vec<Schema>) -> Self {
        Self::new(SchemaKind::Intersect(branches))
    }

    /// A transform of `inner`.
    #[must_use]
    pub fn transform(inner: Schema) -> Self {
        Self::new(SchemaKind::Transform(Box::new(inner)))
    }

    /// Mark the node volatile.
    #[must_use]
    pub fn volatile(mut self) -> Self {
        self.meta.volatile = true;
        self
    }

    /// Mark the node required.
    #[must_use]
    pub fn required(mut self) -> Self {
        self.meta.required = true;
        self
    }

    /// Give the node a default value.
    #[must_use]
    pub fn default(mut self, value: Value) -> Self {
        self.meta.default = Some(value);
        self
    }

    /// Give the node a role.
    #[must_use]
    pub fn role(mut self, role: SchemaRole) -> Self {
        self.meta.role = Some(role);
        self
    }

    /// The node's secret role, when it has one.
    #[must_use]
    pub fn secret(mut self) -> Self {
        self.meta.role = Some(SchemaRole::Secret);
        self
    }

    /// Set the inclusive bounds of a numeric leaf.
    #[must_use]
    pub fn bounds(mut self, min: Option<f64>, max: Option<f64>) -> Self {
        self.kind = SchemaKind::Number { min, max };
        self
    }

    /// Parse the standard JSON Schema projection `settings/describe` returns.
    ///
    /// The sidecar project's `Config.toJSON()` produces standard JSON Schema
    /// (`type`, `properties`, `required`, `items`, `additionalProperties`,
    /// `enum`, `default`, `anyOf`); this maps the parts the settings service
    /// walks. Unknown node kinds become [`SchemaKind::Any`], and schema-level
    /// references/definitions are not resolved.
    ///
    /// # Errors
    ///
    /// The root schema is not a JSON object.
    pub fn from_standard_json(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "a settings schema must be a JSON object".to_owned())?;
        Ok(from_standard_node(object, false))
    }

    /// The serialized schema envelope (`schema.toJSON()` in the oracle).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut envelope = JsonMap::new();
        let type_name = match &self.kind {
            SchemaKind::Any => "any",
            SchemaKind::String => "string",
            SchemaKind::Number { .. } => "number",
            SchemaKind::Boolean => "boolean",
            SchemaKind::Literal(_) => "const",
            SchemaKind::Array(_) => "array",
            SchemaKind::Dict(_) => "dict",
            SchemaKind::Object(_) => "object",
            SchemaKind::Union(_) => "union",
            SchemaKind::Intersect(_) => "intersect",
            SchemaKind::Transform(_) => "transform",
        };
        envelope.insert("type".to_owned(), Value::String(type_name.to_owned()));
        let mut meta = JsonMap::new();
        if let Some(role) = self.meta.role {
            meta.insert("role".to_owned(), Value::String(role.as_tag().to_owned()));
        }
        if let Some(default) = &self.meta.default {
            meta.insert("default".to_owned(), default.clone());
        }
        if self.meta.required {
            meta.insert("required".to_owned(), Value::Bool(true));
        }
        if self.meta.volatile {
            meta.insert("volatile".to_owned(), Value::Bool(true));
        }
        if let SchemaKind::Number { min, max } = &self.kind {
            if let Some(min) = min {
                meta.insert("min".to_owned(), number(min));
            }
            if let Some(max) = max {
                meta.insert("max".to_owned(), number(max));
            }
        }
        envelope.insert("meta".to_owned(), Value::Object(meta));
        match &self.kind {
            SchemaKind::Literal(value) => {
                envelope.insert("value".to_owned(), value.clone());
            }
            SchemaKind::Array(inner) | SchemaKind::Dict(inner) | SchemaKind::Transform(inner) => {
                envelope.insert("inner".to_owned(), inner.to_json());
            }
            SchemaKind::Object(properties) => {
                let mut dict = JsonMap::new();
                for (key, child) in properties {
                    dict.insert(key.clone(), child.to_json());
                }
                envelope.insert("dict".to_owned(), Value::Object(dict));
            }
            SchemaKind::Union(branches) | SchemaKind::Intersect(branches) => {
                envelope.insert(
                    "list".to_owned(),
                    Value::Array(branches.iter().map(Schema::to_json).collect()),
                );
            }
            _ => {}
        }
        Value::Object(envelope)
    }
}

/// Render a finite `f64` as a JSON number.
fn number(value: &f64) -> Value {
    serde_json::Number::from_f64(*value).map_or(Value::Null, Value::Number)
}

/// Remove runtime references and secrets from a schema snapshot.
///
/// Volatile metadata is stripped everywhere; a secret node loses its `default`
/// and `required`; any other declared default is redacted through its own node,
/// so a default that held a secret cannot leak into a rendered form.
#[must_use]
pub fn plain_schema(schema: &Schema) -> Schema {
    let mut plain = Schema {
        kind: plain_kind(&schema.kind),
        meta: SchemaMeta {
            role: schema.meta.role,
            default: schema.meta.default.clone(),
            required: schema.meta.required,
            volatile: false,
        },
    };
    if schema.meta.role == Some(SchemaRole::Secret) {
        plain.meta.default = None;
        plain.meta.required = false;
    } else if let Some(default) = &schema.meta.default {
        plain.meta.default = Some(
            redact_secrets(schema, Some(default))
                .value
                .unwrap_or(Value::Null),
        );
    }
    plain
}

/// Rebuild one node kind without volatile metadata, recursing into children.
fn plain_kind(kind: &SchemaKind) -> SchemaKind {
    match kind {
        SchemaKind::Any
        | SchemaKind::String
        | SchemaKind::Number { .. }
        | SchemaKind::Boolean
        | SchemaKind::Literal(_) => kind.clone(),
        SchemaKind::Array(inner) => SchemaKind::Array(Box::new(plain_schema(inner))),
        SchemaKind::Dict(inner) => SchemaKind::Dict(Box::new(plain_schema(inner))),
        SchemaKind::Object(properties) => SchemaKind::Object(
            properties
                .iter()
                .map(|(key, child)| (key.clone(), plain_schema(child)))
                .collect(),
        ),
        SchemaKind::Union(branches) => {
            SchemaKind::Union(branches.iter().map(plain_schema).collect())
        }
        SchemaKind::Intersect(branches) => {
            SchemaKind::Intersect(branches.iter().map(plain_schema).collect())
        }
        SchemaKind::Transform(inner) => SchemaKind::Transform(Box::new(plain_schema(inner))),
    }
}

/// Select fields whose nearest volatile ancestor makes them editable without
/// remounting.
///
/// A volatile root yields the whole plain schema; an object yields the subset of
/// its children that carries a volatile field; anything else yields nothing.
#[must_use]
pub fn volatile_form(schema: &Schema) -> Option<Schema> {
    if schema.meta.volatile {
        return Some(plain_schema(schema));
    }
    if let SchemaKind::Object(properties) = &schema.kind {
        let mut dict = IndexMap::new();
        for (key, child) in properties {
            if let Some(form) = volatile_form(child) {
                dict.insert(key.clone(), form);
            }
        }
        if dict.is_empty() {
            return None;
        }
        return Some(Schema::new(SchemaKind::Object(dict)));
    }
    None
}

/// Whether a raw config node is an unevaluated `!!js` expression, kept whole
/// rather than projected field by field.
fn is_expression(value: &JsonMap<String, Value>) -> bool {
    value.len() == 1
        && value
            .get("__jsExpr")
            .is_some_and(|expression| expression.is_string())
}

/// Project only schema-declared fields, excluding ordinary configuration.
#[must_use]
pub fn project_form(schema: &Schema, value: &Value) -> Value {
    match (&schema.kind, value) {
        (SchemaKind::Object(properties), Value::Object(source)) if !is_expression(source) => {
            let mut projected = JsonMap::new();
            for (key, child) in properties {
                if let Some(field) = source.get(key) {
                    projected.insert(key.clone(), project_form(child, field));
                }
            }
            Value::Object(projected)
        }
        _ => value.clone(),
    }
}

/// Check that a field path lies beneath a declared volatile node.
#[must_use]
pub fn is_volatile_path(schema: &Schema, path: &[String]) -> bool {
    if schema.meta.volatile {
        return true;
    }
    let Some((head, rest)) = path.split_first() else {
        return false;
    };
    if let SchemaKind::Object(properties) = &schema.kind
        && let Some(child) = properties.get(head)
    {
        return is_volatile_path(child, rest);
    }
    false
}

/// Layer `over` onto `under`: plain objects merge recursively, every other
/// value (arrays included) replaces the lower layer wholesale.
#[must_use]
pub fn merge_layers(under: &Value, over: &Value) -> Value {
    match (under, over) {
        (Value::Object(under), Value::Object(over)) => {
            let mut merged = under.clone();
            for (key, value) in over {
                let next = match merged.get(key) {
                    Some(existing) => merge_layers(existing, value),
                    None => value.clone(),
                };
                merged.insert(key.clone(), next);
            }
            Value::Object(merged)
        }
        _ => over.clone(),
    }
}

/// Resolve one raw section against its schema: defaults fill absent fields,
/// arrays and dicts resolve to their empty containers, and scalars without a
/// value stay absent.
#[must_use]
pub fn resolve_config(schema: &Schema, value: &Value) -> Value {
    resolve_node(schema, Some(value)).unwrap_or(Value::Null)
}

/// Resolve one node, or report it absent.
fn resolve_node(schema: &Schema, value: Option<&Value>) -> Option<Value> {
    match &schema.kind {
        SchemaKind::Object(properties) => {
            let source = value.and_then(Value::as_object);
            let mut resolved = JsonMap::new();
            for (key, child) in properties {
                if let Some(field) = resolve_node(child, source.and_then(|source| source.get(key)))
                {
                    resolved.insert(key.clone(), field);
                }
            }
            Some(Value::Object(resolved))
        }
        SchemaKind::Array(inner) => {
            if value.and_then(Value::as_array).is_none()
                && let Some(default) = &schema.meta.default
            {
                return Some(default.clone());
            }
            let items = value
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| resolve_node(inner, Some(item)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            Some(Value::Array(items))
        }
        SchemaKind::Dict(inner) => {
            let source = value.and_then(Value::as_object);
            let mut resolved = JsonMap::new();
            for (key, item) in source.into_iter().flatten() {
                if let Some(field) = resolve_node(inner, Some(item)) {
                    resolved.insert(key.clone(), field);
                }
            }
            Some(Value::Object(resolved))
        }
        SchemaKind::Union(branches) => {
            if let Some(value) = value
                && branches.iter().any(|branch| validates(branch, value))
            {
                return Some(value.clone());
            }
            if let Some(default) = &schema.meta.default {
                return Some(default.clone());
            }
            branches
                .iter()
                .find_map(|branch| resolve_node(branch, None))
        }
        SchemaKind::Intersect(branches) => {
            let mut merged = Value::Object(JsonMap::new());
            for branch in branches {
                if let Some(resolved) = resolve_node(branch, value) {
                    merged = merge_layers(&merged, &resolved);
                }
            }
            Some(merged)
        }
        SchemaKind::Transform(inner) => resolve_node(inner, value),
        SchemaKind::Literal(literal) => Some(
            value
                .filter(|value| *value == literal)
                .cloned()
                .or_else(|| schema.meta.default.clone())
                .unwrap_or_else(|| literal.clone()),
        ),
        SchemaKind::Any | SchemaKind::String | SchemaKind::Number { .. } | SchemaKind::Boolean => {
            value.cloned().or_else(|| schema.meta.default.clone())
        }
    }
}

/// Validate one value against its schema.
///
/// # Errors
///
/// Reports `SETTINGS_INVALID_VALUE` naming the field path and the rule that
/// failed: a wrong type, a missing required field, a numeric bound, or a
/// union's literal branch.
pub fn validate_value(
    schema: &Schema,
    value: &Value,
    path: &[String],
) -> Result<(), SettingsError> {
    validate_node(schema, value, path, false)
}

/// Validate one node; `absent` marks a path the value does not reach.
fn validate_node(
    schema: &Schema,
    value: &Value,
    path: &[String],
    absent: bool,
) -> Result<(), SettingsError> {
    if schema.meta.role == Some(SchemaRole::Secret) {
        return Ok(());
    }
    if absent || value.is_null() && !matches!(schema.kind, SchemaKind::Any) {
        if schema.meta.required {
            return Err(invalid(path, "is required"));
        }
        return Ok(());
    }
    if value.is_null() {
        return Ok(());
    }
    match &schema.kind {
        SchemaKind::Any => Ok(()),
        SchemaKind::String => {
            if value.is_string() {
                Ok(())
            } else {
                Err(invalid(path, "must be a string"))
            }
        }
        SchemaKind::Number { min, max } => {
            let Some(number) = value.as_f64() else {
                return Err(invalid(path, "must be a number"));
            };
            if let Some(min) = min
                && number < *min
            {
                return Err(invalid(path, &format!("must be >= {min}")));
            }
            if let Some(max) = max
                && number > *max
            {
                return Err(invalid(path, &format!("must be <= {max}")));
            }
            Ok(())
        }
        SchemaKind::Boolean => {
            if value.is_boolean() {
                Ok(())
            } else {
                Err(invalid(path, "must be a boolean"))
            }
        }
        SchemaKind::Literal(literal) => {
            if value == literal {
                Ok(())
            } else {
                Err(invalid(
                    path,
                    &format!(
                        "must be {}",
                        serde_json::to_string(literal)
                            .unwrap_or_else(|_| "unrepresentable".to_owned())
                    ),
                ))
            }
        }
        SchemaKind::Array(inner) => {
            let Some(items) = value.as_array() else {
                return Err(invalid(path, "must be an array"));
            };
            for (index, item) in items.iter().enumerate() {
                let mut child = path.to_vec();
                child.push(index.to_string());
                validate_node(inner, item, &child, false)?;
            }
            Ok(())
        }
        SchemaKind::Dict(inner) => {
            let Some(entries) = value.as_object() else {
                return Err(invalid(path, "must be a mapping"));
            };
            for (key, item) in entries {
                let mut child = path.to_vec();
                child.push(key.clone());
                validate_node(inner, item, &child, false)?;
            }
            Ok(())
        }
        SchemaKind::Object(properties) => {
            let Some(entries) = value.as_object() else {
                return Err(invalid(path, "must be a mapping"));
            };
            for (key, child_schema) in properties {
                let mut child = path.to_vec();
                child.push(key.clone());
                match entries.get(key) {
                    Some(item) => validate_node(child_schema, item, &child, false)?,
                    None => validate_node(child_schema, &Value::Null, &child, true)?,
                }
            }
            Ok(())
        }
        SchemaKind::Union(branches) => {
            if branches.iter().any(|branch| validates(branch, value)) {
                Ok(())
            } else {
                Err(invalid(path, "does not match any allowed shape"))
            }
        }
        SchemaKind::Intersect(branches) => {
            for branch in branches {
                validate_node(branch, value, path, false)?;
            }
            Ok(())
        }
        SchemaKind::Transform(inner) => validate_node(inner, value, path, false),
    }
}

/// Whether one value validates, for union branch selection.
fn validates(schema: &Schema, value: &Value) -> bool {
    validate_value(schema, value, &[]).is_ok()
}

/// Build one validation failure.
fn invalid(path: &[String], detail: &str) -> SettingsError {
    if path.is_empty() {
        return SettingsError::new(codes::INVALID_VALUE, format!("Config value {detail}"));
    }
    SettingsError::new(
        codes::INVALID_VALUE,
        format!("Config field \"{}\" {detail}", path.join(".")),
    )
}

fn from_standard_node(object: &JsonMap<String, Value>, required: bool) -> Schema {
    let mut schema = if let Some(value) = object.get("const") {
        Schema::literal(value.clone())
    } else if let Some(values) = object.get("enum").and_then(Value::as_array) {
        if values.len() == 1 {
            Schema::literal(values[0].clone())
        } else {
            Schema::union(values.iter().cloned().map(Schema::literal).collect())
        }
    } else if let Some(branches) = object.get("anyOf").and_then(Value::as_array) {
        Schema::union(
            branches
                .iter()
                .filter_map(Value::as_object)
                .map(|branch| from_standard_node(branch, required))
                .collect(),
        )
    } else if let Some(branches) = object.get("oneOf").and_then(Value::as_array) {
        Schema::union(
            branches
                .iter()
                .filter_map(Value::as_object)
                .map(|branch| from_standard_node(branch, required))
                .collect(),
        )
    } else if let Some(branches) = object.get("allOf").and_then(Value::as_array) {
        Schema::intersect(
            branches
                .iter()
                .filter_map(Value::as_object)
                .map(|branch| from_standard_node(branch, required))
                .collect(),
        )
    } else {
        match object.get("type") {
            Some(Value::Array(types)) => Schema::union(
                types
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|kind| from_typed_node(object, kind, required))
                    .collect(),
            ),
            Some(Value::String(kind)) => from_typed_node(object, kind, required),
            _ if object.contains_key("properties") => from_object_node(object, required),
            _ if object
                .get("additionalProperties")
                .is_some_and(Value::is_object) =>
            {
                Schema::dict(
                    object
                        .get("additionalProperties")
                        .and_then(Value::as_object)
                        .map_or_else(Schema::any, |inner| from_standard_node(inner, false)),
                )
            }
            _ => Schema::any(),
        }
    };
    schema.meta.required = required;
    if let Some(default) = object.get("default") {
        schema.meta.default = Some(default.clone());
    }
    if object
        .get("volatile")
        .or_else(|| object.get("x-volatile"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        schema.meta.volatile = true;
    }
    if let Some(role) = object
        .get("role")
        .or_else(|| object.get("x-role"))
        .and_then(Value::as_str)
    {
        schema.meta.role = match role {
            "secret" => Some(SchemaRole::Secret),
            "credential-ref" => Some(SchemaRole::CredentialRef),
            _ => None,
        };
    }
    schema
}

fn from_typed_node(object: &JsonMap<String, Value>, kind: &str, required: bool) -> Schema {
    match kind {
        "string" => Schema::string(),
        "number" | "integer" => Schema::number().bounds(
            object.get("minimum").and_then(Value::as_f64),
            object.get("maximum").and_then(Value::as_f64),
        ),
        "boolean" => Schema::boolean(),
        "array" => Schema::array(
            object
                .get("items")
                .and_then(Value::as_object)
                .map_or_else(Schema::any, |items| from_standard_node(items, false)),
        ),
        "object" => from_object_node(object, required),
        _ => Schema::any(),
    }
}

fn from_object_node(object: &JsonMap<String, Value>, required: bool) -> Schema {
    if let Some(properties) = object.get("properties").and_then(Value::as_object) {
        let required_names: Vec<&str> = object
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        return Schema::object(properties.iter().map(|(name, value)| {
            let child = value.as_object().map_or_else(Schema::any, |child| {
                from_standard_node(child, required_names.contains(&name.as_str()))
            });
            (name.clone(), child)
        }));
    }
    if let Some(additional) = object
        .get("additionalProperties")
        .and_then(Value::as_object)
    {
        return Schema::dict(from_standard_node(additional, false));
    }
    if required {
        Schema::object(std::iter::empty::<(String, Schema)>())
    } else {
        Schema::any()
    }
}

#[cfg(test)]
mod standard_json_tests {
    use super::*;

    #[test]
    fn parses_the_fixture_object_schema() {
        let schema = Schema::from_standard_json(&serde_json::json!({
            "type": "object",
            "properties": {"greeting": {"type": "string", "default": "hello"}},
            "additionalProperties": false
        }))
        .expect("schema");
        let SchemaKind::Object(properties) = schema.kind else {
            panic!("object");
        };
        let greeting = &properties["greeting"];
        assert_eq!(greeting.kind, SchemaKind::String);
        assert_eq!(greeting.meta.default, Some(serde_json::json!("hello")));
        assert!(!greeting.meta.required);
    }

    #[test]
    fn maps_required_bounds_arrays_dicts_unions_and_metadata() {
        let schema = Schema::from_standard_json(&serde_json::json!({
            "type": "object",
            "required": ["count"],
            "properties": {
                "count": {"type": "number", "minimum": 1, "maximum": 9},
                "tags": {"type": "array", "items": {"type": "string"}},
                "extra": {"type": "object", "additionalProperties": {"type": "string"}},
                "choice": {"anyOf": [{"const": "one"}, {"const": "two"}]},
                "mode": {"enum": ["fast"]},
                "token": {"type": "string", "role": "secret", "x-volatile": true}
            }
        }))
        .expect("schema");
        let SchemaKind::Object(properties) = schema.kind else {
            panic!("object");
        };
        assert!(properties["count"].meta.required);
        assert_eq!(
            properties["count"].kind,
            SchemaKind::Number {
                min: Some(1.0),
                max: Some(9.0)
            }
        );
        assert_eq!(
            properties["tags"].kind,
            SchemaKind::Array(Box::new(Schema::string()))
        );
        let SchemaKind::Dict(inner) = &properties["extra"].kind else {
            panic!("dict");
        };
        assert_eq!(inner.kind, SchemaKind::String);
        assert!(matches!(properties["choice"].kind, SchemaKind::Union(_)));
        assert_eq!(
            properties["mode"].kind,
            SchemaKind::Literal(serde_json::json!("fast"))
        );
        assert_eq!(properties["token"].meta.role, Some(SchemaRole::Secret));
        assert!(properties["token"].meta.volatile);
    }

    #[test]
    fn maps_type_arrays_to_unions_and_rejects_non_objects() {
        let schema = Schema::from_standard_json(&serde_json::json!({
            "type": ["string", "number"]
        }))
        .expect("schema");
        assert!(matches!(schema.kind, SchemaKind::Union(_)));
        assert!(Schema::from_standard_json(&serde_json::json!([])).is_err());
    }
}
