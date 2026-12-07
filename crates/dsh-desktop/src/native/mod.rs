//! The shell-owned native capabilities the Web client consumes.
//!
//! Each submodule ports one surface from the oracle's Electron main process and
//! preloads. The decisions that can be made without a window live here (argument
//! validation, the exact refusal texts, the platform command each capability
//! runs, the DOM markers the preloads write); the Tauri application executes
//! the resulting plan.

pub mod boot;
pub mod clipboard;
pub mod directory_picker;
pub mod file_drag;
pub mod file_drag_files;
pub mod files;
pub mod keyboard;
pub mod menu;
pub mod notification;
pub mod open_external;
pub mod shortcuts;
pub mod theme;
pub mod window;

/// Scheme of Desktop-owned application documents (`SCHEME` in `ipc.ts`).
pub const APP_SCHEME: &str = "dsh-app";

/// Origin prefix of the application document the shell owns
/// (`${SCHEME}://app/`).
pub const APP_DOCUMENT_PREFIX: &str = "dsh-app://app/";

/// The only document host the application owns.
pub const APP_HOST: &str = "app";

/// One IPC channel name the preload and the main process share
/// (`DESKTOP_IPC` in `ipc.ts`).
pub mod channels {
    /// `dsh-desktop:file-save`
    pub const FILE_SAVE: &str = "dsh-desktop:file-save";
    /// `dsh-desktop:clipboard-image-read`
    pub const CLIPBOARD_IMAGE_READ: &str = "dsh-desktop:clipboard-image-read";
    /// `dsh-desktop:boot`
    pub const BOOT: &str = "dsh-desktop:boot";
    /// `dsh-desktop:boot-failed`
    pub const BOOT_FAILED: &str = "dsh-desktop:boot-failed";
    /// `dsh-desktop:directory-pick`
    pub const DIRECTORY_PICK: &str = "dsh-desktop:directory-pick";
    /// `dsh-desktop:device-info`
    pub const DEVICE_INFO: &str = "dsh-desktop:device-info";
    /// `dsh-desktop:locale-bootstrap`
    pub const LOCALE_BOOTSTRAP: &str = "dsh-desktop:locale-bootstrap";
    /// `dsh-desktop:native-theme-set`
    pub const NATIVE_THEME_SET: &str = "dsh-desktop:native-theme-set";
    /// `dsh-desktop:window-fullscreen`
    pub const WINDOW_FULLSCREEN: &str = "dsh-desktop:window-fullscreen";
    /// `dsh-desktop:windows-appearance`
    pub const WINDOWS_APPEARANCE: &str = "dsh-desktop:windows-appearance";
    /// `dsh-desktop:windows-menu`
    pub const WINDOWS_MENU: &str = "dsh-desktop:windows-menu";
    /// `dsh-desktop:onboarding-active`
    pub const ONBOARDING_ACTIVE: &str = "dsh-desktop:onboarding-active";
}

/// Refusal texts the IPC boundary answers with.
pub mod refusals {
    /// No captured frame, so ownership cannot be established.
    pub const MISSING_FRAME: &str = "dsh desktop: rejected IPC without a sender frame";
    /// A frame from another origin, or another window.
    pub const UNOWNED_RENDERER: &str = "dsh desktop: rejected IPC from an unowned renderer";
    /// A directory-picker request from a window that does not own the picker.
    pub const UNOWNED_PICKER: &str =
        "dsh desktop: rejected directory picker from an unowned renderer";
    /// A startup-failure report from a subframe.
    pub const NON_PRIMARY_FRAME: &str =
        "dsh desktop: rejected startup failure from a non-primary frame";
    /// A startup-failure report that is not text.
    pub const STARTUP_FAILURE_NOT_TEXT: &str = "dsh desktop: startup failure must be text";
    /// A Platform command from a frame the main window does not own.
    pub const PLATFORM_COMMAND: &str = "Rejected Platform command";
    /// A Platform page the shell does not render.
    pub const PLATFORM_PAGE: &str = "Invalid Platform page";
    /// A Windows caption popup request the shell refuses.
    pub const MENU_POPUP: &str = "desktop menu: invalid popup request";
    /// A Windows caption popup request from another window.
    pub const MENU_SENDER: &str = "desktop menu: rejected sender";
    /// A locale bootstrap request from an unowned frame.
    pub const UNOWNED_LOCALE: &str =
        "desktop welcome: rejected locale request from an unowned frame";
}

/// One captured sender frame, as the IPC boundary sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SenderFrame<'a> {
    /// Frame URL scheme (the `protocol` of a parsed URL).
    pub scheme: &'a str,
    /// Frame URL host (`hostname`).
    pub host: &'a str,
    /// Whether the frame is the window's main frame.
    pub main_frame: bool,
}

/// `assertDesktopSender`: reject anything outside the application's own
/// documents.
///
/// # Errors
///
/// The refusal text for a missing frame or an origin the operation does not
/// own.
pub fn assert_desktop_sender(
    frame: Option<SenderFrame<'_>>,
    hostnames: &[&str],
) -> Result<(), String> {
    let Some(frame) = frame else {
        return Err(refusals::MISSING_FRAME.to_owned());
    };
    if frame.scheme != APP_SCHEME || !hostnames.contains(&frame.host) {
        return Err(refusals::UNOWNED_RENDERER.to_owned());
    }
    Ok(())
}

/// `assertProductSender`: only the current application top frame of the owned
/// main window may call product operations.
///
/// # Errors
///
/// The refusal text when the frame is missing, is not the main frame, or is not
/// the application document.
pub fn assert_product_sender(
    frame: Option<SenderFrame<'_>>,
    is_owned_window: bool,
) -> Result<(), String> {
    assert_desktop_sender(frame, &[APP_HOST])?;
    let Some(frame) = frame else {
        return Err(refusals::UNOWNED_RENDERER.to_owned());
    };
    if !is_owned_window || !frame.main_frame {
        return Err(refusals::UNOWNED_RENDERER.to_owned());
    }
    Ok(())
}

/// Whether one URL is an application document of the owned origin
/// (`startsWith(`${SCHEME}://app/`)`).
#[must_use]
pub fn is_app_document(url: &str) -> bool {
    url.starts_with(APP_DOCUMENT_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_FRAME: SenderFrame<'static> = SenderFrame {
        scheme: APP_SCHEME,
        host: APP_HOST,
        main_frame: true,
    };

    #[test]
    fn rejects_a_request_without_a_sender_frame() {
        assert_eq!(
            assert_desktop_sender(None, &[APP_HOST]).unwrap_err(),
            "dsh desktop: rejected IPC without a sender frame"
        );
    }

    #[test]
    fn accepts_only_application_documents() {
        assert!(assert_desktop_sender(Some(APP_FRAME), &[APP_HOST]).is_ok());
        for frame in [
            SenderFrame {
                scheme: "https",
                host: APP_HOST,
                main_frame: true,
            },
            SenderFrame {
                scheme: APP_SCHEME,
                host: "unowned",
                main_frame: true,
            },
        ] {
            assert_eq!(
                assert_desktop_sender(Some(frame), &[APP_HOST]).unwrap_err(),
                "dsh desktop: rejected IPC from an unowned renderer"
            );
        }
    }

    #[test]
    fn product_operations_require_the_owned_main_frame() {
        assert!(assert_product_sender(Some(APP_FRAME), true).is_ok());
        assert_eq!(
            assert_product_sender(Some(APP_FRAME), false).unwrap_err(),
            "dsh desktop: rejected IPC from an unowned renderer"
        );
        assert_eq!(
            assert_product_sender(
                Some(SenderFrame {
                    main_frame: false,
                    ..APP_FRAME
                }),
                true
            )
            .unwrap_err(),
            "dsh desktop: rejected IPC from an unowned renderer"
        );
    }

    #[test]
    fn identifies_application_documents_and_channels() {
        assert!(is_app_document("dsh-app://app/"));
        assert!(is_app_document("dsh-app://app/session/task-1"));
        assert!(!is_app_document("dsh-app://unowned/index.html"));
        assert!(!is_app_document("http://127.0.0.1:3080/"));
        assert_eq!(channels::DIRECTORY_PICK, "dsh-desktop:directory-pick");
        assert_eq!(channels::NATIVE_THEME_SET, "dsh-desktop:native-theme-set");
        assert_eq!(channels::BOOT, "dsh-desktop:boot");
        assert_eq!(channels::WINDOWS_MENU, "dsh-desktop:windows-menu");
    }
}
