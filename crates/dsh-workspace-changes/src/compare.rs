//! Line comparison of two whole-file texts, bounded by a deadline that degrades
//! to whole-file replacement.
//!
//! Ports `compare.ts` (jsdiff's `structuredPatch`) with a Myers line diff and
//! unified hunks carrying three context lines. Ambiguous minimal scripts may
//! pick a different equal run than jsdiff; the hunks and counts are equivalent.

use serde::Serialize;
use std::time::{Duration, Instant};

const CONTEXT_LINES: usize = 3;

/// One unified-diff hunk with three context lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDiffHunk {
    /// First line of the hunk in the old text, 1-based.
    pub old_start: i64,
    /// Lines taken from the old text.
    pub old_lines: usize,
    /// First line of the hunk in the new text, 1-based.
    pub new_start: i64,
    /// Lines taken from the new text.
    pub new_lines: usize,
    /// Hunk body, each line prefixed with `+`, `-`, or a space.
    pub lines: Vec<String>,
}

/// Hunks, whether the deadline degraded them, and the changed-line totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Comparison {
    /// Hunks in file order.
    pub hunks: Vec<WorkspaceDiffHunk>,
    /// Whether the deadline passed and the file was shown as fully replaced.
    pub coarse: bool,
    /// Lines added.
    pub added: usize,
    /// Lines deleted.
    pub deleted: usize,
}

/// Compare two texts line by line; `None` means the file did not exist.
#[must_use]
pub fn compare_text(before: Option<&str>, after: Option<&str>, timeout_ms: u64) -> Comparison {
    let old_text = terminated(before.unwrap_or(""));
    let new_text = terminated(after.unwrap_or(""));
    let old_lines = lines(&old_text);
    let new_lines = lines(&new_text);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let Some(ops) = myers(&old_lines, &new_lines, deadline) else {
        return coarse(&old_lines, &new_lines);
    };
    let mut added = 0;
    let mut deleted = 0;
    for op in &ops {
        match op {
            Op::Equal(_) => {}
            Op::Delete(_) => deleted += 1,
            Op::Insert(_) => added += 1,
        }
    }
    let hunks = hunks(&ops);
    Comparison {
        hunks,
        coarse: false,
        added,
        deleted,
    }
}

fn terminated(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') {
        text.to_owned()
    } else {
        format!("{text}\n")
    }
}

fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text[..text.len() - 1].split('\n').collect()
}

fn coarse(old: &[&str], new: &[&str]) -> Comparison {
    let mut lines = Vec::with_capacity(old.len() + new.len());
    lines.extend(old.iter().map(|line| format!("-{line}")));
    lines.extend(new.iter().map(|line| format!("+{line}")));
    Comparison {
        hunks: vec![WorkspaceDiffHunk {
            old_start: 1,
            old_lines: old.len(),
            new_start: 1,
            new_lines: new.len(),
            lines,
        }],
        coarse: true,
        added: new.len(),
        deleted: old.len(),
    }
}

#[derive(Clone, Copy)]
enum Op<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

fn myers<'a>(old: &[&'a str], new: &[&'a str], deadline: Instant) -> Option<Vec<Op<'a>>> {
    let n = old.len() as isize;
    let m = new.len() as isize;
    let max = n + m;
    if max == 0 {
        return Some(Vec::new());
    }
    let offset = max;
    let size = (2 * max + 1) as usize;
    let mut v = vec![0isize; size];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for d in 0..=max {
        if Instant::now() >= deadline {
            return None;
        }
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let index = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[index - 1] < v[index + 1]) {
                v[index + 1]
            } else {
                v[index - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && old[x as usize] == new[y as usize] {
                x += 1;
                y += 1;
            }
            v[index] = x;
            if x >= n && y >= m {
                return Some(backtrack(&trace, old, new, d, offset));
            }
            k += 2;
        }
    }
    None
}

fn backtrack<'a>(
    trace: &[Vec<isize>],
    old: &[&'a str],
    new: &[&'a str],
    d_final: isize,
    offset: isize,
) -> Vec<Op<'a>> {
    let mut x = old.len() as isize;
    let mut y = new.len() as isize;
    let mut ops = Vec::new();
    for d in (0..=d_final).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let index = (k + offset) as usize;
        let prev_k = if k == -d || (k != d && v[index - 1] < v[index + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[(prev_k + offset) as usize];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push(Op::Equal(old[(x - 1) as usize]));
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            if x == prev_x {
                ops.push(Op::Insert(new[(y - 1) as usize]));
                y -= 1;
            } else {
                ops.push(Op::Delete(old[(x - 1) as usize]));
                x -= 1;
            }
        }
    }
    ops.reverse();
    ops
}

fn hunks(ops: &[Op<'_>]) -> Vec<WorkspaceDiffHunk> {
    let changes: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Equal(_)))
        .map(|(index, _)| index)
        .collect();
    if changes.is_empty() {
        return Vec::new();
    }
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for change in changes {
        if let Some((_, last)) = groups.last_mut() {
            let equal_gap = ops[*last + 1..change]
                .iter()
                .filter(|op| matches!(op, Op::Equal(_)))
                .count();
            if equal_gap <= CONTEXT_LINES * 2 {
                *last = change;
                continue;
            }
        }
        groups.push((change, change));
    }
    groups
        .into_iter()
        .map(|(first, last)| {
            let start = first.saturating_sub(CONTEXT_LINES);
            let end = (last + 1 + CONTEXT_LINES).min(ops.len());
            let old_start = ops[..start]
                .iter()
                .filter(|op| !matches!(op, Op::Insert(_)))
                .count() as i64
                + 1;
            let new_start = ops[..start]
                .iter()
                .filter(|op| !matches!(op, Op::Delete(_)))
                .count() as i64
                + 1;
            let mut old_lines = 0;
            let mut new_lines = 0;
            let mut lines = Vec::with_capacity(end - start);
            for op in &ops[start..end] {
                match op {
                    Op::Equal(line) => {
                        old_lines += 1;
                        new_lines += 1;
                        lines.push(format!(" {line}"));
                    }
                    Op::Delete(line) => {
                        old_lines += 1;
                        lines.push(format!("-{line}"));
                    }
                    Op::Insert(line) => {
                        new_lines += 1;
                        lines.push(format!("+{line}"));
                    }
                }
            }
            WorkspaceDiffHunk {
                old_start,
                old_lines,
                new_start,
                new_lines,
                lines,
            }
        })
        .collect()
}
