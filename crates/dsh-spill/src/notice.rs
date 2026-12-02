//! Formatting and recognition of persisted spill-policy notices.

use crate::types::SpillRef;

const OPEN: &str = "(";
const CLOSE: &str = ")";
const LOCATION: &str = " Full formatted result stored at: ";
const GUIDANCE_SEPARATOR: &str = ". ";
const SEPARATOR: &str = "\n\n";

/// How much content a retention policy omitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Omitted {
    /// Nothing was omitted.
    None,
    /// Exactly this many units were omitted.
    Exact(u64),
    /// Content was omitted without a count.
    Unknown,
}

/// Standardized, false-precision-safe wording for one omission.
#[must_use]
pub fn describe_omitted(omitted: Omitted, unit: &str) -> String {
    match omitted {
        Omitted::None => String::new(),
        Omitted::Exact(count) => format!("Omitted {count} {unit}."),
        Omitted::Unknown => format!("More {unit} were omitted."),
    }
}

/// Format the notice appended to a retained preview.
#[must_use]
pub fn format_spill_notice(omitted: Omitted, reference: &SpillRef, images: u64) -> String {
    let image_notice = if images > 0 {
        format!(" Omitted {images} images.")
    } else {
        String::new()
    };
    format!(
        "{OPEN}{}{image_notice}{LOCATION}{}{GUIDANCE_SEPARATOR}{}{CLOSE}",
        describe_omitted(omitted, "bytes"),
        reference.locator,
        reference.retrieval_hint
    )
}

/// Recognize a final spill-policy notice in persisted text.
///
/// This identifies the text convention, not authenticated tool-output origin.
#[must_use]
pub fn has_spill_notice(text: &str) -> bool {
    if !text.ends_with(CLOSE) {
        return false;
    }
    let mut start = 0usize;
    loop {
        let next = text[start..].find(&format!("{SEPARATOR}{OPEN}"));
        let next = next.map(|offset| start + offset);
        let end = next.unwrap_or(text.len().saturating_sub(CLOSE.len()));
        let candidate = &text[start..end];
        if let Some(location) = candidate.find(LOCATION)
            && candidate.starts_with(OPEN)
            && is_omission(&candidate[OPEN.len()..location])
        {
            let guidance_from = start + location + LOCATION.len();
            return text
                .get(guidance_from..)
                .is_some_and(|rest| rest.contains(GUIDANCE_SEPARATOR));
        }
        match next {
            None => return false,
            Some(next) => start = next + SEPARATOR.len(),
        }
    }
}

fn is_omission(text: &str) -> bool {
    let mut text = text;
    if let Some(rest) = text.strip_suffix(" images.")
        && let Some(position) = rest.rfind(" Omitted ")
        && is_canonical_positive_count(&rest[position + " Omitted ".len()..])
    {
        text = &text[..position];
    }
    if text == describe_omitted(Omitted::None, "bytes")
        || text == describe_omitted(Omitted::Unknown, "bytes")
    {
        return true;
    }
    let Some(rest) = text.strip_prefix("Omitted ") else {
        return false;
    };
    let Some(count) = rest.strip_suffix(" bytes.") else {
        return false;
    };
    is_canonical_non_negative_count(count)
}

fn is_canonical_positive_count(text: &str) -> bool {
    is_canonical_non_negative_count(text) && text != "0"
}

fn is_canonical_non_negative_count(text: &str) -> bool {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if text.len() > 1 && text.starts_with('0') {
        return false;
    }
    let Ok(count) = text.parse::<u64>() else {
        return false;
    };
    count <= 9_007_199_254_740_991
}
