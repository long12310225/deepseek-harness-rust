//! Fixed-density heuristic token pricing.
//!
//! The pricing mirrors the oracle's `dsh-token-meter/estimate` module: text is
//! priced at four UTF-16 code units per token, every block carries a fixed JSON
//! framing overhead, and every message carries a role-field overhead.

use serde_json::{Map, Value};

/// Fixed text density used until exact tokenization is needed.
pub const CHARS_PER_TOKEN: u64 = 4;

/// Per-block structural overhead for JSON framing and type tags.
pub const BLOCK_OVERHEAD: u64 = 4;

/// Role-field framing overhead added to every priced message.
pub const ROLE_OVERHEAD: u64 = 4;

/// JavaScript string length: the number of UTF-16 code units.
#[must_use]
pub fn js_length(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

fn json_length(value: &Value) -> u64 {
    js_length(&value.to_string())
}

/// Structural JSON price of one block outside the typed pricing arms.
#[must_use]
pub fn estimate_structural_block(block: &Value) -> u64 {
    if block_type(block) == Some("image")
        && let Some(object) = block.as_object()
    {
        let mut reference = Map::new();
        for (key, value) in object {
            if key != "offloaded" {
                reference.insert(key.clone(), value.clone());
            }
        }
        return BLOCK_OVERHEAD + json_length(&Value::Object(reference)).div_ceil(CHARS_PER_TOKEN);
    }
    BLOCK_OVERHEAD + json_length(block).div_ceil(CHARS_PER_TOKEN)
}

/// Price content blocks recursively under the fixed density heuristic.
#[must_use]
pub fn estimate_content(blocks: &[Value]) -> u64 {
    let mut tokens = 0;
    for block in blocks {
        match block_type(block) {
            Some("text" | "reasoning") => {
                let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                tokens += js_length(text).div_ceil(CHARS_PER_TOKEN) + BLOCK_OVERHEAD;
            }
            Some("tool-call") => {
                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = block.get("arguments").and_then(Value::as_str).unwrap_or("");
                tokens += js_length(name).div_ceil(CHARS_PER_TOKEN)
                    + js_length(arguments).div_ceil(CHARS_PER_TOKEN)
                    + BLOCK_OVERHEAD;
            }
            _ => tokens += estimate_structural_block(block),
        }
    }
    tokens
}

/// Price a rendered system prompt: text density plus separators and role framing.
#[must_use]
pub fn estimate_system_message(content: &[Value]) -> u64 {
    let mut characters = 0;
    for block in content {
        let text = match block_type(block) {
            Some("text") => block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned(),
            _ => block.to_string(),
        };
        if text.is_empty() {
            continue;
        }
        if characters > 0 {
            characters += 2;
        }
        characters += js_length(&text);
    }
    if characters == 0 {
        0
    } else {
        characters.div_ceil(CHARS_PER_TOKEN) + ROLE_OVERHEAD
    }
}

/// Price one model-visible message.
#[must_use]
pub fn estimate_message(role: &str, content: &[Value]) -> u64 {
    if role == "system" {
        return estimate_system_message(content);
    }
    estimate_content(content) + ROLE_OVERHEAD
}

/// Price the tool-schema part of a canonical request envelope.
#[must_use]
pub fn estimate_tools_tokens(tools: Option<&Value>) -> u64 {
    match tools {
        None => 0,
        Some(Value::Array(entries)) if entries.is_empty() => 0,
        Some(tools) => json_length(tools).div_ceil(CHARS_PER_TOKEN) + BLOCK_OVERHEAD,
    }
}

/// Read a block's `type` discriminator.
#[must_use]
pub fn block_type(block: &Value) -> Option<&str> {
    block.get("type").and_then(Value::as_str)
}
