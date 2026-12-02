//! Codex-style patch parsing and pure hunk application.
//!
//! Ported from the oracle's `@deepseek-ai/dsh-fs-patch` (`parse.ts`,
//! `apply.ts`), which follows OpenAI Codex rust-v0.158.0. Diagnostics keep the
//! exact `Invalid patch at line N: reason` shape.

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const EOF_MARKER: &str = "*** End of File";
const MOVE: &str = "*** Move to: ";
const ADD: &str = "*** Add File: ";
const DELETE: &str = "*** Delete File: ";
const UPDATE: &str = "*** Update File: ";

/// A patch syntax failure with its one-based line in the original input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PatchParseError {
    pub(crate) line_number: usize,
    pub(crate) reason: String,
}

impl PatchParseError {
    fn new(line_number: usize, reason: impl Into<String>) -> Self {
        Self {
            line_number,
            reason: reason.into(),
        }
    }
}

impl std::fmt::Display for PatchParseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Invalid patch at line {}: {}",
            self.line_number, self.reason
        )
    }
}

/// One parsed hunk of an Update (or Move) operation.
#[derive(Clone, Debug)]
pub(crate) struct PatchHunk {
    pub(crate) line_number: usize,
    pub(crate) context: Option<String>,
    pub(crate) old_lines: Vec<String>,
    pub(crate) new_lines: Vec<String>,
    pub(crate) is_end_of_file: bool,
}

/// One parsed file operation.
#[derive(Clone, Debug)]
pub(crate) enum PatchOperation {
    Add {
        path: String,
        line_number: usize,
        content: String,
    },
    Delete {
        path: String,
        line_number: usize,
    },
    Update {
        path: String,
        line_number: usize,
        hunks: Vec<PatchHunk>,
        move_to: Option<String>,
    },
}

impl PatchOperation {
    pub(crate) fn path(&self) -> &str {
        match self {
            Self::Add { path, .. } | Self::Delete { path, .. } | Self::Update { path, .. } => path,
        }
    }

    pub(crate) fn line_number(&self) -> usize {
        match self {
            Self::Add { line_number, .. }
            | Self::Delete { line_number, .. }
            | Self::Update { line_number, .. } => *line_number,
        }
    }
}

fn is_white_space(character: char) -> bool {
    character.is_whitespace()
}

fn trim_custom(value: &str) -> &str {
    value.trim_matches(is_white_space)
}

fn trim_end_custom(value: &str) -> &str {
    value.trim_end_matches(is_white_space)
}

#[derive(Clone, Debug)]
struct InputLine {
    text: String,
    number: usize,
}

fn patch_lines(patch: &str) -> Result<Vec<InputLine>, PatchParseError> {
    let leading_end = patch
        .char_indices()
        .find(|(_, character)| !is_white_space(*character))
        .map_or(patch.len(), |(index, _)| index);
    let leading = &patch[..leading_end];
    let line_offset = leading.matches('\n').count();
    let trimmed = trim_custom(patch);
    let mut texts: Vec<String> = trimmed.split('\n').map(str::to_owned).collect();
    let last = texts.len().saturating_sub(1);
    for (index, text) in texts.iter_mut().enumerate() {
        if index < last {
            if let Some(stripped) = text.strip_suffix('\r') {
                *text = stripped.to_owned();
            }
        }
    }
    let mut lines: Vec<InputLine> = texts
        .into_iter()
        .enumerate()
        .map(|(index, text)| InputLine {
            text,
            number: line_offset + index + 1,
        })
        .collect();
    if lines.len() >= 4 {
        let first_ok = matches!(lines[0].text.as_str(), "<<EOF" | "<<'EOF'" | "<<\"EOF\"");
        let last_ok = lines.last().is_some_and(|line| line.text.ends_with("EOF"));
        if first_ok && last_ok {
            lines = lines[1..lines.len() - 1].to_vec();
        }
    }
    let Some(start) = lines.first() else {
        return Err(PatchParseError::new(1, format!("Expected '{BEGIN}'")));
    };
    let Some(end) = lines.last() else {
        return Err(PatchParseError::new(1, format!("Expected '{BEGIN}'")));
    };
    if trim_custom(&start.text) != BEGIN {
        return Err(PatchParseError::new(
            start.number,
            format!("Expected '{BEGIN}'"),
        ));
    }
    if trim_custom(&end.text) != END {
        return Err(PatchParseError::new(
            end.number,
            format!("Expected '{END}'"),
        ));
    }
    let last = lines.len().saturating_sub(1);
    Ok(lines
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            if index < last {
                InputLine {
                    text: line
                        .text
                        .strip_suffix('\r')
                        .unwrap_or(&line.text)
                        .to_owned(),
                    number: line.number,
                }
            } else {
                line
            }
        })
        .collect())
}

fn empty_hunk(hunk: &PatchHunk) -> bool {
    hunk.old_lines.is_empty() && hunk.new_lines.is_empty()
}

fn ensure_update(operations: &[PatchOperation], line_number: usize) -> Result<(), PatchParseError> {
    let Some(PatchOperation::Update {
        path,
        line_number: operation_line,
        hunks,
        ..
    }) = operations.last()
    else {
        return Ok(());
    };
    let Some(last) = hunks.last() else {
        return Err(PatchParseError::new(
            *operation_line,
            format!("Update for '{path}' requires at least one hunk"),
        ));
    };
    if empty_hunk(last) {
        return Err(PatchParseError::new(
            line_number,
            "Update hunk must contain context, added, or removed lines",
        ));
    }
    Ok(())
}

fn new_hunk(line_number: usize) -> PatchHunk {
    PatchHunk {
        line_number,
        context: None,
        old_lines: Vec::new(),
        new_lines: Vec::new(),
        is_end_of_file: false,
    }
}

fn read_update(
    hunks: &mut Vec<PatchHunk>,
    move_to: &mut Option<String>,
    line: &InputLine,
) -> Result<(), PatchParseError> {
    let text = trim_end_custom(&line.text).to_owned();
    let marker = text == "@@" || text.starts_with("@@ ");
    let previous_is_eof = hunks.last().is_some_and(|hunk| hunk.is_end_of_file);
    if previous_is_eof {
        if text.is_empty() {
            return Ok(());
        }
        if !marker {
            return Err(PatchParseError::new(
                line.number,
                "Expected '@@' after '*** End of File'",
            ));
        }
    }
    if hunks.is_empty() && move_to.is_none() && text.starts_with(MOVE) {
        *move_to = Some(text[MOVE.len()..].to_owned());
        return Ok(());
    }
    if marker {
        if hunks.last().is_some_and(empty_hunk) {
            return Err(PatchParseError::new(
                line.number,
                "Update hunk must contain context, added, or removed lines",
            ));
        }
        let mut hunk = new_hunk(line.number);
        if let Some(context) = text.strip_prefix("@@ ") {
            hunk.context = Some(context.to_owned());
        }
        hunks.push(hunk);
        return Ok(());
    }
    if text == EOF_MARKER {
        if let Some(previous) = hunks.last_mut() {
            if empty_hunk(previous) {
                return Err(PatchParseError::new(
                    line.number,
                    "Update hunk must contain context, added, or removed lines",
                ));
            }
            previous.is_end_of_file = true;
        }
        return Ok(());
    }
    let prefix = line.text.chars().next();
    if !line.text.is_empty() && !matches!(prefix, Some(' ' | '+' | '-')) {
        return Err(PatchParseError::new(
            line.number,
            "Expected a context (' '), added ('+'), removed ('-') line, or '@@'",
        ));
    }
    if hunks.is_empty() {
        hunks.push(new_hunk(line.number));
    }
    let content = line.text.get(1..).unwrap_or_default();
    if let Some(hunk) = hunks.last_mut() {
        match prefix {
            Some('+') => hunk.new_lines.push(content.to_owned()),
            Some('-') => hunk.old_lines.push(content.to_owned()),
            _ => {
                hunk.old_lines.push(content.to_owned());
                hunk.new_lines.push(content.to_owned());
            }
        }
    }
    Ok(())
}

/// Parse a complete Codex-style patch without reading or modifying files.
pub(crate) fn parse_patch(patch: &str) -> Result<Vec<PatchOperation>, PatchParseError> {
    let lines = patch_lines(patch)?;
    let last_index = lines.len().saturating_sub(1);
    let mut operations: Vec<PatchOperation> = Vec::new();
    let mut ended = false;
    for (index, line) in lines.iter().enumerate().skip(1) {
        let is_last = index == last_index;
        let update_tail = matches!(operations.last(), Some(PatchOperation::Update { .. }));
        let header = if update_tail && !is_last {
            trim_end_custom(&line.text).to_owned()
        } else {
            trim_custom(&line.text).to_owned()
        };
        if ended && !is_last {
            if !trim_custom(&line.text).is_empty() {
                return Err(PatchParseError::new(
                    line.number,
                    format!("Unexpected content after '{END}'"),
                ));
            }
            continue;
        }
        if header == END {
            ensure_update(&operations, line.number)?;
            ended = true;
        } else if let Some(path) = header.strip_prefix(ADD) {
            ensure_update(&operations, line.number)?;
            operations.push(PatchOperation::Add {
                path: path.to_owned(),
                line_number: line.number,
                content: String::new(),
            });
        } else if let Some(path) = header.strip_prefix(DELETE) {
            ensure_update(&operations, line.number)?;
            operations.push(PatchOperation::Delete {
                path: path.to_owned(),
                line_number: line.number,
            });
        } else if let Some(path) = header.strip_prefix(UPDATE) {
            ensure_update(&operations, line.number)?;
            operations.push(PatchOperation::Update {
                path: path.to_owned(),
                line_number: line.number,
                hunks: Vec::new(),
                move_to: None,
            });
        } else if operations.is_empty() && header.starts_with("*** Environment ID:") {
            return Err(PatchParseError::new(
                line.number,
                "Environment ID headers are unsupported; the caller selects the filesystem provider",
            ));
        } else if matches!(operations.last(), Some(PatchOperation::Add { .. }))
            && line.text.starts_with('+')
        {
            if let Some(PatchOperation::Add { content, .. }) = operations.last_mut() {
                content.push_str(&line.text[1..]);
                content.push('\n');
            }
        } else if let Some(PatchOperation::Update { hunks, move_to, .. }) = operations.last_mut() {
            read_update(hunks, move_to, line)?;
        } else {
            return Err(PatchParseError::new(
                line.number,
                "Expected an Add File, Delete File, or Update File header; added content must start with +",
            ));
        }
    }
    Ok(operations)
}

/// Where a hunk search failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HunkStage {
    /// The `@@ <context>` anchor was not found.
    Context,
    /// The removed/context lines were not found.
    OldLines,
}

impl HunkStage {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::OldLines => "oldLines",
        }
    }
}

/// The first unmatched hunk.
#[derive(Clone, Debug)]
pub(crate) struct HunkFailure {
    pub(crate) hunk_line_number: usize,
    pub(crate) stage: HunkStage,
    pub(crate) pattern: Vec<String>,
}

fn trim_whitespace(value: &str, leading: bool) -> String {
    let trimmed = if leading {
        value.trim_start_matches(is_white_space)
    } else {
        value
    };
    trimmed.trim_end_matches(is_white_space).to_owned()
}

fn normalize_punctuation(value: &str) -> String {
    let trimmed = trim_whitespace(value, true);
    let mut output = String::with_capacity(trimmed.len());
    for character in trimmed.chars() {
        let replacement = match character {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{2018}'..='\u{201B}' => '\'',
            '\u{201C}'..='\u{201F}' => '"',
            '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            other => other,
        };
        output.push(replacement);
    }
    output
}

const MATCH_PASSES: usize = 4;

fn normalize_by_pass(value: &str, pass: usize) -> String {
    match pass {
        0 => value.to_owned(),
        1 => trim_whitespace(value, false),
        2 => trim_whitespace(value, true),
        _ => normalize_punctuation(value),
    }
}

fn seek_sequence(
    lines: &[String],
    pattern: &[String],
    start: usize,
    end_of_file: bool,
) -> Option<usize> {
    if pattern.is_empty() {
        return Some(start);
    }
    if pattern.len() > lines.len() {
        return None;
    }
    let last = lines.len() - pattern.len();
    let first = if end_of_file { last } else { start };
    if first > last {
        return None;
    }
    for pass in 0..MATCH_PASSES {
        let expected: Vec<String> = pattern
            .iter()
            .map(|line| normalize_by_pass(line, pass))
            .collect();
        for index in first..=last {
            let matches = expected
                .iter()
                .enumerate()
                .all(|(offset, line)| normalize_by_pass(&lines[index + offset], pass) == *line);
            if matches {
                return Some(index);
            }
        }
    }
    None
}

struct Replacement {
    start: usize,
    old_length: usize,
    new_lines: Vec<String>,
}

/// Apply parsed hunks to LF-normalized text without I/O or input mutation.
pub(crate) fn apply_hunks(before: &str, hunks: &[PatchHunk]) -> Result<String, HunkFailure> {
    let mut original: Vec<String> = before.split('\n').map(str::to_owned).collect();
    if original.last().is_some_and(String::is_empty) {
        original.pop();
    }
    let mut replacements: Vec<Replacement> = Vec::new();
    let mut line_index = 0usize;
    for hunk in hunks {
        if let Some(context) = &hunk.context {
            let pattern = vec![context.clone()];
            let Some(found) = seek_sequence(&original, &pattern, line_index, false) else {
                return Err(HunkFailure {
                    hunk_line_number: hunk.line_number,
                    stage: HunkStage::Context,
                    pattern,
                });
            };
            line_index = found + 1;
        }
        if hunk.old_lines.is_empty() {
            let start = if original.last().is_some_and(String::is_empty) {
                original.len().saturating_sub(1)
            } else {
                original.len()
            };
            replacements.push(Replacement {
                start,
                old_length: 0,
                new_lines: hunk.new_lines.clone(),
            });
            continue;
        }
        let mut pattern = hunk.old_lines.clone();
        let mut new_lines = hunk.new_lines.clone();
        let mut found = seek_sequence(&original, &pattern, line_index, hunk.is_end_of_file);
        if found.is_none() && pattern.last().is_some_and(String::is_empty) {
            pattern.pop();
            if new_lines.last().is_some_and(String::is_empty) {
                new_lines.pop();
            }
            found = seek_sequence(&original, &pattern, line_index, hunk.is_end_of_file);
        }
        let Some(found) = found else {
            return Err(HunkFailure {
                hunk_line_number: hunk.line_number,
                stage: HunkStage::OldLines,
                pattern: hunk.old_lines.clone(),
            });
        };
        line_index = found + pattern.len();
        replacements.push(Replacement {
            start: found,
            old_length: pattern.len(),
            new_lines,
        });
    }
    replacements.sort_by_key(|replacement| replacement.start);
    let mut lines = original;
    for replacement in replacements.iter().rev() {
        let mut next =
            Vec::with_capacity(lines.len() + replacement.new_lines.len() - replacement.old_length);
        next.extend(lines[..replacement.start].iter().cloned());
        next.extend(replacement.new_lines.iter().cloned());
        next.extend(
            lines[replacement.start + replacement.old_length..]
                .iter()
                .cloned(),
        );
        lines = next;
    }
    if lines.last().is_none_or(|line| !line.is_empty()) {
        lines.push(String::new());
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_add_update_delete_and_move() {
        let input = "*** Begin Patch\n*** Add File: a.txt\n+one\n+two\n*** Update File: b.txt\n*** Move to: c.txt\n@@\n one\n-two\n+three\n*** Delete File: d.txt\n*** End Patch\n";
        let operations = parse_patch(input).expect("parse");
        assert_eq!(operations.len(), 3);
        match &operations[0] {
            PatchOperation::Add { path, content, .. } => {
                assert_eq!(path, "a.txt");
                assert_eq!(content, "one\ntwo\n");
            }
            other => panic!("unexpected {other:?}"),
        }
        match &operations[1] {
            PatchOperation::Update {
                path,
                move_to,
                hunks,
                ..
            } => {
                assert_eq!(path, "b.txt");
                assert_eq!(move_to.as_deref(), Some("c.txt"));
                assert_eq!(hunks.len(), 1);
                assert_eq!(hunks[0].old_lines, vec!["one", "two"]);
                assert_eq!(hunks[0].new_lines, vec!["one", "three"]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn syntax_errors_keep_the_oracle_text() {
        let error = parse_patch("invalid").expect_err("syntax");
        assert_eq!(
            error.to_string(),
            "Invalid patch at line 1: Expected '*** Begin Patch'"
        );
        let error = parse_patch("*** Begin Patch\n*** Add File: a.txt\nnope\n*** End Patch\n")
            .expect_err("syntax");
        assert_eq!(
            error.to_string(),
            "Invalid patch at line 3: Expected an Add File, Delete File, or Update File header; added content must start with +"
        );
        let error = parse_patch("*** Begin Patch\n*** Update File: a.txt\n*** End Patch\n")
            .expect_err("syntax");
        assert_eq!(
            error.to_string(),
            "Invalid patch at line 2: Update for 'a.txt' requires at least one hunk"
        );
    }

    #[test]
    fn applies_context_hunks_and_reports_mismatch() {
        let input =
            "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+three\n*** End Patch\n";
        let operations = parse_patch(input).expect("parse");
        let PatchOperation::Update { hunks, .. } = &operations[0] else {
            panic!("expected update");
        };
        assert_eq!(
            apply_hunks("one\ntwo\n", hunks).expect("apply"),
            "one\nthree\n"
        );
        let failure = apply_hunks("one\nnope\n", hunks).expect_err("mismatch");
        assert_eq!(failure.stage, HunkStage::OldLines);
        assert_eq!(failure.hunk_line_number, 3);
    }

    #[test]
    fn end_of_file_hunk_searches_the_tail() {
        let input =
            "*** Begin Patch\n*** Update File: a.txt\n@@\n last\n*** End of File\n*** End Patch\n";
        let operations = parse_patch(input).expect("parse");
        let PatchOperation::Update { hunks, .. } = &operations[0] else {
            panic!("expected update");
        };
        assert_eq!(
            apply_hunks("first\nlast\n", hunks).expect("apply"),
            "first\nlast\n"
        );
    }
}
