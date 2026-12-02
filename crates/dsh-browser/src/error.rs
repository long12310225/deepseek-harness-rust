//! Machine-routable browser ownership failures.
//!
//! Port of `packages/experimental/browser-use-runtime/src/error.ts` and the
//! message sites in `.../src/index.ts` and `.../src/mcp.ts`. Every code, and
//! every message template below, is the pinned oracle's own text; the provider
//! label is the registered name (`playwright-mcp` for the Playwright route).

/// Every browser ownership failure code, in the oracle's order.
pub const BROWSER_SESSION_ERROR_CODES: [&str; 5] = [
    "BROWSER_FOREIGN_SESSION",
    "BROWSER_LOCKED",
    "BROWSER_OWNER_NOT_LIVE",
    "BROWSER_CLOSED",
    "BROWSER_CLEANUP_FAILED",
];

/// One code from [`BROWSER_SESSION_ERROR_CODES`].
pub type BrowserSessionCode = &'static str;

/// A browser ownership failure carrying a stable code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct BrowserSessionError {
    /// The failure class consumers route on.
    pub code: BrowserSessionCode,
    /// Names the provider, the ownership problem, and the safe next step.
    pub message: String,
}

impl BrowserSessionError {
    /// Build a failure with an explicit code and message.
    #[must_use]
    pub fn new(code: BrowserSessionCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The registry's duplicate-registration failure.
    ///
    /// `browser use provider "{registered}" is already registered`
    #[must_use]
    pub fn provider_already_registered(registered: &str) -> Self {
        Self::new(
            "BROWSER_LOCKED",
            format!("browser use provider \"{registered}\" is already registered"),
        )
    }

    /// The command belongs to another Session's browser.
    #[must_use]
    pub fn foreign_session(label: &str) -> Self {
        Self::new(
            "BROWSER_FOREIGN_SESSION",
            format!("{label}: browser tool belongs to another Session"),
        )
    }

    /// The attached browser is reserved by another Session.
    #[must_use]
    pub fn locked(label: &str) -> Self {
        Self::new(
            "BROWSER_LOCKED",
            format!("{label}: attached browser is already reserved by another Session"),
        )
    }

    /// The calling owner is no longer live, or the provider is disposing.
    #[must_use]
    pub fn owner_not_live(label: &str) -> Self {
        Self::new(
            "BROWSER_OWNER_NOT_LIVE",
            format!("{label}: Session is not a live browser owner"),
        )
    }

    /// The Session's browser closed while the operation was admitted.
    #[must_use]
    pub fn closed(label: &str) -> Self {
        Self::new(
            "BROWSER_CLOSED",
            format!("{label}: Session browser is closing"),
        )
    }

    /// Closing one or more browsers failed.
    #[must_use]
    pub fn cleanup_failed(label: &str) -> Self {
        Self::new(
            "BROWSER_CLEANUP_FAILED",
            format!("{label}: browser cleanup failed"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_unique_and_machine_readable() {
        let mut codes = BROWSER_SESSION_ERROR_CODES.to_vec();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), BROWSER_SESSION_ERROR_CODES.len());
        for code in BROWSER_SESSION_ERROR_CODES {
            assert_eq!(code, code.to_uppercase(), "codes are uppercase");
            assert!(code.starts_with("BROWSER_"), "codes are namespaced");
        }
    }

    #[test]
    fn messages_match_the_oracle_templates() {
        assert_eq!(
            BrowserSessionError::provider_already_registered("playwright-mcp").message,
            "browser use provider \"playwright-mcp\" is already registered"
        );
        assert_eq!(
            BrowserSessionError::foreign_session("playwright-mcp").to_string(),
            "BROWSER_FOREIGN_SESSION: playwright-mcp: browser tool belongs to another Session"
        );
        assert_eq!(
            BrowserSessionError::locked("playwright-mcp").message,
            "playwright-mcp: attached browser is already reserved by another Session"
        );
        assert_eq!(
            BrowserSessionError::owner_not_live("playwright-mcp").message,
            "playwright-mcp: Session is not a live browser owner"
        );
        assert_eq!(
            BrowserSessionError::closed("playwright-mcp").message,
            "playwright-mcp: Session browser is closing"
        );
        assert_eq!(
            BrowserSessionError::cleanup_failed("playwright-mcp").message,
            "playwright-mcp: browser cleanup failed"
        );
    }
}
