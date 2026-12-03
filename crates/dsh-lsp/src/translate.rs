//! Pure protocol translation: what the server's capabilities allow, and how
//! its `Location`/`LocationLink`/`Hover` payloads normalize into the seam's
//! closed result unions.
//!
//! Ports `packages/lsp/lsp-stdio/src/translate.ts`. Every function here is a
//! pure transform over untrusted JSON.

use crate::error::LspError;
use crate::seam::{LspHover, LspLocation, LspOperation, LspPosition, LspRange};
use serde_json::{Map, Value};

/// The `textDocument/*` request method for each operation.
#[must_use]
pub fn request_method(operation: LspOperation) -> &'static str {
    match operation {
        LspOperation::GoToDefinition => "textDocument/definition",
        LspOperation::FindReferences => "textDocument/references",
        LspOperation::GoToImplementation => "textDocument/implementation",
        LspOperation::Hover => "textDocument/hover",
    }
}

fn capability_field(operation: LspOperation) -> &'static str {
    match operation {
        LspOperation::GoToDefinition => "definitionProvider",
        LspOperation::FindReferences => "referencesProvider",
        LspOperation::GoToImplementation => "implementationProvider",
        LspOperation::Hover => "hoverProvider",
    }
}

/// Whether the server advertises the requested operation. A provider slot is
/// present when it is `true` or an options object.
#[must_use]
pub fn supports_operation(capabilities: &Value, operation: LspOperation) -> bool {
    let Some(object) = capabilities.as_object() else {
        return false;
    };
    match object.get(capability_field(operation)) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => true,
    }
}

/// Whether a `textDocumentSync` value permits the transient `didOpen`/`didClose`
/// this host relies on. The legacy enum form implies open/close for `Full` and
/// `Incremental`; the options form requires an explicit `openClose: true`.
#[must_use]
pub fn supports_transient_open(sync: Option<&Value>) -> bool {
    match sync {
        None | Some(Value::Null) => false,
        Some(Value::Number(number)) => matches!(number.as_i64(), Some(1 | 2)),
        Some(Value::Object(object)) => {
            matches!(object.get("openClose"), Some(Value::Bool(true)))
        }
        Some(_) => false,
    }
}

/// Normalize the negotiated position encoding; an omitted encoding defaults to
/// `utf-16`.
///
/// # Errors
///
/// `LSP_UNSUPPORTED_ENCODING` for any other encoding.
pub fn negotiate_position_encoding(encoding: Option<&str>) -> Result<&'static str, LspError> {
    match encoding {
        None | Some("utf-16") => Ok("utf-16"),
        Some(other) => Err(LspError::unsupported_encoding(format!(
            "server negotiated unsupported position encoding \"{other}\"; this host requires utf-16"
        ))),
    }
}

/// Read the server capabilities from an untrusted `initialize` result.
///
/// # Errors
///
/// `LSP_MALFORMED_RESPONSE` when the result or its `capabilities` is not an
/// object.
pub fn initialize_capabilities(result: &Value) -> Result<&Map<String, Value>, LspError> {
    let object = result
        .as_object()
        .ok_or_else(|| malformed("LSP initialize result was not an object"))?;
    object
        .get("capabilities")
        .and_then(Value::as_object)
        .ok_or_else(|| malformed("LSP initialize result had no capabilities object"))
}

/// Normalize a navigation result (`Location`, `Location[]`, `LocationLink[]`,
/// or `null`).
///
/// # Errors
///
/// `LSP_MALFORMED_RESPONSE` when the result is missing or an element is neither
/// a `Location` nor a `LocationLink`.
pub fn normalize_locations(payload: Option<&Value>) -> Result<Vec<LspLocation>, LspError> {
    let payload = payload.ok_or_else(|| malformed("LSP navigation result was missing"))?;
    if payload.is_null() {
        return Ok(Vec::new());
    }
    let elements: Vec<&Value> = match payload {
        Value::Array(values) => values.iter().collect(),
        other => vec![other],
    };
    let mut locations = Vec::with_capacity(elements.len());
    for element in elements {
        let Some(record) = element.as_object() else {
            return Err(malformed(
                "LSP navigation result contained a non-object entry",
            ));
        };
        if let Some(uri) = record.get("targetUri").and_then(Value::as_str)
            && let Some(range) = record.get("targetSelectionRange").and_then(range_of)
        {
            locations.push(LspLocation {
                uri: uri.to_owned(),
                range,
            });
            continue;
        }
        if let Some(uri) = record.get("uri").and_then(Value::as_str)
            && let Some(range) = record.get("range").and_then(range_of)
        {
            locations.push(LspLocation {
                uri: uri.to_owned(),
                range,
            });
            continue;
        }
        return Err(malformed(
            "LSP navigation result contained neither a Location nor a LocationLink",
        ));
    }
    Ok(locations)
}

/// Normalize a `Hover` (or `null`).
///
/// # Errors
///
/// `LSP_MALFORMED_RESPONSE` when the payload is a non-null, non-object, or
/// structurally invalid hover.
pub fn normalize_hover(payload: Option<&Value>) -> Result<Option<LspHover>, LspError> {
    let payload = payload.ok_or_else(|| malformed("LSP hover result was missing"))?;
    if payload.is_null() {
        return Ok(None);
    }
    let Some(object) = payload.as_object() else {
        return Err(malformed("LSP hover result was not an object"));
    };
    let contents = render_hover_contents(
        object
            .get("contents")
            .ok_or_else(|| malformed("LSP hover result had no contents"))?,
    )?;
    if contents.is_empty() {
        return Ok(None);
    }
    let range = match object.get("range") {
        None => None,
        Some(value) => Some(
            range_of(value)
                .ok_or_else(|| malformed("LSP hover result contained a malformed range"))?,
        ),
    };
    Ok(Some(LspHover { contents, range }))
}

fn render_hover_contents(contents: &Value) -> Result<String, LspError> {
    if let Some(text) = contents.as_str() {
        return Ok(text.to_owned());
    }
    if let Some(values) = contents.as_array() {
        let mut rendered = Vec::with_capacity(values.len());
        for value in values {
            rendered.push(render_marked_string(value)?);
        }
        return Ok(rendered.join("\n\n"));
    }
    let Some(record) = contents.as_object() else {
        return Err(malformed(
            "LSP hover contents were not MarkupContent, MarkedString, or an array",
        ));
    };
    if matches!(
        record.get("kind").and_then(Value::as_str),
        Some("markdown" | "plaintext")
    ) {
        return record
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| malformed("LSP hover MarkupContent value was not a string"));
    }
    if let (Some(language), Some(value)) = (
        record.get("language").and_then(Value::as_str),
        record.get("value").and_then(Value::as_str),
    ) {
        return Ok(format!("```{language}\n{value}\n```"));
    }
    Err(malformed(
        "LSP hover contents were not MarkupContent, MarkedString, or an array",
    ))
}

fn render_marked_string(value: &Value) -> Result<String, LspError> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_owned());
    }
    if let Some(record) = value.as_object()
        && let (Some(language), Some(value)) = (
            record.get("language").and_then(Value::as_str),
            record.get("value").and_then(Value::as_str),
        )
    {
        return Ok(format!("```{language}\n{value}\n```"));
    }
    Err(malformed(
        "LSP hover contents contained a malformed MarkedString",
    ))
}

fn range_of(value: &Value) -> Option<LspRange> {
    let range = value.as_object()?;
    Some(LspRange {
        start: position_of(range.get("start")?)?,
        end: position_of(range.get("end")?)?,
    })
}

fn position_of(value: &Value) -> Option<LspPosition> {
    let position = value.as_object()?;
    Some(LspPosition {
        line: coordinate(position.get("line")?)?,
        character: coordinate(position.get("character")?)?,
    })
}

fn coordinate(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    if !number.is_finite() || number.fract() != 0.0 || number < 0.0 {
        return None;
    }
    if number > i64::MAX as f64 {
        return None;
    }
    Some(number as i64)
}

fn malformed(message: &str) -> LspError {
    LspError::malformed_response(message)
}
