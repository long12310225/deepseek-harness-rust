//! Bounded line scrollback: the retained terminal history a reader pages
//! through.

/// Retained terminal history with absolute byte and line coordinates.
#[derive(Debug, Default)]
pub struct Scrollback {
    text: String,
    total_bytes: u64,
    dropped_bytes: u64,
    max_bytes: usize,
}

impl Scrollback {
    /// Build a scrollback retaining at most `max_bytes` bytes.
    #[must_use]
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes: max_bytes.max(1),
            ..Self::default()
        }
    }

    /// Bytes produced so far, including dropped history.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Whether older history was dropped.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.dropped_bytes > 0
    }

    /// Append produced text.
    pub fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.total_bytes += text.len() as u64;
        self.text.push_str(text);
        while self.text.len() > self.max_bytes {
            let excess = self.text.len() - self.max_bytes;
            let mut cut = excess;
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.dropped_bytes += cut as u64;
        }
    }

    /// Retained text produced after `from_byte` (absolute coordinates).
    #[must_use]
    pub fn text_since(&self, from_byte: u64) -> String {
        let retained_from = self.dropped_bytes;
        if from_byte >= self.total_bytes {
            return String::new();
        }
        let start = from_byte.saturating_sub(retained_from) as usize;
        let start = start.min(self.text.len());
        let mut start = start;
        while start < self.text.len() && !self.text.is_char_boundary(start) {
            start += 1;
        }
        self.text[start..].to_owned()
    }

    /// All retained text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Read one page: `offset` lines back from the newest line, at most
    /// `count` lines.
    #[must_use]
    pub fn read(&self, offset: u64, count: usize) -> (String, u64, u64, u64) {
        let lines: Vec<&str> = self.text.lines().collect();
        let total = lines.len() as u64;
        let end = total.saturating_sub(offset) as usize;
        let start = end.saturating_sub(count);
        let returned = end - start;
        (
            lines[start..end].join("\n"),
            total,
            offset,
            offset + returned as u64,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_from_the_newest_line_backwards() {
        let mut scrollback = Scrollback::new(1024);
        scrollback.push("one\ntwo\nthree\nfour\nfive\n");
        // The newest page holds the last three lines.
        let (text, total, begin, end) = scrollback.read(0, 3);
        assert_eq!(text, "three\nfour\nfive");
        assert_eq!(total, 5);
        assert_eq!(begin, 0);
        assert_eq!(end, 3);
        // The next page continues backwards without repeating a line.
        let (text, _, begin, end) = scrollback.read(3, 3);
        assert_eq!(text, "one\ntwo");
        assert_eq!(begin, 3);
        assert_eq!(end, 5);
    }

    #[test]
    fn bounds_retained_history_and_reports_truncation() {
        let mut scrollback = Scrollback::new(8);
        scrollback.push("abcdefgh");
        assert!(!scrollback.truncated());
        scrollback.push("ijkl");
        assert!(scrollback.truncated());
        assert_eq!(scrollback.total_bytes(), 12);
        assert_eq!(scrollback.text_since(12), "");
        let tail = scrollback.text_since(11);
        assert_eq!(tail, "l");
    }
}
