//! Fixed-size frames of whole 16-bit samples cut from a PCM byte stream.
//!
//! Ports `frames.ts` as a stateful framer the host feeds chunks to; `finish`
//! drops a final odd byte and emits the remaining whole samples.

/// Re-cuts a 16-bit PCM byte stream that may split anywhere into frames.
#[derive(Clone, Debug)]
pub struct PcmFramer {
    pending: Vec<u8>,
    frame_bytes: usize,
}

impl PcmFramer {
    /// Build a framer with the given even, positive frame size.
    #[must_use]
    pub fn new(frame_bytes: usize) -> Self {
        Self {
            pending: Vec::new(),
            frame_bytes,
        }
    }

    /// Append one chunk and return every complete frame now available.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(chunk);
        let mut frames = Vec::new();
        if self.frame_bytes == 0 {
            return frames;
        }
        while self.pending.len() >= self.frame_bytes {
            let rest = self.pending.split_off(self.frame_bytes);
            frames.push(std::mem::replace(&mut self.pending, rest));
        }
        frames
    }

    /// End the stream, dropping one final odd byte.
    #[must_use]
    pub fn finish(mut self) -> Option<Vec<u8>> {
        let whole = self.pending.len() - self.pending.len() % 2;
        self.pending.truncate(whole);
        (!self.pending.is_empty()).then_some(self.pending)
    }
}
