//! Shared string bounds.
//!
//! The oracle's model-facing limits are JavaScript string lengths, measured in
//! UTF-16 code units. These helpers reproduce that unit and never split a
//! surrogate pair.

/// Length of `text` in UTF-16 code units, the unit the oracle's caps count.
#[must_use]
pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Cap `text` at `max_units` UTF-16 code units without splitting a surrogate
/// pair.
#[must_use]
pub(crate) fn truncate_utf16(text: &str, max_units: usize) -> String {
    if utf16_len(text) <= max_units {
        return text.to_owned();
    }
    let mut capped = String::new();
    let mut used = 0usize;
    for character in text.chars() {
        let width = character.len_utf16();
        if used + width > max_units {
            break;
        }
        capped.push(character);
        used += width;
    }
    capped
}

/// Collapse every whitespace run to one space, as the oracle's `\s+` replace
/// does. The caller decides whether to trim the result.
#[must_use]
pub(crate) fn collapse_whitespace(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_whitespace = false;
    for character in text.chars() {
        if character.is_whitespace() {
            if !in_whitespace {
                collapsed.push(' ');
                in_whitespace = true;
            }
        } else {
            collapsed.push(character);
            in_whitespace = false;
        }
    }
    collapsed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_utf16_units() {
        assert_eq!(utf16_len("abc"), 3);
        assert_eq!(utf16_len("😀"), 2);
        assert_eq!(utf16_len("a😀b"), 4);
    }

    #[test]
    fn truncation_never_splits_a_pair() {
        assert_eq!(truncate_utf16("ab😀cd", 4), "ab😀");
        assert_eq!(truncate_utf16("ab😀cd", 3), "ab");
        assert_eq!(truncate_utf16("abc", 3), "abc");
        assert_eq!(truncate_utf16("abc", 0), "");
    }

    #[test]
    fn collapses_unicode_whitespace() {
        assert_eq!(collapse_whitespace("a \n\t b"), "a b");
        assert_eq!(collapse_whitespace("  "), " ");
        assert_eq!(collapse_whitespace("一\u{3000}二"), "一 二");
    }
}
