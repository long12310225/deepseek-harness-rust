//! Provider configuration for the browser-use tool surface.
//!
//! Port of `BrowserMcpConfig` / `validateBrowserMcpConfig` from
//! `packages/experimental/browser-use-runtime/src/mcp.ts`. The oracle keeps the
//! browser choice fixed for one provider activation: launch an isolated
//! Chromium per live Session, or attach one Session to an existing browser.
//! Every field is explicit; nothing is inferred from the environment except the
//! Playwright/browser locations named by [`BrowserHostConfig`].

use std::path::PathBuf;

/// How the provider obtains its browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserMode {
    /// Launch a new isolated Chromium browser for each live Session.
    Launch,
    /// Exclusively attach one live Session to an existing browser.
    Attach {
        /// HTTP(S) debugging URL or WS(S) browser debugging endpoint.
        endpoint: String,
    },
}

/// Screenshot resolution scale (`browser_take_screenshot.scale`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewportScale {
    /// Screenshot sized in CSS pixels (smaller, consistent across devices).
    #[default]
    Css,
    /// High-resolution screenshot using device pixels.
    Device,
}

impl ViewportScale {
    /// The wire value the pinned server renders into generated code.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Css => "css",
            Self::Device => "device",
        }
    }
}

/// One opt-in capability group (`--caps`).
///
/// The pinned server gates extra tools behind `--caps`. This port implements the
/// `vision` group — coordinate mouse input, including wheel scrolling — and
/// reports the others as not ported instead of silently exposing their tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserCapability {
    /// Coordinate mouse tools, the pinned server's `--caps=vision`.
    Vision,
    /// PDF export (`--caps=pdf`); not ported.
    Pdf,
    /// Recorder, tracing, and annotation (`--caps=devtools`); not ported.
    DevTools,
}

impl BrowserCapability {
    /// The `--caps` spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vision => "vision",
            Self::Pdf => "pdf",
            Self::DevTools => "devtools",
        }
    }
}

/// Whether image content blocks reach the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageResponses {
    /// Send image responses to the caller.
    #[default]
    Allow,
    /// Omit image responses; screenshots become the diagnostic text block.
    Omit,
}

/// Browser window size used for a launched browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowserViewport {
    /// Width in CSS pixels.
    pub width: u32,
    /// Height in CSS pixels.
    pub height: u32,
}

impl Default for BrowserViewport {
    fn default() -> Self {
        // The pinned server's default viewport size.
        Self {
            width: 1280,
            height: 720,
        }
    }
}

/// Bounds applied to one screenshot before it reaches the model.
///
/// The oracle enforces image limits at the attachment-store admission seam and
/// reports a refusal with the image diagnostic text. This crate applies the
/// configured bounds earlier so a run without an attachment store still gets a
/// bounded result instead of an oversized block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenshotLimits {
    /// Maximum encoded image bytes.
    pub max_bytes: usize,
    /// Maximum image width in device pixels.
    pub max_width: u32,
    /// Maximum image height in device pixels.
    pub max_height: u32,
}

impl Default for ScreenshotLimits {
    fn default() -> Self {
        Self {
            max_bytes: 4 * 1024 * 1024,
            max_width: 3840,
            max_height: 2160,
        }
    }
}

/// One provider activation's browser configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserConfig {
    /// Launch or attach.
    pub mode: BrowserMode,
    /// Launch without a visible window.
    pub headless: bool,
    /// Chromium executable for launch; omission uses the helper's discovery.
    pub executable_path: Option<PathBuf>,
    /// Per-call timeout override in milliseconds; omission uses the host default.
    pub tool_call_timeout_ms: Option<u64>,
    /// Directory for snapshot, console, and screenshot files.
    ///
    /// Relative values resolve against the invoking tool call's working
    /// directory. `None` uses the session working directory itself.
    pub output_dir: Option<PathBuf>,
    /// Window size for a launched browser.
    pub viewport: BrowserViewport,
    /// Action timeout in milliseconds (the pinned server's `--timeout-action`).
    pub action_timeout_ms: u64,
    /// Navigation timeout in milliseconds (`--timeout-navigation`).
    pub navigation_timeout_ms: u64,
    /// Delay after each action while triggered work settles
    /// (`--timeout-settle`, the pinned server's default is 500 ms).
    pub settle_timeout_ms: u64,
    /// Whether image content blocks reach the caller.
    pub image_responses: ImageResponses,
    /// Bounds applied to one screenshot.
    pub screenshot_limits: ScreenshotLimits,
    /// Opt-in capability groups (`--caps`); empty is the default catalog.
    pub caps: Vec<BrowserCapability>,
}

impl BrowserConfig {
    /// Launch an isolated headless browser with the pinned server's defaults.
    #[must_use]
    pub fn launch_headless() -> Self {
        Self {
            mode: BrowserMode::Launch,
            headless: true,
            executable_path: None,
            tool_call_timeout_ms: None,
            output_dir: None,
            viewport: BrowserViewport::default(),
            action_timeout_ms: 5_000,
            navigation_timeout_ms: 60_000,
            settle_timeout_ms: 500,
            image_responses: ImageResponses::default(),
            screenshot_limits: ScreenshotLimits::default(),
            caps: Vec::new(),
        }
    }

    /// Attach to an existing browser debugging endpoint.
    #[must_use]
    pub fn attach(endpoint: impl Into<String>) -> Self {
        Self {
            mode: BrowserMode::Attach {
                endpoint: endpoint.into(),
            },
            ..Self::launch_headless()
        }
    }

    /// Whether this activation reserves an externally owned browser.
    #[must_use]
    pub fn is_exclusive(&self) -> bool {
        matches!(self.mode, BrowserMode::Attach { .. })
    }

    /// Reject a configuration the provider cannot honor, before any resource is
    /// acquired. Endpoint texts are the oracle's own.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(path) = &self.executable_path
            && (path.as_os_str().is_empty() || path.to_string_lossy().trim().is_empty())
        {
            return Err("executablePath must be a non-empty path".to_owned());
        }
        if let Some(0) = self.tool_call_timeout_ms {
            return Err("toolCallTimeoutMs must be at least 1".to_owned());
        }
        if self.viewport.width == 0 || self.viewport.height == 0 {
            return Err("viewport width and height must be positive".to_owned());
        }
        if self.action_timeout_ms == 0 || self.navigation_timeout_ms == 0 {
            return Err("action and navigation timeouts must be positive".to_owned());
        }
        let limits = self.screenshot_limits;
        if limits.max_bytes == 0 || limits.max_width == 0 || limits.max_height == 0 {
            return Err("screenshot limits must be positive".to_owned());
        }
        for capability in &self.caps {
            if !matches!(capability, BrowserCapability::Vision) {
                return Err(format!(
                    "browser capability \"{}\" is not ported",
                    capability.as_str()
                ));
            }
        }
        if let BrowserMode::Attach { endpoint } = &self.mode {
            validate_endpoint(endpoint)?;
        }
        Ok(())
    }
}

/// Validate one attach endpoint exactly as the oracle does.
///
/// Both failure texts are the oracle's own strings.
pub fn validate_endpoint(endpoint: &str) -> Result<(), String> {
    let parsed = url::Url::parse(endpoint)
        .map_err(|_| "browser endpoint must be a valid HTTP(S) or WS(S) URL".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss")
        || endpoint.chars().any(char::is_whitespace)
    {
        return Err(
            "browser endpoint must be a valid HTTP(S) or WS(S) URL without whitespace".to_owned(),
        );
    }
    // The oracle's pattern also requires a non-empty authority: `scheme://host`.
    if parsed.host_str().is_none() {
        return Err("browser endpoint must be a valid HTTP(S) or WS(S) URL".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_launch_matches_the_pinned_server_defaults() {
        let config = BrowserConfig::launch_headless();
        assert_eq!(config.mode, BrowserMode::Launch);
        assert!(config.headless);
        assert!(config.validate().is_ok());
        assert!(!config.is_exclusive());
        let viewport = BrowserViewport::default();
        assert_eq!((viewport.width, viewport.height), (1280, 720));
        assert_eq!(ViewportScale::default().as_str(), "css");
        assert_eq!(ImageResponses::default(), ImageResponses::Allow);
    }

    #[test]
    fn attach_endpoints_use_the_oracle_texts() {
        assert_eq!(
            validate_endpoint("not a url").expect_err("invalid"),
            "browser endpoint must be a valid HTTP(S) or WS(S) URL"
        );
        assert_eq!(
            validate_endpoint("ftp://127.0.0.1:9222").expect_err("scheme"),
            "browser endpoint must be a valid HTTP(S) or WS(S) URL without whitespace"
        );
        assert_eq!(
            validate_endpoint("http://127.0.0.1:9222/a b").expect_err("whitespace"),
            "browser endpoint must be a valid HTTP(S) or WS(S) URL without whitespace"
        );
        assert!(validate_endpoint("http://127.0.0.1:9222").is_ok());
        assert!(validate_endpoint("ws://127.0.0.1:9222/devtools/browser/abc").is_ok());
        let attached = BrowserConfig::attach("http://127.0.0.1:9222");
        assert!(attached.is_exclusive());
        assert!(attached.validate().is_ok());
    }

    #[test]
    fn rejects_unusable_numeric_fields() {
        let mut config = BrowserConfig::launch_headless();
        config.tool_call_timeout_ms = Some(0);
        assert_eq!(
            config.validate().unwrap_err(),
            "toolCallTimeoutMs must be at least 1"
        );
        let mut config = BrowserConfig::launch_headless();
        config.viewport.width = 0;
        assert_eq!(
            config.validate().unwrap_err(),
            "viewport width and height must be positive"
        );
        let mut config = BrowserConfig::launch_headless();
        config.screenshot_limits.max_bytes = 0;
        assert_eq!(
            config.validate().unwrap_err(),
            "screenshot limits must be positive"
        );
    }
}
