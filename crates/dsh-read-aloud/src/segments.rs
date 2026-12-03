//! Spoken-length estimate and read-aloud segmentation.
//!
//! Ports `segments.ts`. Every range is a half-open span of UTF-16 code units,
//! so a segment boundary can fall between the halves of a surrogate pair; such a
//! half holds no letter and is left out.

use serde::Serialize;

/// Marks that end a sentence; a line break counts as one.
const STRONG_MARKS: &str = "。！？；.!?;\n";
/// Marks that end a clause.
const WEAK_MARKS: &str = "，,";
/// Longest run, in UTF-16 code units, kept as one unit when it holds no pausing mark.
const UNIT_CAP: usize = 100;

/// A half-open range of UTF-16 code units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TextRange {
    /// First unit.
    pub start: usize,
    /// Unit after the last.
    pub end: usize,
}

/// How long segments are and how much text one request may carry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentRule {
    /// Estimated spoken length at which a segment closes at the next sentence end.
    pub target_ms: f64,
    /// Longest segment in UTF-16 code units.
    pub max_characters: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tail {
    Strong,
    Weak,
    Hard,
}

struct Unit {
    range: TextRange,
    ms: f64,
    tail: Tail,
    readable: bool,
}

fn readable(character: char) -> bool {
    character.is_alphabetic() || character.is_numeric()
}

fn ideographic(character: char) -> bool {
    matches!(
        character as u32,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF
    )
}

fn pauses(mark: char, next: Option<char>) -> bool {
    if !STRONG_MARKS.contains(mark) && !WEAK_MARKS.contains(mark) {
        return false;
    }
    mark == '\n' || (mark as u32) > 0x7F || next.is_none_or(|next| !next.is_ascii_alphanumeric())
}

fn weight(character: char, next: Option<char>) -> f64 {
    if readable(character) {
        return if ideographic(character) || character.is_numeric() {
            200.0
        } else {
            70.0
        };
    }
    if character == '、' || character == '：' {
        return 150.0;
    }
    if !pauses(character, next) {
        return 0.0;
    }
    if STRONG_MARKS.contains(character) {
        300.0
    } else {
        150.0
    }
}

/// Estimated milliseconds a voice takes to read a text.
#[must_use]
pub fn speech_estimate_ms(text: &str) -> f64 {
    let characters = characters(text);
    characters
        .iter()
        .enumerate()
        .map(|(index, character)| weight(*character, characters.get(index + 1).copied()))
        .sum()
}

/// Split read-aloud text into the segments synthesized one request each.
#[must_use]
pub fn segment_speech(text: &str, rule: SegmentRule) -> Vec<TextRange> {
    let units16: Vec<u16> = text.encode_utf16().collect();
    let cap = UNIT_CAP.min(rule.max_characters);
    let mut pieces = Vec::new();
    for clause in clauses(&units16) {
        pieces.extend(capped(&units16, clause, cap));
    }
    let units: Vec<Unit> = pieces
        .into_iter()
        .map(|range| unit(&units16, range))
        .collect();
    let total: f64 = units.iter().map(|piece| piece.ms).sum();
    let mut readable_after = vec![false; units.len()];
    let mut later = false;
    for index in (0..units.len()).rev() {
        readable_after[index] = later;
        later |= units[index].readable;
    }
    let mut segments = Vec::new();
    let mut start = 0;
    let mut end = 0;
    let mut ms = 0.0;
    let mut spent = 0.0;
    let mut readable_so_far = false;
    for (index, piece) in units.iter().enumerate() {
        spent += piece.ms;
        if !readable_so_far && !piece.readable {
            start = piece.range.end;
            continue;
        }
        readable_so_far = true;
        ms += piece.ms;
        if piece.readable {
            end = piece.range.end;
        }
        let next = units.get(index + 1);
        if next.is_none() || !readable_after[index] {
            continue;
        }
        let full = next.is_some_and(|next| next.range.end - start > rule.max_characters);
        let due = ms >= rule.target_ms
            && total - spent > rule.target_ms / 2.0
            && (piece.tail == Tail::Strong
                || ms >= rule.target_ms * if piece.tail == Tail::Weak { 1.5 } else { 2.0 });
        if !full && !due {
            continue;
        }
        segments.push(TextRange {
            start,
            end: piece.range.end,
        });
        start = piece.range.end;
        ms = 0.0;
        readable_so_far = false;
    }
    if readable_so_far {
        segments.push(TextRange { start, end });
    }
    segments
}

fn clauses(units: &[u16]) -> Vec<TextRange> {
    let characters = characters_from_units(units);
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    for (index, character) in characters.iter().enumerate() {
        offset += character.len_utf16();
        if !pauses(*character, characters.get(index + 1).copied()) {
            continue;
        }
        ranges.push(TextRange { start, end: offset });
        start = offset;
    }
    if start < units.len() {
        ranges.push(TextRange {
            start,
            end: units.len(),
        });
    }
    ranges
}

fn capped(units: &[u16], clause: TextRange, cap: usize) -> Vec<TextRange> {
    if cap == 0 {
        return vec![clause];
    }
    let mut ranges = Vec::new();
    let mut start = clause.start;
    while clause.end - start > cap {
        let mut end = start + cap;
        if let Some(space) = units[start..end]
            .iter()
            .rposition(|unit| *unit == u16::from(b' '))
        {
            if start + space > start {
                end = start + space + 1;
            }
        } else if end > start + 1
            && units
                .get(end)
                .is_some_and(|unit| (0xDC00..=0xDFFF).contains(unit))
        {
            end -= 1;
        }
        ranges.push(TextRange { start, end });
        start = end;
    }
    ranges.push(TextRange {
        start,
        end: clause.end,
    });
    ranges
}

fn unit(units: &[u16], range: TextRange) -> Unit {
    let slice = &units[range.start..range.end];
    let characters = characters_from_units(slice);
    let tail = match characters.last() {
        Some(character) if STRONG_MARKS.contains(*character) => Tail::Strong,
        Some(character) if WEAK_MARKS.contains(*character) || *character == ' ' => Tail::Weak,
        _ => Tail::Hard,
    };
    let ms: f64 = characters
        .iter()
        .enumerate()
        .map(|(index, character)| weight(*character, characters.get(index + 1).copied()))
        .sum();
    Unit {
        range,
        ms,
        tail,
        readable: characters.iter().any(|character| readable(*character)),
    }
}

fn characters(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn characters_from_units(units: &[u16]) -> Vec<char> {
    char::decode_utf16(units.iter().copied())
        .map(|result| result.unwrap_or('\u{FFFD}'))
        .collect()
}
