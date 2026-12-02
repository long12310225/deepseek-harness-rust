//! The bounded output ring a job's producer writes into and readers consume.
//!
//! Offsets are absolute UTF-8 byte offsets that never move once assigned;
//! trimming only advances [`OutputRing::earliest`]. A chunk is never torn in
//! half: retention drops whole chunks from the head, so a producer whose single
//! append exceeds the retention budget keeps that one chunk intact (at most one
//! append's worth of bytes above the budget). Reads are non-consuming and
//! chunk-aligned, so a consumer concatenating chunk texts never duplicates or
//! reorders output.

use std::collections::VecDeque;

use crate::JobChannel;

/// One retained chunk of a job's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobChunk {
    /// Absolute offset of the chunk's first byte.
    pub at: u64,
    /// Chunk text as appended.
    pub text: String,
    /// Stream label, when the producer supplied one.
    pub channel: Option<JobChannel>,
    /// Producer-side bytes immediately before this chunk were lost.
    pub gap_before: bool,
}

/// One retained window read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputRingRead {
    /// Retained chunks overlapping the requested offset, in offset order.
    pub chunks: Vec<JobChunk>,
    /// Offset to resume from — the ring's current total.
    pub next: u64,
    /// The requested offset fell below the oldest retained byte.
    pub lossy: bool,
}

/// Append-only chunk ring with byte-bounded retention.
#[derive(Debug, Default)]
pub struct OutputRing {
    chunks: VecDeque<JobChunk>,
    total: u64,
    earliest: u64,
}

impl OutputRing {
    /// Absolute offset the next chunk starts at.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.total
    }

    /// Oldest retained byte; greater than zero exactly when retention dropped
    /// the head.
    #[must_use]
    pub fn earliest(&self) -> u64 {
        self.earliest
    }

    /// Append one chunk, then trim the ring to `retain_bytes`.
    pub fn append(
        &mut self,
        text: &str,
        channel: Option<JobChannel>,
        gap_before: bool,
        retain_bytes: usize,
    ) {
        if text.is_empty() {
            return;
        }
        let at = self.total;
        self.total += text.len() as u64;
        self.chunks.push_back(JobChunk {
            at,
            text: text.to_owned(),
            channel,
            gap_before,
        });
        self.trim(retain_bytes);
    }

    /// Drop whole chunks from the head until at most `retain_bytes` remain.
    pub fn trim(&mut self, retain_bytes: usize) {
        let mut retained: usize = self.chunks.iter().map(|chunk| chunk.text.len()).sum();
        while retained > retain_bytes && self.chunks.len() > 1 {
            let Some(dropped) = self.chunks.pop_front() else {
                break;
            };
            retained = retained.saturating_sub(dropped.text.len());
            self.earliest = self.chunks.front().map_or(self.total, |chunk| chunk.at);
        }
    }

    /// Read retained chunks starting at `from` without consuming them.
    #[must_use]
    pub fn read_from(&self, from: u64) -> OutputRingRead {
        let chunks = self
            .chunks
            .iter()
            .filter(|chunk| chunk.at + chunk.text.len() as u64 > from)
            .cloned()
            .collect();
        OutputRingRead {
            chunks,
            next: self.total,
            lossy: from < self.earliest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_advance_absolute_offsets() {
        let mut ring = OutputRing::default();
        ring.append("a\n", Some(JobChannel::Stdout), false, 1024);
        ring.append("warn\n", Some(JobChannel::Stderr), false, 1024);
        ring.append("b", Some(JobChannel::Stdout), false, 1024);
        assert_eq!(ring.total(), 8);
        assert_eq!(ring.earliest(), 0);
        let read = ring.read_from(0);
        assert_eq!(read.next, 8);
        assert!(!read.lossy);
        assert_eq!(read.chunks.len(), 3);
        assert_eq!(read.chunks[1].channel, Some(JobChannel::Stderr));
    }

    #[test]
    fn reads_are_non_consuming_and_offset_bounded() {
        let mut ring = OutputRing::default();
        ring.append("first\n", Some(JobChannel::Stdout), false, 1024);
        ring.append("second\n", Some(JobChannel::Stdout), false, 1024);
        assert_eq!(ring.read_from(0).chunks.len(), 2);
        assert_eq!(ring.read_from(0).chunks.len(), 2);
        let tail = ring.read_from(6);
        assert_eq!(tail.chunks.len(), 1);
        assert_eq!(tail.chunks[0].text, "second\n");
    }

    #[test]
    fn trimming_advances_earliest_and_flags_lossy_reads() {
        let mut ring = OutputRing::default();
        ring.append("aaaa", None, false, 10);
        ring.append("bbbb", None, false, 4);
        assert_eq!(ring.earliest(), 4);
        let read = ring.read_from(0);
        assert!(read.lossy);
        assert_eq!(read.chunks.len(), 1);
        assert_eq!(read.chunks[0].text, "bbbb");
        assert!(!ring.read_from(4).lossy);
    }
}
