//! Browser-use and computer-use parity surface.
//!
//! # Oracle
//!
//! `@deepseek-ai/dsh-browser-use` and `@deepseek-ai/dsh-computer-use` are
//! registration-only services: the model-facing tools come from the provider
//! (`@playwright/mcp` 0.0.80 for the Playwright route, `cua`/Cua Driver for the
//! desktop routes). This crate ports both halves:
//!
//! - [`tools`] — the pinned Playwright MCP server's default tool catalog (23
//!   tools) served natively over a Playwright-driven Node helper
//!   (`tools/browser-host/host.mjs`). The model-facing names keep the oracle's
//!   MCP namespace (`mcp__playwright-mcp__<tool>`), and the result frames
//!   (`### Ran Playwright code`, `### Page`, `### Snapshot`, `### Result`,
//!   `### Events`, `### Error`) are the pinned server's own text.
//! - [`snapshot`] — the accessibility projection and its `[ref=eN]` references.
//! - [`registry`] — the exclusive provider-name slots of both services, with
//!   their disposal contract.
//! - [`computer`] — the computer-use tool surface plus the explicit platform
//!   matrix; every route fails closed instead of faking native input.
//!
//! # How the oracle drives the browser
//!
//! `@deepseek-ai/dsh-experimental-browser-use-playwright-mcp` resolves
//! `@playwright/mcp@0.0.80`'s `cli.js` and starts it under the current Node
//! executable with `--browser chromium`, plus `--isolated --headless`
//! (`launch`) or `--cdp-endpoint <url>` (`attach`), and clears inherited
//! `PLAYWRIGHT_MCP_*` variables. It requires Node 18+, the pinned Playwright
//! package, and a Chromium build (upstream's install, or `executablePath`).
//! This crate needs the same three things: `node`, a `playwright` install
//! (`tools/playwright/node_modules` on this host), and Chromium; attach mode
//! needs a browser exposing a CDP endpoint instead.
//!
//! # What the model sees
//!
//! A successful call is one text block: the server's sections in order (`Result`,
//! `Ran Playwright code`, `Page`, `Open tabs`, `Snapshot`, `Events`). A failed
//! call is `### Error` plus the failure text and is reported as a tool failure.
//! A screenshot adds an `image` content block when a route admits images;
//! otherwise the block is replaced by the oracle's exact diagnostic
//! [`render::image_diagnostic`].
//!
//! The oracle records no browser-specific session event: the tool call and its
//! result are the whole record, so this crate adds none.
//!
//! # Deviations from the oracle
//!
//! - There is no MCP transport: tool names keep the `mcp__playwright-mcp__`
//!   prefix so the catalog a Session records matches, but calls dispatch
//!   directly to the helper over newline JSON-RPC.
//! - Accessibility projection is this crate's own ARIA walker, not Chromium's
//!   full ARIA algorithm. Roles, accessible names, `[ref=eN]`, `/url`,
//!   `/placeholder`, `[level=N]`, `[active]`, `[cursor=pointer]`, and
//!   `- text:` runs follow the pinned server's format; exotic roles and
//!   `[box=…]` coordinates are format-compatible but not byte-identical.
//! - Capability-gated tools (`--caps=vision|pdf|devtools`: coordinate mouse
//!   tools, PDF export, tracing, video, annotation) are not ported and are not
//!   registered; only the default catalog is exposed.
//! - `browser_network_requests` prints this crate's documented entry format for
//!   requests; the pinned server's per-entry line is not recorded in the
//!   oracle tree.

#![forbid(unsafe_code)]

pub mod computer;
pub mod config;
pub mod error;
pub mod host;
pub mod linux_cua;
pub mod registry;
pub mod render;
pub mod snapshot;
pub mod tools;

pub use config::{
    BrowserCapability, BrowserConfig, BrowserMode, BrowserViewport, ImageResponses,
    ScreenshotLimits, ViewportScale,
};
pub use error::{BROWSER_SESSION_ERROR_CODES, BrowserSessionCode, BrowserSessionError};
pub use host::{BrowserHost, BrowserHostConfig, HostError, HostResult};
pub use registry::{
    BrowserRegistration, BrowserUseRegistry, ComputerRegistration, ComputerUseRegistry,
};
pub use tools::{
    BROWSER_PROVIDER_NAME, BrowserTools, browser_tool_names, tool_namespace, vision_tool_names,
};
