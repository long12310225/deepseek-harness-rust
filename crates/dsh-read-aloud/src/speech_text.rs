//! Reply Markdown reduced to the plain text a voice reads.
//!
//! Ports `speech-text.ts` with `pulldown-cmark`: paragraphs, headings, quotes
//! and list items become lines; emphasis, links and inline code keep their text;
//! code, tables, images, HTML, rules, footnotes and block formulas are left out.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// Longest inline formula, in UTF-16 code units, read as written; a longer one
/// is skipped.
pub const INLINE_MATH_LIMIT: usize = 20;

/// Convert reply Markdown to read-aloud text.
#[must_use]
pub fn speech_text(markdown: &str) -> String {
    let literal = literal_ranges(markdown);
    let without_formulas = without_formulas(markdown, &literal);
    let spoken = spoken(&without_formulas);
    clean(&spoken)
}

fn options() -> Options {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_TASKLISTS);
    options
}

fn literal_ranges(markdown: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (event, range) in Parser::new_ext(markdown, options()).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => {
                if depth == 0 {
                    start = range.start;
                }
                depth += 1;
            }
            Event::End(TagEnd::CodeBlock) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    ranges.push(start..range.end);
                }
            }
            Event::Code(_) => ranges.push(range),
            Event::Html(_) | Event::InlineHtml(_) => ranges.push(range),
            _ => {}
        }
    }
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
            continue;
        }
        merged.push(range);
    }
    merged
}

fn without_formulas(markdown: &str, literals: &[Range<usize>]) -> String {
    let bytes = markdown.as_bytes();
    let mut output = String::new();
    let mut index = 0usize;
    let mut literal = 0usize;
    while index < bytes.len() {
        if literal < literals.len() && index >= literals[literal].start {
            let range = &literals[literal];
            output.push_str(&markdown[index.max(range.start)..range.end]);
            index = range.end.max(index);
            literal += 1;
            continue;
        }
        match bytes[index] {
            b'\\' if index + 1 < bytes.len() && bytes[index + 1] == b'$' => {
                output.push_str(&markdown[index..index + 2]);
                index += 2;
            }
            b'$' => {
                if index + 1 < bytes.len() && bytes[index + 1] == b'$' {
                    if let Some(found) = markdown[index + 2..].find("$$") {
                        index = index + 2 + found + 2;
                    } else {
                        output.push_str("$$");
                        index += 2;
                    }
                    continue;
                }
                let next = markdown[index + 1..].chars().next();
                if next.is_none_or(char::is_whitespace) {
                    output.push('$');
                    index += 1;
                    continue;
                }
                let mut end = index + 1;
                let mut closed = false;
                while end < bytes.len() {
                    if bytes[end] == b'\n' {
                        break;
                    }
                    if bytes[end] == b'$' && !escaped(markdown, end) {
                        let content = &markdown[index + 1..end];
                        let next_after = markdown[end + 1..].chars().next();
                        let previous = markdown[index + 1..end].chars().next_back();
                        if !content.is_empty()
                            && previous.is_some_and(|previous| !previous.is_whitespace())
                            && !next_after.is_some_and(|next| next.is_ascii_digit())
                        {
                            if content.encode_utf16().count() <= INLINE_MATH_LIMIT {
                                output.push_str(&escape_formula(content));
                            }
                            index = end + 1;
                            closed = true;
                            break;
                        }
                        // An unescaped dollar that cannot close this formula is
                        // a barrier, as `[^$]` cannot cross it; it starts a new
                        // candidate on the next pass.
                        break;
                    }
                    end += 1;
                }
                if !closed {
                    output.push('$');
                    index += 1;
                }
            }
            _ => {
                let character = markdown[index..].chars().next().unwrap_or('\u{FFFD}');
                output.push(character);
                index += character.len_utf8();
            }
        }
    }
    output
}

fn escaped(markdown: &str, position: usize) -> bool {
    let bytes = markdown.as_bytes();
    let mut backslashes = 0usize;
    let mut index = position;
    while index > 0 && bytes[index - 1] == b'\\' {
        backslashes += 1;
        index -= 1;
    }
    backslashes % 2 == 1
}

fn escape_formula(content: &str) -> String {
    let mut output = String::with_capacity(content.len());
    for character in content.chars() {
        if character.is_ascii_punctuation() {
            output.push('\\');
        }
        output.push(character);
    }
    output
}

fn spoken(markdown: &str) -> String {
    let mut output = String::new();
    let mut pending = String::new();
    let mut skipping = 0usize;
    for event in Parser::new_ext(markdown, options()) {
        match event {
            Event::Start(tag) => {
                if skipping > 0 {
                    skipping += 1;
                    continue;
                }
                if matches!(
                    tag,
                    Tag::CodeBlock(_)
                        | Tag::Table(_)
                        | Tag::Image { .. }
                        | Tag::FootnoteDefinition(_)
                ) {
                    skipping = 1;
                    continue;
                }
                flush(&mut pending, &mut output);
            }
            Event::End(end) => {
                if skipping > 0 {
                    skipping -= 1;
                    continue;
                }
                flush(&mut pending, &mut output);
                if matches!(end, TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item) {
                    output.push('\n');
                }
            }
            Event::Text(text) => {
                if skipping == 0 {
                    pending.push_str(&text);
                }
            }
            Event::Code(code) => {
                if skipping == 0 {
                    flush(&mut pending, &mut output);
                    output.push_str(&code);
                }
            }
            Event::SoftBreak => {
                if skipping == 0 {
                    flush(&mut pending, &mut output);
                    output.push(' ');
                }
            }
            Event::HardBreak => {
                if skipping == 0 {
                    flush(&mut pending, &mut output);
                    output.push('\n');
                }
            }
            _ => {
                if skipping == 0 {
                    flush(&mut pending, &mut output);
                }
            }
        }
    }
    flush(&mut pending, &mut output);
    output
}

fn flush(pending: &mut String, output: &mut String) {
    if !pending.is_empty() {
        output.push_str(&normalize_text(pending));
        pending.clear();
    }
}

fn normalize_text(text: &str) -> String {
    let stripped = text.replace("**", "").replace("__", "").replace("~~", "");
    let mut output = String::with_capacity(stripped.len());
    let mut characters = stripped.chars().peekable();
    while let Some(character) = characters.next() {
        if !character.is_whitespace() {
            output.push(character);
            continue;
        }
        let mut run = String::from(character);
        while let Some(&next) = characters.peek() {
            if !next.is_whitespace() {
                break;
            }
            run.push(next);
            characters.next();
        }
        if run.contains('\n') {
            output.push(' ');
        } else {
            output.push_str(&run);
        }
    }
    output
}

fn clean(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut first = true;
    for line in text.lines() {
        let line = line.trim_end_matches([' ', '\t']);
        if line.is_empty() {
            continue;
        }
        if !first {
            output.push('\n');
        }
        output.push_str(line);
        first = false;
    }
    output.trim().to_owned()
}
