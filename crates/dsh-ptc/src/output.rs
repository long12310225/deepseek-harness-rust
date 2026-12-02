//! Combined byte accounting for one run's retained program output.
//!
//! The ledger mirrors the oracle's `OutputLedger`: it charges the JSON
//! serialization of the output array (starting at the two bytes of `[]`, one
//! separator byte per additional entry) so the retained output plus the terminal
//! completion or diagnostic never exceeds `max_bytes`. A terminal diagnostic is
//! prioritized: it is truncated to fit and the output keeps only the prefix that
//! fits beside it.

use crate::types::{PtcFailureKind, PtcOutput, PtcRunFailure, PtcRunResult};

/// One run's combined outer-output ledger; binding values never enter it.
#[derive(Debug)]
pub struct OutputLedger {
    max_bytes: usize,
    bytes: usize,
    entries: usize,
    truncated: bool,
    output: Vec<PtcOutput>,
}

impl OutputLedger {
    /// Create a ledger bounded by `max_bytes`.
    #[must_use]
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            bytes: 2,
            entries: 0,
            truncated: false,
            output: Vec::new(),
        }
    }

    /// Whether captured output has been truncated.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Mark the ledger truncated without admitting more output.
    pub fn discard(&mut self) {
        self.truncated = true;
    }

    /// Admit one ordered text or image entry against the combined budget.
    ///
    /// Returns whether the entry was retained; the first entry that does not fit
    /// stores its surviving prefix and marks the ledger truncated.
    pub fn admit(&mut self, entry: PtcOutput) -> bool {
        if self.truncated {
            return false;
        }
        let separator = usize::from(self.entries > 0);
        let remaining = self.max_bytes.saturating_sub(self.bytes + separator);
        match &entry {
            PtcOutput::Text(text) => {
                if let Some(bytes) = json_string_bytes_within(text, remaining) {
                    self.bytes += bytes + separator;
                    self.entries += 1;
                    self.output.push(entry);
                    return true;
                }
                self.truncated = true;
                let prefix = truncate_json_string_bytes(text, remaining);
                if !prefix.is_empty() {
                    self.output.push(PtcOutput::Text(prefix));
                }
                false
            }
            PtcOutput::Image(_) => {
                let encoded = serde_json::to_string(&serde_json::json!({
                    "type": "image",
                }))
                .map(|encoded| encoded.len())
                .unwrap_or_default();
                if encoded <= remaining {
                    self.bytes += encoded + separator;
                    self.entries += 1;
                    self.output.push(entry);
                    return true;
                }
                self.truncated = true;
                false
            }
        }
    }

    /// Finalize a successful absent-or-JSON completion against the combined cap.
    #[must_use]
    pub fn success(mut self, value: Option<serde_json::Value>) -> PtcRunResult {
        let value_bytes = value.as_ref().map_or(0, |value| {
            serde_json::to_string(value).map_or(usize::MAX, |v| v.len())
        });
        if value_bytes > self.max_bytes.saturating_sub(2) {
            let failure = PtcRunFailure::new(
                PtcFailureKind::OutputLimit,
                format!("completion value exceeded {} bytes", self.max_bytes),
            );
            return self.failure(failure);
        }
        self.retain(value_bytes);
        PtcRunResult {
            sandbox: None,
            value,
            output: self.output,
            output_truncated: self.truncated,
            error: None,
        }
    }

    /// Prioritize the terminal diagnostic without changing its failure kind.
    #[must_use]
    pub fn failure(mut self, error: PtcRunFailure) -> PtcRunResult {
        let available = self.max_bytes.saturating_sub(2);
        let message = truncate_json_string_bytes(&error.message, available);
        if message != error.message {
            self.truncated = true;
        }
        let terminal = serde_json::to_string(&message).map_or(0, |encoded| encoded.len());
        let retained = OutputLedger {
            max_bytes: self.max_bytes.saturating_sub(terminal),
            bytes: 2,
            entries: 0,
            truncated: false,
            output: Vec::new(),
        }
        .keep_prefix(&self.output);
        self.truncated |= retained.1;
        PtcRunResult {
            sandbox: None,
            value: None,
            output: retained.0,
            output_truncated: self.truncated,
            error: Some(PtcRunFailure {
                kind: error.kind,
                message,
            }),
        }
    }

    /// Keep the ordered prefix that fits inside `terminal_bytes`.
    fn retain(&mut self, terminal_bytes: usize) {
        let retained = OutputLedger {
            max_bytes: self.max_bytes.saturating_sub(terminal_bytes),
            bytes: 2,
            entries: 0,
            truncated: false,
            output: Vec::new(),
        }
        .keep_prefix(&self.output);
        self.truncated |= retained.1;
        self.output = retained.0;
    }

    fn keep_prefix(mut self, entries: &[PtcOutput]) -> (Vec<PtcOutput>, bool) {
        for entry in entries {
            if !self.admit(entry.clone()) {
                break;
            }
        }
        (self.output, self.truncated)
    }
}

/// The JSON byte length of one string, if it fits within `available`.
#[must_use]
pub fn json_string_bytes_within(text: &str, available: usize) -> Option<usize> {
    let mut bytes = 2; // the surrounding quotes
    for character in text.chars() {
        bytes += escaped_char_bytes(character);
        if bytes > available {
            return None;
        }
    }
    if bytes > available { None } else { Some(bytes) }
}

/// Truncate `text` so its JSON serialization fits within `available` bytes.
#[must_use]
pub fn truncate_json_string_bytes(text: &str, available: usize) -> String {
    let mut bytes = 2;
    let mut retained = String::new();
    for character in text.chars() {
        let width = escaped_char_bytes(character);
        if bytes + width > available {
            break;
        }
        bytes += width;
        retained.push(character);
    }
    retained
}

/// The JSON-escaped byte width of one character.
fn escaped_char_bytes(character: char) -> usize {
    match character {
        '"' | '\\' => 2,
        '\n' => 2,
        '\r' => 2,
        '\t' => 2,
        '\u{08}' => 2,
        '\u{0c}' => 2,
        control if (control as u32) < 0x20 => 6,
        ascii if ascii.is_ascii() => 1,
        other => other.len_utf8(),
    }
}
