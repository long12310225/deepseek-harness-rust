//! Ordered head/tail retention of text and indivisible images.

use serde_json::{Value, json};

/// Retained ends and exact quantities excluded from their original sequence.
#[derive(Clone, Debug, PartialEq)]
pub struct RetainedContent {
    /// Blocks retained from the start.
    pub head: Vec<Value>,
    /// Blocks retained from the end, in original order.
    pub tail: Vec<Value>,
    /// UTF-8 bytes omitted from the middle.
    pub omitted_bytes: u64,
    /// Whole images omitted from the middle.
    pub omitted_images: u64,
}

/// The gap inserted between retained ends.
pub const GAP_TEXT: &str = "\n\n[...]\n\n";

fn text_of(block: &Value) -> Option<&str> {
    block.get("text").and_then(Value::as_str)
}

fn is_text(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("text")
}

fn is_image(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("image")
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Preserve a UTF-16 code point when a text budget cuts between its surrogates.
fn text_slice(text: &str, length: usize, tail: bool) -> String {
    let code_units = units(text);
    let mut cut = if tail {
        code_units.len().saturating_sub(length)
    } else {
        length.min(code_units.len())
    };
    let previous = cut
        .checked_sub(1)
        .and_then(|index| code_units.get(index))
        .copied();
    let current = code_units.get(cut).copied();
    if let (Some(previous), Some(current)) = (previous, current)
        && (0xd800..=0xdbff).contains(&previous)
        && (0xdc00..=0xdfff).contains(&current)
    {
        if tail {
            cut += 1;
        } else {
            cut -= 1;
        }
    }
    let cut = cut.min(code_units.len());
    let slice = if tail {
        &code_units[cut..]
    } else {
        &code_units[..cut]
    };
    String::from_utf16_lossy(slice)
}

/// Largest contiguous text end fitting a monotonic token estimate.
fn fit_text<F>(text: &str, budget: u64, tail: bool, price: &F) -> String
where
    F: Fn(&Value) -> u64,
{
    let mut low = 0usize;
    let mut high = units(text).len();
    while low < high {
        let middle = (low + high).div_ceil(2);
        let candidate = text_slice(text, middle, tail);
        if candidate.is_empty() || price(&json!({"type": "text", "text": candidate})) <= budget {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    text_slice(text, low, tail)
}

/// Retain contiguous ends without moving or partially retaining an image.
///
/// Each end receives half the content budget; unused space at an indivisible
/// image stays unused. Text pricing must be monotonic in retained length.
pub fn retain_content<F>(content: &[Value], budget: u64, price: F) -> RetainedContent
where
    F: Fn(&Value) -> u64,
{
    let mut head: Vec<Value> = Vec::new();
    let mut tail: Vec<Value> = Vec::new();
    let mut first = 0usize;
    let mut last = content.len();
    let mut head_characters = 0usize;
    let mut remaining = budget.div_ceil(2);
    while first < last {
        let block = &content[first];
        let cost = price(block);
        if cost <= remaining {
            head.push(block.clone());
            remaining -= cost;
            first += 1;
            continue;
        }
        if let Some(text) = text_of(block) {
            let kept = fit_text(text, remaining, false, &price);
            head_characters = units(&kept).len();
            if !kept.is_empty() {
                head.push(json!({"type": "text", "text": kept}));
            }
        }
        break;
    }
    remaining = budget / 2;
    while last > first {
        let index = last - 1;
        let original = &content[index];
        let block = if last - 1 == first && is_text(original) {
            let text = text_of(original).unwrap_or("");
            let code_units = units(text);
            let kept = &code_units[head_characters.min(code_units.len())..];
            json!({"type": "text", "text": String::from_utf16_lossy(kept)})
        } else {
            original.clone()
        };
        let cost = price(&block);
        if cost <= remaining {
            tail.push(block);
            remaining -= cost;
            last -= 1;
            continue;
        }
        if let Some(text) = text_of(&block) {
            let kept = fit_text(text, remaining, true, &price);
            if !kept.is_empty() {
                tail.push(json!({"type": "text", "text": kept}));
            }
        }
        break;
    }
    tail.reverse();

    let block_bytes = |blocks: &[Value]| -> u64 {
        blocks
            .iter()
            .filter_map(text_of)
            .map(|text| text.len() as u64)
            .sum()
    };
    let images =
        |blocks: &[Value]| -> u64 { blocks.iter().filter(|block| is_image(block)).count() as u64 };
    RetainedContent {
        omitted_bytes: block_bytes(content)
            .saturating_sub(block_bytes(&head))
            .saturating_sub(block_bytes(&tail)),
        omitted_images: images(content) - images(&head) - images(&tail),
        head,
        tail,
    }
}
