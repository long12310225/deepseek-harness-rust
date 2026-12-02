//! Streaming terminal-control sanitizer and protocol replies.
//!
//! Ports `packages/terminal/terminal-bash/src/sanitize.ts` (CSI/OSC/short escape
//! removal with split-sequence carry, plus CR/CRLF/BEL normalization) and the
//! terminal-protocol replies a real console host needs: a ConPTY asks the
//! attached terminal for its cursor position (`ESC[6n`) and, on some hosts, for
//! its device attributes, and it holds output until the answer arrives.
//!
//! Full terminal emulation is deliberately not ported: the oracle's session feeds
//! the stream to `@xterm/headless`, while this port keeps the line-oriented
//! contract the persistent shell tool consumes. Ordinary line output is the
//! supported contract; a full-screen program's cursor-addressed output reaches
//! the model as plain text, which is the documented bound.

/// Streaming sanitizer state for one session.
#[derive(Debug, Default)]
pub struct TerminalSanitizer {
    pending: String,
    trailing_carriage_return: bool,
}

impl TerminalSanitizer {
    /// Build a sanitizer for one session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Consume one decoded terminal data chunk and return its printable text.
    pub fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut text = String::with_capacity(self.pending.len());
        let mut index = 0usize;
        let bytes = self.pending.as_bytes();
        while index < bytes.len() {
            let Some(escape_offset) = self.pending[index..].find('\u{1b}') else {
                text.push_str(&self.pending[index..]);
                index = bytes.len();
                break;
            };
            let escape = index + escape_offset;
            text.push_str(&self.pending[index..escape]);
            let Some(kind) = self.pending[escape + 1..].chars().next() else {
                // A truncated escape waits for the next chunk.
                index = escape;
                break;
            };
            if kind == ']' {
                // OSC: terminated by BEL or ST (`ESC \`); parameters carry no
                // printable content either way.
                let after = escape + 2;
                let bel = self.pending[after..]
                    .find('\u{7}')
                    .map(|offset| after + offset);
                let terminator = self.pending[after..]
                    .find("\u{1b}\\")
                    .map(|offset| after + offset);
                let (end, is_bel) = match (bel, terminator) {
                    (Some(bel), Some(terminator)) => {
                        if bel < terminator {
                            (bel, true)
                        } else {
                            (terminator, false)
                        }
                    }
                    (Some(bel), None) => (bel, true),
                    (None, Some(terminator)) => (terminator, false),
                    (None, None) => {
                        index = escape;
                        break;
                    }
                };
                index = if is_bel { end + 1 } else { end + 2 };
                continue;
            }
            if kind == '[' {
                // CSI: parameters run up to a final byte in 0x40..=0x7e.
                let mut end = None;
                for (offset, character) in self.pending[escape + 2..].char_indices() {
                    let code = character as u32;
                    if (0x40..=0x7e).contains(&code) {
                        end = Some(escape + 2 + offset);
                        break;
                    }
                }
                let Some(end) = end else {
                    index = escape;
                    break;
                };
                index = end + 1;
                continue;
            }
            // Two-byte escape family (save/restore cursor and similar).
            index = escape + 2;
        }
        self.pending = self.pending[index..].to_owned();
        self.normalize(&text)
    }

    /// Flush a trailing printable fragment when the pty exits.
    pub fn flush(&mut self) -> String {
        let text = if self.pending.starts_with('\u{1b}') {
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        };
        self.pending.clear();
        let normalized = self.normalize(&text);
        if !self.trailing_carriage_return {
            return normalized;
        }
        self.trailing_carriage_return = false;
        format!("{normalized}\n")
    }

    fn normalize(&mut self, text: &str) -> String {
        let complete = if self.trailing_carriage_return {
            format!("\r{text}")
        } else {
            text.to_owned()
        };
        self.trailing_carriage_return = false;
        if let Some(stripped) = complete.strip_suffix('\r') {
            self.trailing_carriage_return = true;
            return normalize_terminal_text(stripped);
        }
        normalize_terminal_text(&complete)
    }
}

/// Normalize CRLF and standalone carriage returns for line-oriented rendering.
#[must_use]
pub fn normalize_terminal_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\u{7}', "")
}

/// The replies one decoded chunk requires from the attached terminal.
///
/// A ConPTY queries the terminal's cursor position with `ESC[6n` at startup and
/// waits for `ESC[<row>;<col>R` before it releases the child's output; a few
/// console programs additionally probe device attributes (`ESC[c`, `ESC[>c`)
/// and expect a primary/secondary DA answer. Answering "cursor at home, VT100
/// class" is what an empty terminal reports.
#[must_use]
pub fn terminal_replies(chunk: &str) -> Vec<&'static str> {
    const CURSOR_POSITION: &str = "\u{1b}[1;1R";
    const PRIMARY_DEVICE_ATTRIBUTES: &str = "\u{1b}[?1;2c";
    const SECONDARY_DEVICE_ATTRIBUTES: &str = "\u{1b}[>0;95;0c";
    let mut replies = Vec::new();
    if chunk.contains("\u{1b}[6n") {
        replies.push(CURSOR_POSITION);
    }
    if chunk.contains("\u{1b}[>c") {
        replies.push(SECONDARY_DEVICE_ATTRIBUTES);
    }
    if chunk.contains("\u{1b}[c") {
        replies.push(PRIMARY_DEVICE_ATTRIBUTES);
    }
    replies
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_sequences_are_removed_and_plain_text_survives() {
        let mut sanitizer = TerminalSanitizer::new();
        assert_eq!(sanitizer.push("hello"), "hello");
        assert_eq!(sanitizer.push("\u{1b}[31mred\u{1b}[0m"), "red");
        assert_eq!(sanitizer.push("\u{1b}]0;title\u{7}after"), "after");
        assert_eq!(sanitizer.push("\u{1b}]0;title\u{1b}\\after"), "after");
    }

    #[test]
    fn a_split_escape_waits_for_the_next_chunk() {
        let mut sanitizer = TerminalSanitizer::new();
        assert_eq!(sanitizer.push("a\u{1b}"), "a");
        assert_eq!(sanitizer.push("[31mb"), "b");
        assert_eq!(sanitizer.flush(), "");
    }

    #[test]
    fn carriage_returns_become_line_breaks_and_bel_is_dropped() {
        let mut sanitizer = TerminalSanitizer::new();
        assert_eq!(sanitizer.push("one\r\ntwo\rthree\u{7}"), "one\ntwo\nthree");
        // A trailing CR is carried so the next chunk starts on a new line.
        assert_eq!(sanitizer.push("four\r"), "four");
        assert_eq!(sanitizer.push("five"), "\nfive");
    }

    #[test]
    fn a_cursor_position_query_produces_the_terminal_reply() {
        assert_eq!(terminal_replies("\u{1b}[6n"), vec!["\u{1b}[1;1R"]);
        assert_eq!(terminal_replies("plain output"), Vec::<&str>::new());
        assert_eq!(terminal_replies("\u{1b}[c"), vec!["\u{1b}[?1;2c"]);
        assert_eq!(terminal_replies("\u{1b}[>c"), vec!["\u{1b}[>0;95;0c"]);
    }
}
