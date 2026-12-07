//! Rust <-> Node sidecar bridge (D-004: plugins run in the Node sidecar on
//! original Cordis; Rust types never cross into the JS host).
//!
//! The sidecar (`sidecar/plugin-host`) boots one profile's Cordis tree from
//! `$DSH_HOME/profiles/<profile>` over the published Loader and speaks
//! newline-delimited JSON-RPC 2.0 on stdio. This crate is the client half:
//!
//! - [`SidecarClient`] spawns and supervises the process, correlates requests,
//!   answers sidecar-initiated `service/invoke` requests, and fans notifications
//!   out to subscribers. A dead process fails every pending call instead of
//!   hanging, and later calls fail with `PLUGIN_HOST_CLOSED`.
//! - [`PluginBridge`] performs the `initialize` handshake, keeps the live
//!   inventory (tools, commands, settings namespaces, client-module rows,
//!   loader rows, plugin failures), and exposes package install, uninstall,
//!   repair, compatibility preflight, reload, and teardown.
//! - [`SidecarTool`] forwards one plugin tool through
//!   [`dsh_tools::ToolRegistry`]; [`ToolInstallation`] disposes the set again.
//! - [`ServiceHost`] is how Rust answers a plugin's service call. The sidecar
//!   never sees a Rust type: arguments and results are JSON values, and a
//!   failure keeps a stable code (`SERVICE_NOT_FOUND`, or the service's own).
//! - [`preflight`] evaluates a plugin's `engines.dsh` or DSH peer ranges against
//!   the harness version, applies the profile's exact-version exemptions, and
//!   renders the oracle's refusal text.
//!
//! # Hot reload
//!
//! The sidecar watches the profile's configuration inputs (its root
//! `cordis.yml`, `cordis.patch.yml`, the home-level patch file, launch overlays,
//! and the manifest's bundle list) with the oracle's debounce and coalescing,
//! and applies a settled edit through the same path `plugins/reload` uses. Each
//! completed reload publishes one [`ReloadEvent`] on [`PluginBridge::reloads`]:
//! the boundary is the oracle's `app-boot/config-reload` event, which the
//! sidecar emits after every frame the reload changed, so the delta is computed
//! against the previous boundary. A configuration the sidecar cannot compose is
//! contained — the running tree keeps serving and the watcher reports
//! `plugin/failed` with `phase: "reload"` — which surfaces as a [`ReloadEvent`]
//! carrying [`PluginFailure`] and an empty delta.
//!
//! Replacing a changed *module* (a plugin entry point's own file) needs Node's
//! internal ESM loader cache, which the oracle requires `--expose-internals` for.
//! This host runs without it, so the handshake reports
//! `capabilities.hotModules: false`, a changed entry point is reported as the
//! oracle's `hmr/change` event, and its code applies after a restart.
//!
//! # Protocol revision
//!
//! [`protocol::PROTOCOL_VERSION`] is 2. The handshake reports the profile
//! composition (bundle layers, then the profile's own patch file, then the
//! home-level patch file, then launch overlays), every registration the tree
//! made, and the startup findings that did not prevent boot. Revision 2 also
//! carries `plugins/install`, `plugins/uninstall`, and `plugins/repair` with
//! typed request and report frames; `plugins/repair` and `-32041` extend the
//! frame set without changing the handshake. Hot reload adds the `watch`
//! initialize section, the `watch`/`hotModules` capability flags, and the
//! `plugins/changed` and `app-boot/config-reload` frames, all additive.
//!
//! # Crash containment
//!
//! A plugin that throws while activating leaves a `failed` row and a
//! `plugin/failed` notification; the host keeps serving. A plugin that kills
//! the process ends every in-flight call with [`BridgeError::Crashed`] and
//! publishes [`PluginNotification::Exited`] with the exit code; the caller
//! decides whether to restart.
//!
//! # Known limitations
//!
//! - Tools a plugin registers *after* [`PluginBridge::register_tools`] need
//!   another call: the published [`dsh_tools::ToolRegistry`] is owned and
//!   published by the caller, so this crate cannot mutate it incrementally.
//!   [`PluginBridge::tool_names`] is always current, and [`ReloadStream`]
//!   reports what a reload added so the caller can re-register.
//! - A changed plugin entry point is not replaced in place (it needs Node's
//!   internal ESM loader); the sidecar reports `hmr/change` and the new code
//!   applies after a restart. Configuration changes do apply in place.
//! - `plugins/reload` also recomposes on request; a watch is configured through
//!   [`SidecarConfig::with_watch`] (or the sidecar's defaults). `settings/update`
//!   is refused by the sidecar with `-32020` (`owner: "W8.1"`) because profile
//!   patch writes belong to the Rust settings service.
//! - The market catalog and its UI are W7.4; this crate owns the compatibility
//!   preflight and the install/upgrade result contract they consume.
//! - There is no automatic restart after a crash: [`PluginBridge::start`]
//!   reports the failure and the supervisor (W6.3) owns the policy.

#![forbid(unsafe_code)]

pub mod bridge;
pub mod client;
pub mod error;
pub mod preflight;
pub mod protocol;
pub mod service;
pub mod startup;
pub mod tool;

pub use bridge::{
    EventSubscription, InstallReport, InventoryDelta, InventorySnapshot, PackageManager,
    PackageOutcome, PluginBridge, ReloadEvent, ReloadStream,
};
pub use client::{SidecarClient, SidecarConfig};
pub use error::{BridgeError, ServiceError};
pub use preflight::{
    COMPATIBILITY_FILENAME, CompatibilityIssue, CompatibilityVerdict, Exemptions, PreflightError,
    ProfileCompatibility, evaluate, read_profile_compatibility, read_version_exemptions,
    set_version_exemption, validate_version_exemption, verdict,
};
pub use protocol::{
    AgentCapabilities, BundleChange, Capabilities, ClientModuleRow, CommandDescriptor, EventFrame,
    IndexInjectionPlacement, IndexInjectionRow, InitializeParams, InitializeResult, InstallParams,
    InstalledProfilePackage, PatchLayer, PluginChange, PluginFailure, PluginNotification,
    PluginRow, ProfileInfo, ProfileRef, RepairParams, RepairReport, ServerInfo, SettingsNamespace,
    SkippedBundle, ToolDescriptor, UninstallParams, UninstallReport, WatchOptions,
};
pub use service::{NoServices, ServiceHost};
pub use startup::{
    HARNESS_VERSION_ENV, PROFILE_DIR_ENV, SIDECAR_ENTRY_ENV, SIDECAR_NODE_ENV, start,
    start_from_env,
};
pub use tool::{SidecarTool, ToolInstallation, ToolSet};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_revision_and_codes_are_stable() {
        assert_eq!(protocol::PROTOCOL_VERSION, 2);
        assert_eq!(protocol::codes::TOOL_FAILED, -32011);
        assert_eq!(protocol::codes::PLUGIN_LOAD_FAILED, -32030);
        assert_eq!(protocol::codes::INSTALL_FAILED, -32040);
        assert_eq!(protocol::codes::REPAIR_FAILED, -32041);
        assert_eq!(protocol::SERVER_NAME, "@dsh-rust/plugin-host");
    }

    #[test]
    fn initialize_params_serialize_the_wire_spelling() {
        let params = InitializeParams::new(ProfileRef::named("headless", "/home/user/.dsh"));
        let value = serde_json::to_value(&params).expect("serialize");
        assert_eq!(
            value,
            serde_json::json!({
                "protocolVersion": 2,
                "profile": {"name": "headless", "home": "/home/user/.dsh"},
            })
        );
    }

    #[test]
    fn a_tool_descriptor_keeps_the_camel_case_field_names() {
        let descriptor: ToolDescriptor = serde_json::from_value(serde_json::json!({
            "name": "fixture_echo",
            "description": "Echo.",
            "parameters": {"type": "object"},
            "outputSchema": {"type": "object"},
            "plugin": "include:fixture-basic",
        }))
        .expect("deserialize");
        assert_eq!(descriptor.name, "fixture_echo");
        assert_eq!(descriptor.plugin, "include:fixture-basic");
        assert_eq!(
            descriptor.output_schema,
            Some(serde_json::json!({"type": "object"}))
        );
    }

    #[test]
    fn failure_codes_and_tool_projection() {
        let error = BridgeError::Crashed {
            status: "code 7".to_owned(),
        };
        assert_eq!(error.code(), "PLUGIN_HOST_CRASHED");
        let projection = error.to_tool_error("tool \"fixture_echo\"");
        assert_eq!(projection.code, "PLUGIN_HOST_CRASHED");
        assert!(projection.message.contains("code 7"));
    }

    #[test]
    fn a_detached_tool_set_registers_nothing() {
        let set = ToolSet::detached();
        assert!(set.names().is_empty());
        let registry = dsh_tools::ToolRegistry::new();
        let installation = set.register_into(&registry);
        assert!(installation.names().is_empty());
        assert_eq!(installation.dispose(&registry), 0);
    }
}
