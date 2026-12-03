//! Deployment configuration for the DeepSeek cloud synthesizer.
//!
//! Port of `packages/experimental/text-to-speech-deepseek/src/config.ts`.

/// Largest delay a timer accepts, matching Node's `setTimeout` bound.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Registration id and the wait bound of one synthesis request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepSeekTtsConfig {
    /// Unique registration id; `TextToSpeech` selects this exact id.
    pub provider_id: String,
    /// Longest wait, in milliseconds, for the next audio bytes while a
    /// consumer is asking, the first bytes included.
    pub idle_timeout_ms: u64,
}

impl Default for DeepSeekTtsConfig {
    fn default() -> Self {
        Self {
            provider_id: "deepseek-tts".to_owned(),
            idle_timeout_ms: 30_000,
        }
    }
}

/// One validated configuration generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedOptions {
    /// Branded registration id.
    pub provider_id: String,
    /// Validated idle bound.
    pub idle_timeout_ms: u64,
}

impl DeepSeekTtsConfig {
    /// Validate deployment-varying choices.
    ///
    /// # Errors
    ///
    /// An empty provider id or an idle bound outside `1..=MAX_TIMER_DELAY_MS`.
    pub fn resolve(&self) -> Result<ResolvedOptions, DeepSeekTtsConfigError> {
        if self.provider_id.is_empty() {
            return Err(DeepSeekTtsConfigError::EmptyProviderId);
        }
        if self.idle_timeout_ms == 0 || self.idle_timeout_ms > MAX_TIMER_DELAY_MS {
            return Err(DeepSeekTtsConfigError::IdleTimeout {
                value: self.idle_timeout_ms,
            });
        }
        Ok(ResolvedOptions {
            provider_id: self.provider_id.clone(),
            idle_timeout_ms: self.idle_timeout_ms,
        })
    }
}

/// A configuration the provider refuses.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeepSeekTtsConfigError {
    /// The registration id was blank.
    #[error("text-to-speech-deepseek: providerId must not be empty")]
    EmptyProviderId,
    /// The idle bound is outside the timer range.
    #[error(
        "text-to-speech-deepseek: idleTimeoutMs must be between 1 and {MAX_TIMER_DELAY_MS}, got {value}"
    )]
    IdleTimeout {
        /// The rejected value.
        value: u64,
    },
    /// The HTTP client could not be built.
    #[error("text-to-speech-deepseek: HTTP client unavailable: {message}")]
    HttpClient {
        /// The build diagnostic.
        message: String,
    },
}
