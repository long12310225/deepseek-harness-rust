//! The ordinary product-analytics vocabulary.
//!
//! Port of `@deepseek-ai/dsh-client-product-analytics/src/events.ts`
//! (`ProductEventMap`): the closed event-name set and, per event, the only
//! attribute names its owning surface may submit. Port of
//! `src/index.ts` (`ProductAnalytics.report`): selected event fields plus the
//! cached static environment, identity, and `app_version`; never message
//! contents or credentials.
//!
//! The allow-list is the privacy enforcement point: a caller cannot add a
//! third-party identifier or a free-text field by naming it in a map, because
//! [`ProductEvent::validate`] rejects any attribute the event does not declare.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::error::TelemetryError;
use crate::event::AttrValue;

/// One approved product event name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductEventName {
    /// Desktop application launch.
    DesktopAppLaunch,
    /// Authentication page view.
    AuthPageView,
    /// Authentication page click.
    AuthPageClick,
    /// API-key save click.
    ApiKeySaveClick,
    /// Onboarding page view.
    OnboardingPageView,
    /// Onboarding page click.
    OnboardingPageClick,
    /// Onboarding popup view.
    OnboardingPopupView,
    /// Onboarding popup click.
    OnboardingPopupClick,
    /// Desktop upgrade click.
    DesktopUpgradeClick,
    /// Desktop upgrade download result.
    DesktopUpgradeDownloadResult,
    /// Desktop upgrade install-and-restart click.
    DesktopUpgradeInstallRestartClick,
    /// Composer send click.
    SendButtonClick,
    /// Model switch.
    ModelSwitch,
    /// Thinking-level switch.
    ThinkingLevelSwitch,
    /// Context compression.
    ContextCompression,
    /// Branch-session click.
    BranchSessionClick,
    /// Sidebar menu click.
    SidebarMenuClick,
    /// More-menu item click.
    MoreMenuItemClick,
    /// Agent-preset switch.
    AgentPresetSwitch,
    /// Code-work-view toggle.
    CodeWorkViewToggle,
    /// Plugin toggle.
    PluginToggle,
    /// Plugin add-button click.
    PluginAddButtonClick,
    /// Plugin install click.
    PluginInstallClick,
    /// Install-plugin result.
    InstallPluginResult,
    /// Confirm-uninstall-plugin.
    ConfirmUninstallPlugin,
}

/// Every approved event name, in the oracle's declaration order.
pub const PRODUCT_EVENT_NAMES: [ProductEventName; 25] = [
    ProductEventName::DesktopAppLaunch,
    ProductEventName::AuthPageView,
    ProductEventName::AuthPageClick,
    ProductEventName::ApiKeySaveClick,
    ProductEventName::OnboardingPageView,
    ProductEventName::OnboardingPageClick,
    ProductEventName::OnboardingPopupView,
    ProductEventName::OnboardingPopupClick,
    ProductEventName::DesktopUpgradeClick,
    ProductEventName::DesktopUpgradeDownloadResult,
    ProductEventName::DesktopUpgradeInstallRestartClick,
    ProductEventName::SendButtonClick,
    ProductEventName::ModelSwitch,
    ProductEventName::ThinkingLevelSwitch,
    ProductEventName::ContextCompression,
    ProductEventName::BranchSessionClick,
    ProductEventName::SidebarMenuClick,
    ProductEventName::MoreMenuItemClick,
    ProductEventName::AgentPresetSwitch,
    ProductEventName::CodeWorkViewToggle,
    ProductEventName::PluginToggle,
    ProductEventName::PluginAddButtonClick,
    ProductEventName::PluginInstallClick,
    ProductEventName::InstallPluginResult,
    ProductEventName::ConfirmUninstallPlugin,
];

impl ProductEventName {
    /// The wire event name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DesktopAppLaunch => "desktop_app_launch",
            Self::AuthPageView => "auth_page_view",
            Self::AuthPageClick => "auth_page_click",
            Self::ApiKeySaveClick => "api_key_save_click",
            Self::OnboardingPageView => "onboarding_page_view",
            Self::OnboardingPageClick => "onboarding_page_click",
            Self::OnboardingPopupView => "onboarding_popup_view",
            Self::OnboardingPopupClick => "onboarding_popup_click",
            Self::DesktopUpgradeClick => "desktop_upgrade_click",
            Self::DesktopUpgradeDownloadResult => "desktop_upgrade_download_result",
            Self::DesktopUpgradeInstallRestartClick => "desktop_upgrade_install_restart_click",
            Self::SendButtonClick => "send_button_click",
            Self::ModelSwitch => "model_switch",
            Self::ThinkingLevelSwitch => "thinking_level_switch",
            Self::ContextCompression => "context_compression",
            Self::BranchSessionClick => "branch_session_click",
            Self::SidebarMenuClick => "sidebar_menu_click",
            Self::MoreMenuItemClick => "more_menu_item_click",
            Self::AgentPresetSwitch => "agent_preset_switch",
            Self::CodeWorkViewToggle => "code_work_view_toggle",
            Self::PluginToggle => "plugin_toggle",
            Self::PluginAddButtonClick => "plugin_add_button_click",
            Self::PluginInstallClick => "plugin_install_click",
            Self::InstallPluginResult => "install_plugin_result",
            Self::ConfirmUninstallPlugin => "confirm_uninstall_plugin",
        }
    }

    /// Parse one wire event name.
    ///
    /// # Errors
    ///
    /// Refuses an event name the vocabulary does not declare.
    pub fn parse(value: &str) -> Result<Self, TelemetryError> {
        PRODUCT_EVENT_NAMES
            .into_iter()
            .find(|name| name.as_str() == value)
            .ok_or_else(|| {
                TelemetryError::invalid(format!(
                    "product-analytics: unsupported event name {value:?}"
                ))
            })
    }

    /// The attribute names this event declares.
    #[must_use]
    pub const fn attributes(self) -> &'static [&'static str] {
        match self {
            Self::DesktopAppLaunch
            | Self::AuthPageView
            | Self::ApiKeySaveClick
            | Self::DesktopUpgradeClick
            | Self::DesktopUpgradeInstallRestartClick
            | Self::PluginAddButtonClick => &[],
            Self::AuthPageClick => &["button_name"],
            Self::OnboardingPageView => &["page_name"],
            Self::OnboardingPageClick => &["page_name", "button_name", "selected_content"],
            Self::OnboardingPopupView => &["popup_name"],
            Self::OnboardingPopupClick => &["popup_name", "button_name"],
            Self::DesktopUpgradeDownloadResult => &["is_success", "error_reason"],
            Self::SendButtonClick => &[
                "session_id",
                "model_name",
                "thinking_effort",
                "run_mode",
                "msg_type",
                "is_new_session",
                "agent_preset",
            ],
            Self::ModelSwitch => &["session_id", "switch_from", "switch_to"],
            Self::ThinkingLevelSwitch => &["session_id", "switch_from", "switch_to", "model_name"],
            Self::ContextCompression => &["session_id", "trigger_type"],
            Self::BranchSessionClick => &[
                "session_id",
                "parent_session_id",
                "parent_message_id",
                "click_position",
            ],
            Self::SidebarMenuClick => &["menu_name", "position"],
            Self::MoreMenuItemClick => &["region", "action"],
            Self::AgentPresetSwitch => &["switch_from", "switch_to", "code_work_view_enabled"],
            Self::CodeWorkViewToggle => &["is_enabled"],
            Self::PluginToggle => &["plugin_name", "plugin_type", "is_enabled", "is_builtin"],
            Self::PluginInstallClick => &["input_value"],
            Self::InstallPluginResult => &[
                "input_value",
                "is_success",
                "error_reason",
                "duration",
                "plugin_name",
            ],
            Self::ConfirmUninstallPlugin => &["plugin_name"],
        }
    }
}

/// Static environment attribute names the report adds beside the event fields.
pub const ENVIRONMENT_ATTRIBUTES: [&str; 11] = [
    "os_name",
    "os_version",
    "os_version_full",
    "os_build",
    "os_arch",
    "app_arch",
    "cpu_model",
    "cpu_logical_count",
    "cpu_physical_core_count",
    "memory_total_bytes",
    "missing_fields",
];

/// Report-envelope attribute names the desktop adapter adds.
pub const REPORT_ENVELOPE_ATTRIBUTES: [&str; 4] =
    ["app_version", "device_id", "user_id", "missing_fields"];

/// One correlated product event ready for the collector.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductEvent {
    /// Approved event name.
    pub event_name: String,
    /// Selected attributes only.
    pub attributes: BTreeMap<String, AttrValue>,
    /// Unix epoch milliseconds.
    pub timestamp: u64,
}

impl ProductEvent {
    /// Start one event with no attributes.
    #[must_use]
    pub fn new(name: ProductEventName, timestamp: u64) -> Self {
        Self {
            event_name: name.as_str().to_owned(),
            attributes: BTreeMap::new(),
            timestamp,
        }
    }

    /// Add one declared attribute.
    ///
    /// # Errors
    ///
    /// Refuses an attribute this event does not declare, so no free-text or
    /// identifier field can be smuggled onto the wire.
    pub fn with_attribute(
        mut self,
        key: impl Into<String>,
        value: impl Into<AttrValue>,
    ) -> Result<Self, TelemetryError> {
        let key = key.into();
        self.insert_attribute(&key, value.into())?;
        Ok(self)
    }

    /// Add the approved static environment fields.
    ///
    /// # Errors
    ///
    /// Refuses a key outside [`ENVIRONMENT_ATTRIBUTES`].
    pub fn with_environment(
        mut self,
        environment: impl IntoIterator<Item = (String, AttrValue)>,
    ) -> Result<Self, TelemetryError> {
        for (key, value) in environment {
            if !ENVIRONMENT_ATTRIBUTES.contains(&key.as_str()) {
                return Err(TelemetryError::invalid(format!(
                    "product-analytics: attribute {key:?} is not an approved environment field"
                )));
            }
            self.attributes.insert(key, value);
        }
        Ok(self)
    }

    /// Validate every attribute against the declared allow-list.
    ///
    /// # Errors
    ///
    /// Refuses an event name the vocabulary does not declare or an attribute the
    /// event does not declare.
    pub fn validate(&self) -> Result<(), TelemetryError> {
        let name = ProductEventName::parse(&self.event_name)?;
        let declared = name.attributes();
        for key in self.attributes.keys() {
            if !declared.contains(&key.as_str()) {
                return Err(TelemetryError::invalid(format!(
                    "product-analytics: attribute {key:?} is not declared for event {:?}",
                    self.event_name
                )));
            }
        }
        Ok(())
    }

    fn insert_attribute(&mut self, key: &str, value: AttrValue) -> Result<(), TelemetryError> {
        let name = ProductEventName::parse(&self.event_name)?;
        if !name.attributes().contains(&key) {
            return Err(TelemetryError::invalid(format!(
                "product-analytics: attribute {key:?} is not declared for event {:?}",
                self.event_name
            )));
        }
        self.attributes.insert(key.to_owned(), value);
        Ok(())
    }
}
