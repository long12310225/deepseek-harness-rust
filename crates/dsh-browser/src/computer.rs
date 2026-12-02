//! The computer-use surface and its explicit platform matrix.
//!
//! Port of `@deepseek-ai/dsh-computer-use` plus the CUA provider surface
//! (`packages/experimental/cua`, `cua-mcp`, `cua-macos`, `cua-windows`).
//!
//! The oracle supports computer use on macOS (Swift helper on macOS
//! Accessibility) and native Windows (.NET helper on Windows UI Automation),
//! and refuses everything else. This crate ports the tool surface and the
//! verdicts, not the native helpers: every route fails closed with the oracle's
//! own unavailable text rather than faking keyboard, pointer, or screen input.

use crate::error::BrowserSessionError;
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// Tool that returns the `cua` API reference.
pub const CUA_GET_API_REFERENCE: &str = "cua_get_api_reference";
/// The program tool that operates desktop applications.
pub const CUA_RUN_CODE: &str = "cua_run_code";
/// Tool that discards the program environment.
pub const CUA_RESET: &str = "cua_reset";

/// The oracle's unavailable text for a Host with no active CUA provider.
pub const NO_PROVIDER: &str = "Computer Use is not available on this Host: the cua-mcp profile has no active CUA provider. Providers exist for macOS and native Windows; on those Hosts the server's stderr names why the provider did not start.";

/// This port ships no native CUA helper, so even a supported platform refuses.
pub const NATIVE_HELPER_NOT_PORTED: &str = "Computer Use is not available in this port: the native CUA helper (macOS Swift or Windows .NET) is not ported, so no desktop input can be dispatched. The browser tool surface is unaffected.";

/// The host platform as the Computer Use bundle sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CuaPlatform {
    /// macOS: the Swift helper on macOS Accessibility.
    MacOs,
    /// Native Windows: the .NET helper on Windows UI Automation.
    Windows,
    /// Linux under WSL: the bundle explicitly does not enable Windows CUA.
    Wsl,
    /// Any other host: the bundle is hidden and enablement is refused.
    Unsupported,
}

impl CuaPlatform {
    /// Detect the platform the way the bundle's row conditions do.
    #[must_use]
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            return Self::MacOs;
        }
        if cfg!(windows) {
            return Self::Windows;
        }
        if cfg!(target_os = "linux")
            && (std::env::var_os("WSL_DISTRO_NAME").is_some()
                || std::env::var_os("WSL_INTEROP").is_some())
        {
            return Self::Wsl;
        }
        Self::Unsupported
    }

    /// The oracle's supported/unsupported verdict for this platform.
    #[must_use]
    pub fn verdict(self) -> CuaVerdict {
        match self {
            Self::MacOs => CuaVerdict {
                supported: true,
                provider: Some("cua-macos"),
                runtime: "Swift helper using macOS Accessibility",
                requirements: &[
                    "Grant Accessibility and Screen Recording to DSH Computer Use.app",
                    "Published packages contain the signed and notarized helper; a source checkout prepares an ad-hoc helper",
                ],
                degradation: None,
            },
            Self::Windows => CuaVerdict {
                supported: true,
                provider: Some("cua-windows"),
                runtime: ".NET helper using Windows UI Automation",
                requirements: &[
                    ".NET 10 SDK on PATH to build the helper, or an absolute helperPath",
                    "An accessible, unlocked interactive Windows session",
                    "Windows Graphics Capture support for screenshots",
                    "The bundle is loaded only on native Windows; it does not enable Windows Computer Use from WSL",
                ],
                degradation: None,
            },
            Self::Wsl => CuaVerdict {
                supported: false,
                provider: None,
                runtime: "none",
                requirements: &[
                    "Run a native Windows DSH Host instead; WSL does not enable Windows Computer Use",
                ],
                degradation: Some(
                    "Computer use is not available in WSL: the Computer Use bundle does not enable Windows Computer Use from WSL. Run a native Windows or macOS DSH Host instead.",
                ),
            },
            Self::Unsupported => CuaVerdict {
                supported: false,
                provider: None,
                runtime: "none",
                requirements: &["A macOS or native Windows DSH Host"],
                degradation: Some(
                    "Computer use is not available on this Host: the Computer Use bundle supports macOS and native Windows Hosts only, and other Hosts hide the bundle and refuse enablement before saving settings.",
                ),
            },
        }
    }
}

/// One platform's computer-use support statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CuaVerdict {
    /// Whether the oracle supports computer use on this platform at all.
    pub supported: bool,
    /// The provider row the bundle loads, when supported.
    pub provider: Option<&'static str>,
    /// The native runtime the provider drives.
    pub runtime: &'static str,
    /// What the platform requires before input is dispatched.
    pub requirements: &'static [&'static str],
    /// The explicit refusal text for an unsupported platform.
    pub degradation: Option<&'static str>,
}

/// Configuration the provider activation would need.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CuaConfig {
    /// Platform this activation runs on; `None` detects the host.
    pub platform: Option<CuaPlatform>,
    /// Absolute path of a prebuilt native helper (`helperPath`).
    pub helper_path: Option<PathBuf>,
}

impl CuaConfig {
    /// The effective platform.
    #[must_use]
    pub fn platform(&self) -> CuaPlatform {
        self.platform.unwrap_or_else(CuaPlatform::current)
    }

    /// The provider name this activation would register, when supported.
    #[must_use]
    pub fn provider_name(&self) -> Option<&'static str> {
        self.platform().verdict().provider
    }
}

/// The oracle's `cua_run_code` program-tool description.
pub const CUA_RUN_CODE_DESCRIPTION: &str = "Run a TypeScript program to observe and operate desktop applications. The global cua object is ready to use; retain application and window objects across calls. Call other session tools directly outside cua_run_code. Use inspect(...values) to display selected text and images.";

/// The oracle's `cua_get_api_reference` description.
pub const CUA_REFERENCE_DESCRIPTION: &str = "Return the complete `cua` API reference that every cua_run_code program must follow: methods, signatures, and operating rules. Call it before the first cua_run_code program of a conversation, and again whenever the reference is no longer in your context or a program fails on an unknown `cua` method. It only reads: nothing on the desktop or in the program environment changes.";

/// The oracle's `cua_reset` description.
pub const CUA_RESET_DESCRIPTION: &str = "Discard the program environment of this connection: every variable, import, and application or window object held by earlier cua_run_code calls. A running cua_run_code program is cancelled. Application access grants and the desktop applications themselves are unaffected; the next cua_run_code call starts a fresh environment. Use it when the environment has become unusable or its retained state must not carry into the next task.";

/// The computer-use tool surface for one provider activation.
#[derive(Debug)]
pub struct ComputerUseTools {
    config: CuaConfig,
}

impl ComputerUseTools {
    /// Build the surface for one activation.
    #[must_use]
    pub fn new(config: CuaConfig) -> Self {
        Self { config }
    }

    /// The activation configuration.
    #[must_use]
    pub fn config(&self) -> &CuaConfig {
        &self.config
    }

    /// The platform verdict this activation reports.
    #[must_use]
    pub fn verdict(&self) -> CuaVerdict {
        self.config.platform().verdict()
    }

    /// Why this activation cannot dispatch input, when it cannot.
    #[must_use]
    pub fn unavailable_reason(&self) -> Option<&'static str> {
        if let Some(degradation) = self.verdict().degradation {
            return Some(degradation);
        }
        // A supported platform still needs its native helper. This port ships
        // none, so it fails closed instead of pretending to click; a configured
        // `helperPath` records the oracle setting but starts no native process.
        Some(NATIVE_HELPER_NOT_PORTED)
    }

    /// The three tools the shipped Computer Use surface exposes.
    #[must_use]
    pub fn tools(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(ComputerTool {
                owner: Arc::clone(self),
                name: CUA_GET_API_REFERENCE,
            }) as Arc<dyn Tool>,
            Arc::new(ComputerTool {
                owner: Arc::clone(self),
                name: CUA_RUN_CODE,
            }) as Arc<dyn Tool>,
            Arc::new(ComputerTool {
                owner: Arc::clone(self),
                name: CUA_RESET,
            }) as Arc<dyn Tool>,
        ]
    }

    /// Refuse every call: no native CUA helper is ported.
    fn refuse(&self, tool: &str) -> ToolError {
        let message = self.unavailable_reason().unwrap_or(NO_PROVIDER);
        ToolError::new("CUA_UNAVAILABLE", format!("{message} (tool: {tool})"))
    }

    /// The tool's model-facing description.
    fn description(&self, name: &str) -> &'static str {
        match name {
            CUA_GET_API_REFERENCE => CUA_REFERENCE_DESCRIPTION,
            CUA_RUN_CODE => CUA_RUN_CODE_DESCRIPTION,
            CUA_RESET => CUA_RESET_DESCRIPTION,
            _ => "",
        }
    }

    /// The tool's parameter schema.
    fn parameters(&self, name: &str) -> Value {
        match name {
            CUA_RUN_CODE => json!({
                "type": "object",
                "properties": {
                    "code": {
                        "type": "string",
                        "description": "The TypeScript program body. The global cua object is ready to use; use inspect(...values) to display selected text and images."
                    },
                    "timeout_ms": {
                        "type": "number",
                        "description": "Optional execution deadline in milliseconds."
                    }
                },
                "required": ["code"],
                "additionalProperties": false
            }),
            _ => json!({"type": "object", "properties": {}, "additionalProperties": false}),
        }
    }
}

struct ComputerTool {
    owner: Arc<ComputerUseTools>,
    name: &'static str,
}

#[async_trait::async_trait]
impl Tool for ComputerTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        self.owner.description(self.name)
    }

    fn parameters(&self) -> Value {
        self.owner.parameters(self.name)
    }

    fn output_schema(&self) -> Value {
        crate::tools::content_output_schema()
    }

    async fn execute(
        &self,
        _arguments: &Value,
        _context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(self.owner.refuse(self.name))
    }
}

/// Register one provider name for a computer-use activation, rejecting a second.
pub fn register_provider(
    registry: &crate::registry::ComputerUseRegistry,
    config: &CuaConfig,
) -> Result<crate::registry::ComputerRegistration, BrowserSessionError> {
    let name = config
        .provider_name()
        .ok_or_else(|| BrowserSessionError::new("CUA_UNAVAILABLE", NO_PROVIDER))?;
    registry.register(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::ComputerUseRegistry;

    #[test]
    fn platform_matrix_matches_the_oracle() {
        let mac = CuaPlatform::MacOs.verdict();
        assert!(mac.supported);
        assert_eq!(mac.provider, Some("cua-macos"));
        assert_eq!(mac.runtime, "Swift helper using macOS Accessibility");
        assert!(
            mac.requirements
                .iter()
                .any(|line| line.contains("Accessibility"))
        );

        let windows = CuaPlatform::Windows.verdict();
        assert!(windows.supported);
        assert_eq!(windows.provider, Some("cua-windows"));
        assert_eq!(windows.runtime, ".NET helper using Windows UI Automation");
        assert!(
            windows
                .requirements
                .iter()
                .any(|line| line.contains(".NET 10 SDK"))
        );
        assert!(
            windows
                .requirements
                .iter()
                .any(|line| line.contains("Graphics Capture"))
        );
        assert!(windows.degradation.is_none());

        let wsl = CuaPlatform::Wsl.verdict();
        assert!(!wsl.supported);
        assert_eq!(wsl.provider, None);
        assert!(wsl.degradation.expect("wsl refusal").contains("WSL"));

        let unsupported = CuaPlatform::Unsupported.verdict();
        assert!(!unsupported.supported);
        assert!(
            unsupported
                .degradation
                .expect("refusal")
                .contains("supports macOS and native Windows")
        );

        // The host platform is one of the matrix rows.
        let current = CuaPlatform::current();
        assert!(matches!(
            current,
            CuaPlatform::MacOs | CuaPlatform::Windows | CuaPlatform::Wsl | CuaPlatform::Unsupported
        ));
    }

    #[test]
    fn every_route_fails_closed_with_an_explicit_reason() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        for platform in [
            CuaPlatform::MacOs,
            CuaPlatform::Windows,
            CuaPlatform::Wsl,
            CuaPlatform::Unsupported,
        ] {
            let tools = Arc::new(ComputerUseTools::new(CuaConfig {
                platform: Some(platform),
                helper_path: None,
            }));
            let list = tools.tools();
            assert_eq!(list.len(), 3);
            for tool in list {
                let error = runtime
                    .block_on(tool.execute(&Value::Null, &ToolContext::new("call", ".")))
                    .expect_err("computer use always fails closed in this port");
                assert_eq!(error.code, "CUA_UNAVAILABLE");
                assert!(
                    error.message.contains("not available"),
                    "{}: {}",
                    tool.name(),
                    error.message
                );
            }
        }
    }

    #[test]
    fn unsupported_hosts_use_the_oracle_no_provider_text() {
        let tools = ComputerUseTools::new(CuaConfig {
            platform: Some(CuaPlatform::Unsupported),
            helper_path: None,
        });
        let reason = tools.unavailable_reason().expect("refusal");
        assert!(reason.contains("supports macOS and native Windows"));
        let supported = ComputerUseTools::new(CuaConfig {
            platform: Some(CuaPlatform::Windows),
            helper_path: Some(PathBuf::from("C:\\cua\\cua-windows.exe")),
        });
        assert_eq!(
            supported.unavailable_reason(),
            Some(NATIVE_HELPER_NOT_PORTED)
        );
    }

    #[test]
    fn tool_definitions_are_the_oracle_text() {
        let tools = Arc::new(ComputerUseTools::new(CuaConfig {
            platform: Some(CuaPlatform::MacOs),
            helper_path: None,
        }));
        let list = tools.tools();
        let names: Vec<&str> = list.iter().map(|tool| tool.name()).collect();
        assert_eq!(names, vec![CUA_GET_API_REFERENCE, CUA_RUN_CODE, CUA_RESET]);
        assert_eq!(list[0].description(), CUA_REFERENCE_DESCRIPTION);
        assert_eq!(list[1].description(), CUA_RUN_CODE_DESCRIPTION);
        assert_eq!(list[2].description(), CUA_RESET_DESCRIPTION);
        assert_eq!(list[1].parameters()["required"], json!(["code"]));
        for tool in &list {
            dsh_tools::assert_supported_json_schema(&tool.parameters()).expect("schema subset");
        }
    }

    #[test]
    fn registration_follows_the_platform_matrix() {
        let registry = ComputerUseRegistry::new();
        let supported = CuaConfig {
            platform: Some(CuaPlatform::Windows),
            helper_path: None,
        };
        let registration = register_provider(&registry, &supported).expect("windows provider");
        assert_eq!(registry.provider_name().as_deref(), Some("cua-windows"));
        drop(registration);
        assert_eq!(registry.provider_name(), None);

        let unsupported = CuaConfig {
            platform: Some(CuaPlatform::Unsupported),
            helper_path: None,
        };
        let error = register_provider(&registry, &unsupported).expect_err("refused");
        assert_eq!(error.code, "CUA_UNAVAILABLE");
        assert_eq!(error.message, NO_PROVIDER);
    }
}
