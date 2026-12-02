//! The application menu and the Windows system tray.
//!
//! Oracle: `apps/desktop/src/main.ts` (`applicationItems`, `platformMenus`,
//! `refreshApplicationMenu`) and `apps/desktop/src/tray.ts`.
//!
//! The shell replaces Electron's default menu, so the plan is explicit: on
//! macOS the standard File/Edit/Window menus plus the application menu; on
//! Windows only the hidden developer-tools shortcuts (the client draws its own
//! caption menu through the `windows-menu` IPC); the tray is Windows-only and is
//! the always-present way back to a hidden window.

use crate::deeplink::Platform;
use crate::locale::Messages;

/// What one menu entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuRole {
    /// About panel (macOS) or the shell's own About dialog (Windows).
    About,
    /// Open Settings.
    Settings,
    /// Check for updates.
    CheckForUpdates,
    /// Manage the `dsh` command registration.
    ManageCommand,
    /// Reload the page (development only).
    Reload,
    /// Restart the application and its host (development only).
    Restart,
    /// Toggle developer tools.
    ToggleDevTools,
    /// Hide the application (macOS).
    Hide,
    /// Hide other applications (macOS).
    HideOthers,
    /// Show every application (macOS).
    ShowAll,
    /// Quit with the usual confirmation.
    Quit,
    /// The standard File menu (macOS).
    FileMenu,
    /// The standard Edit menu.
    EditMenu,
    /// Paste and Match Style (macOS Edit menu).
    PasteAndMatchStyle,
    /// The standard Window menu (macOS).
    WindowMenu,
    /// Undo (Windows caption edit menu).
    Undo,
    /// Redo (Windows caption edit menu).
    Redo,
    /// Cut (Windows caption edit menu).
    Cut,
    /// Copy (Windows caption edit menu).
    Copy,
    /// Paste (Windows caption edit menu).
    Paste,
    /// Delete (Windows caption edit menu).
    Delete,
    /// Select all (Windows caption edit menu).
    SelectAll,
}

/// One entry of a menu plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    /// A labelled, actionable entry.
    Item {
        /// The label the shell renders.
        label: String,
        /// What the entry does.
        role: MenuRole,
        /// Whether the entry is selectable.
        enabled: bool,
        /// Accelerator, when the entry shows one.
        accelerator: Option<String>,
    },
    /// A visual separator.
    Separator,
}

impl MenuEntry {
    /// A plain item.
    #[must_use]
    pub fn item(label: &str, role: MenuRole) -> Self {
        Self::Item {
            label: label.to_owned(),
            role,
            enabled: true,
            accelerator: None,
        }
    }

    /// An item whose accelerator is shown.
    #[must_use]
    pub fn accelerated(label: &str, role: MenuRole, accelerator: &str) -> Self {
        Self::Item {
            label: label.to_owned(),
            role,
            enabled: true,
            accelerator: Some(accelerator.to_owned()),
        }
    }

    /// The same entry, enabled or disabled.
    #[must_use]
    pub fn when(mut self, enabled: bool) -> Self {
        if let Self::Item { enabled: state, .. } = &mut self {
            *state = enabled;
        }
        self
    }
}

/// One menu and its entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuPlan {
    /// The menu's top-level label; `None` for a menu the menu bar labels by
    /// role.
    pub label: Option<String>,
    /// The entries, in order.
    pub entries: Vec<MenuEntry>,
}

/// Which caption menu the Windows client asks the shell to pop up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionMenu {
    /// The application menu.
    Application,
    /// The editor menu, which drives the client's own undo history.
    Edit,
}

impl CaptionMenu {
    /// Parse one popup request name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "application" => Some(Self::Application),
            "edit" => Some(Self::Edit),
            _ => None,
        }
    }
}

/// Maximum popup coordinate the shell accepts (`x > 100_000` is refused).
pub const MAX_POPUP_COORDINATE: f64 = 100_000.0;

/// Refusal for a popup request the shell will not serve.
pub const INVALID_POPUP: &str = "desktop menu: invalid popup request";

/// `windows-menu`: validate one popup request.
///
/// # Errors
///
/// [`INVALID_POPUP`] for an unknown menu or an out-of-range coordinate.
pub fn validate_popup(name: &str, x: f64, y: f64) -> Result<CaptionMenu, String> {
    let menu = CaptionMenu::parse(name).ok_or_else(|| INVALID_POPUP.to_owned())?;
    let coordinate =
        |value: f64| value.is_finite() && (0.0..=MAX_POPUP_COORDINATE).contains(&value);
    if !coordinate(x) || !coordinate(y) {
        return Err(INVALID_POPUP.to_owned());
    }
    Ok(menu)
}

/// The application menu the shell sets for one language and platform.
///
/// `in_workspace` enables Settings; `development` adds the reload and restart
/// entries.
#[must_use]
pub fn application_menu(
    messages: &Messages,
    platform: Platform,
    development: bool,
    in_workspace: bool,
) -> Vec<MenuPlan> {
    if platform == Platform::Other {
        return Vec::new();
    }
    if platform != Platform::MacOs {
        // Windows and Linux keep only the hidden developer-tools shortcuts: the
        // application menu is the client's own caption menu.
        return vec![MenuPlan {
            label: None,
            entries: vec![
                MenuEntry::item("", MenuRole::ToggleDevTools).when(false),
                MenuEntry::accelerated("", MenuRole::ToggleDevTools, "F12").when(false),
            ],
        }];
    }
    let mut application = application_items(messages, platform, development, in_workspace);
    application.push(MenuEntry::accelerated(
        "F12",
        MenuRole::ToggleDevTools,
        "F12",
    ));
    let mut edit = edit_items(messages);
    edit.insert(
        6,
        MenuEntry::accelerated(
            "Paste and Match Style",
            MenuRole::PasteAndMatchStyle,
            "Shift+Command+V",
        ),
    );
    let edit = MenuPlan {
        label: None,
        entries: edit,
    };
    vec![
        MenuPlan {
            label: Some(messages.about_product.to_owned()),
            entries: application,
        },
        MenuPlan {
            label: Some(messages.file_menu.to_owned()),
            entries: vec![MenuEntry::item(messages.file_menu, MenuRole::FileMenu)],
        },
        edit,
        MenuPlan {
            label: None,
            entries: vec![MenuEntry::item("Window", MenuRole::WindowMenu)],
        },
    ]
}

/// The entries of the application menu itself.
#[must_use]
pub fn application_items(
    messages: &Messages,
    platform: Platform,
    development: bool,
    in_workspace: bool,
) -> Vec<MenuEntry> {
    let mut entries = vec![
        // Windows has no system About panel, so the shell shows its own dialog.
        MenuEntry::item(messages.about_menu, MenuRole::About),
        MenuEntry::Separator,
        MenuEntry::item(messages.settings_menu, MenuRole::Settings).when(in_workspace),
        MenuEntry::Separator,
        MenuEntry::item(messages.check_updates, MenuRole::CheckForUpdates),
    ];
    if matches!(platform, Platform::MacOs | Platform::Windows) {
        entries.push(MenuEntry::item(
            "Manage dsh Command…",
            MenuRole::ManageCommand,
        ));
    }
    entries.push(MenuEntry::Separator);
    if development {
        entries.push(MenuEntry::item("Reload Page", MenuRole::Reload));
        entries.push(MenuEntry::item("Restart App and Host", MenuRole::Restart));
    }
    entries.push(MenuEntry::item("Developer tools", MenuRole::ToggleDevTools));
    entries.push(MenuEntry::Separator);
    if platform == Platform::MacOs {
        entries.push(MenuEntry::item("Hide DeepSeek Harness", MenuRole::Hide));
        entries.push(MenuEntry::item("Hide Others", MenuRole::HideOthers));
        entries.push(MenuEntry::item("Show All", MenuRole::ShowAll));
        entries.push(MenuEntry::Separator);
    }
    let quit_label = match platform {
        Platform::MacOs => messages.quit_application,
        Platform::Windows => messages.exit_application,
        _ => messages.quit,
    };
    entries.push(MenuEntry::item(quit_label, MenuRole::Quit));
    entries
}

/// The Windows caption edit menu; it drives the client's own undo history.
#[must_use]
pub fn caption_edit_items(messages: &Messages) -> Vec<MenuEntry> {
    edit_items(messages)
}

/// The Edit menu the shell renders on every platform.
#[must_use]
pub fn edit_items(messages: &Messages) -> Vec<MenuEntry> {
    vec![
        MenuEntry::accelerated(messages.undo, MenuRole::Undo, "Ctrl+Z"),
        MenuEntry::accelerated(messages.redo, MenuRole::Redo, "Ctrl+Y"),
        MenuEntry::Separator,
        MenuEntry::accelerated(messages.cut, MenuRole::Cut, "Ctrl+X"),
        MenuEntry::accelerated(messages.copy, MenuRole::Copy, "Ctrl+C"),
        MenuEntry::accelerated(messages.paste, MenuRole::Paste, "Ctrl+V"),
        MenuEntry::item(messages.delete, MenuRole::Delete),
        MenuEntry::Separator,
        MenuEntry::accelerated(messages.select_all, MenuRole::SelectAll, "Ctrl+A"),
    ]
}

/// The tray plan: icon, tooltip, and the Open/Quit context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayPlan {
    /// Whether the shell shows a tray at all (Windows only).
    pub visible: bool,
    /// The tooltip (`aboutProduct`).
    pub tooltip: String,
    /// The context menu, in order.
    pub entries: Vec<MenuEntry>,
}

/// The tray plan for one platform and language.
#[must_use]
pub fn tray_plan(messages: &Messages, platform: Platform) -> TrayPlan {
    TrayPlan {
        visible: platform == Platform::Windows,
        tooltip: messages.about_product.to_owned(),
        entries: vec![
            MenuEntry::item(messages.open_application, MenuRole::About),
            MenuEntry::Separator,
            MenuEntry::item(messages.quit_application, MenuRole::Quit),
        ],
    }
}

/// The tray's three rendered strings: tooltip, open label, quit label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayLabels {
    /// Tooltip (`aboutProduct`).
    pub tooltip: String,
    /// First menu entry (`openApplication`).
    pub open: String,
    /// Last menu entry (`quitApplication`).
    pub quit: String,
}

/// The tray strings one language renders.
#[must_use]
pub fn tray_labels(messages: &Messages) -> TrayLabels {
    TrayLabels {
        tooltip: messages.about_product.to_owned(),
        open: messages.open_application.to_owned(),
        quit: messages.quit_application.to_owned(),
    }
}

/// The quit confirmation copy for one inspection result.
///
/// `None` means quitting interrupts nothing and proceeds without asking.
#[must_use]
pub fn quit_prompt(inspection: QuitInspection, messages: &Messages) -> Option<&'static str> {
    match inspection {
        QuitInspection::Unknown => Some(messages.quit_active_tasks),
        QuitInspection::Known {
            active_tasks: true,
            scheduled_tasks: true,
        } => Some(messages.quit_active_and_scheduled_tasks),
        QuitInspection::Known {
            active_tasks: true,
            scheduled_tasks: false,
        } => Some(messages.quit_active_tasks),
        QuitInspection::Known {
            active_tasks: false,
            scheduled_tasks: true,
        } => Some(messages.quit_scheduled_tasks),
        QuitInspection::Known {
            active_tasks: false,
            scheduled_tasks: false,
        } => None,
    }
}

/// What the host answered about quitting, or that the answer is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitInspection {
    /// The inspection failed or missed its deadline; warn about running tasks
    /// rather than quitting silently.
    Unknown,
    /// The host answered.
    Known {
        /// Whether tasks are still running.
        active_tasks: bool,
        /// Whether scheduled reminders are armed.
        scheduled_tasks: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::{EN, ZH_CN};

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item { label, .. } => label.clone(),
                MenuEntry::Separator => "separator".to_owned(),
            })
            .collect()
    }

    #[test]
    fn the_tray_is_windows_only_with_the_recorded_menu() {
        let plan = tray_plan(&EN, Platform::Windows);
        assert!(plan.visible);
        assert_eq!(plan.tooltip, "DeepSeek Harness");
        assert_eq!(
            labels(&plan.entries),
            vec![
                "Open DeepSeek Harness",
                "separator",
                "Quit DeepSeek Harness"
            ]
        );
        assert!(!tray_plan(&EN, Platform::MacOs).visible);
        assert!(!tray_plan(&EN, Platform::Linux).visible);
        assert_eq!(
            labels(&tray_plan(&ZH_CN, Platform::Windows).entries),
            vec![
                "打开 DeepSeek Harness",
                "separator",
                "退出 DeepSeek Harness"
            ]
        );
    }

    #[test]
    fn the_macos_application_menu_carries_the_full_set() {
        let menu = application_menu(&EN, Platform::MacOs, false, true);
        let application = &menu[0];
        assert_eq!(application.label.as_deref(), Some("DeepSeek Harness"));
        assert_eq!(
            labels(&application.entries),
            vec![
                "About DeepSeek Harness",
                "separator",
                "Settings…",
                "separator",
                "Check for Updates…",
                "Manage dsh Command…",
                "separator",
                "Developer tools",
                "separator",
                "Hide DeepSeek Harness",
                "Hide Others",
                "Show All",
                "separator",
                "Quit DeepSeek Harness",
                "F12",
            ]
        );
        assert_eq!(menu.len(), 4);
        assert_eq!(menu[1].label.as_deref(), Some("File"));
        assert_eq!(
            menu[3].entries[0].clone(),
            MenuEntry::item("Window", MenuRole::WindowMenu)
        );
    }

    #[test]
    fn settings_is_enabled_only_inside_the_workspace() {
        let locked = application_items(&EN, Platform::MacOs, false, false);
        let settings = locked
            .iter()
            .find(|entry| {
                matches!(
                    entry,
                    MenuEntry::Item {
                        role: MenuRole::Settings,
                        ..
                    }
                )
            })
            .expect("settings entry");
        assert_eq!(
            settings,
            &MenuEntry::item("Settings…", MenuRole::Settings).when(false)
        );
        let open = application_items(&EN, Platform::MacOs, false, true);
        assert!(open.contains(&MenuEntry::item("Settings…", MenuRole::Settings)));
    }

    #[test]
    fn development_adds_reload_and_restart() {
        let entries = labels(&application_items(&EN, Platform::MacOs, true, true));
        let reload = entries
            .iter()
            .position(|label| label == "Reload Page")
            .unwrap();
        let restart = entries
            .iter()
            .position(|label| label == "Restart App and Host")
            .unwrap();
        assert_eq!(restart, reload + 1);
        assert!(
            !labels(&application_items(&EN, Platform::MacOs, false, true))
                .contains(&"Reload Page".to_owned())
        );
    }

    #[test]
    fn windows_keeps_only_the_hidden_developer_shortcuts() {
        let menu = application_menu(&EN, Platform::Windows, false, true);
        assert_eq!(menu.len(), 1);
        assert!(menu[0].label.is_none());
        assert!(menu[0].entries.iter().all(|entry| match entry {
            MenuEntry::Item { enabled, .. } => !enabled,
            MenuEntry::Separator => true,
        }));
        assert!(
            labels(&application_items(&EN, Platform::Windows, false, true))
                .contains(&"Exit".to_owned())
        );
    }

    #[test]
    fn the_caption_edit_menu_drives_the_clients_own_history() {
        let entries = caption_edit_items(&EN);
        assert_eq!(
            labels(&entries),
            vec![
                "Undo",
                "Redo",
                "separator",
                "Cut",
                "Copy",
                "Paste",
                "Delete",
                "separator",
                "Select All"
            ]
        );
        assert_eq!(
            entries[0],
            MenuEntry::accelerated("Undo", MenuRole::Undo, "Ctrl+Z")
        );
        assert_eq!(
            entries[8],
            MenuEntry::accelerated("Select All", MenuRole::SelectAll, "Ctrl+A")
        );
    }

    #[test]
    fn validates_caption_popup_requests() {
        assert_eq!(
            validate_popup("application", 10.0, 20.0),
            Ok(CaptionMenu::Application)
        );
        assert_eq!(validate_popup("edit", 0.0, 0.0), Ok(CaptionMenu::Edit));
        for (name, x, y) in [
            ("file", 10.0, 20.0),
            ("application", -1.0, 20.0),
            ("application", 10.0, -1.0),
            ("application", 100_001.0, 20.0),
            ("application", f64::NAN, 20.0),
            ("application", f64::INFINITY, 20.0),
        ] {
            assert_eq!(
                validate_popup(name, x, y).unwrap_err(),
                "desktop menu: invalid popup request",
                "{name} {x} {y}"
            );
        }
    }

    #[test]
    fn asks_before_quitting_when_work_would_be_interrupted() {
        assert_eq!(
            quit_prompt(QuitInspection::Unknown, &EN),
            Some("Running tasks will be interrupted.")
        );
        assert_eq!(
            quit_prompt(
                QuitInspection::Known {
                    active_tasks: true,
                    scheduled_tasks: true
                },
                &EN
            ),
            Some(
                "Running tasks will be interrupted, and scheduled tasks will not run while the app is closed."
            )
        );
        assert_eq!(
            quit_prompt(
                QuitInspection::Known {
                    active_tasks: false,
                    scheduled_tasks: true
                },
                &EN
            ),
            Some("Scheduled tasks will not run while the app is closed.")
        );
        assert_eq!(
            quit_prompt(
                QuitInspection::Known {
                    active_tasks: false,
                    scheduled_tasks: false
                },
                &EN
            ),
            None
        );
    }
}
