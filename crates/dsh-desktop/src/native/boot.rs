//! The boot handshake and the document globals the client reads.
//!
//! Oracle: `apps/desktop/src/preload-app.ts` (the `contextBridge` surface),
//! `apps/desktop/src/main.ts` (`dsh-desktop:boot` / `dsh-desktop:boot-failed`),
//! and `apps/desktop/src/preload-{platform,theme,windows}.ts` (the document
//! markers).
//!
//! The client decides whether it runs under a desktop shell from these globals
//! alone: `dshDesktop` (with `protocolVersion: 1`), the two renderer globals
//! `__DSH_DIRECTORY_PICKER__` and `__DSH_HOST_PATHS__`, `dshDesktopBoot`,
//! `dshOnboarding`, `dshPlatform`, and `__DSH_LOCALE__`. When a global is
//! absent the client falls back to its browser behaviour, so a script that
//! cannot provide one must not define it.

use serde_json::Value;

/// Global carrying the product API (`dshDesktop`).
pub const DESKTOP_GLOBAL: &str = "dshDesktop";

/// Global carrying the native directory pick (`__DSH_DIRECTORY_PICKER__`).
pub const DIRECTORY_PICKER_GLOBAL: &str = "__DSH_DIRECTORY_PICKER__";

/// Global mapping a dropped `File` to its host path (`__DSH_HOST_PATHS__`).
pub const HOST_PATHS_GLOBAL: &str = "__DSH_HOST_PATHS__";

/// Global carrying the boot handshake (`dshDesktopBoot`).
pub const BOOT_GLOBAL: &str = "dshDesktopBoot";

/// Global carrying the onboarding gate (`dshOnboarding`).
pub const ONBOARDING_GLOBAL: &str = "dshOnboarding";

/// Global carrying the embedded Platform view commands (`dshPlatform`).
pub const PLATFORM_GLOBAL: &str = "dshPlatform";

/// Global carrying the shell locale (`__DSH_LOCALE__`).
pub const LOCALE_GLOBAL: &str = "__DSH_LOCALE__";

/// `DshDesktopProductApi.protocolVersion`.
pub const PRODUCT_PROTOCOL_VERSION: u32 = 1;

/// The refusal when the boot handshake runs before the host is ready.
pub const HOST_UNAVAILABLE: &str = "Desktop Host is unavailable";

/// The reply one boot handshake answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootReply {
    /// Boot injections the client installs before it mounts.
    pub injections: Vec<Value>,
    /// Origin of the host, which the client uses as its stream base.
    pub stream_base_url: String,
}

/// Answer the boot handshake once the host is ready.
///
/// # Errors
///
/// [`HOST_UNAVAILABLE`] before the host exists.
pub fn boot_reply(host_url: Option<&str>, injections: Vec<Value>) -> Result<BootReply, String> {
    let Some(host_url) = host_url else {
        return Err(HOST_UNAVAILABLE.to_owned());
    };
    let parsed = url::Url::parse(host_url).map_err(|_| HOST_UNAVAILABLE.to_owned())?;
    Ok(BootReply {
        injections,
        stream_base_url: parsed.origin().ascii_serialization(),
    })
}

/// `boot-failed`: only the primary application frame may report a startup
/// failure, and the message must be text.
///
/// # Errors
///
/// The frame or message refusal.
pub fn boot_failure(message: Option<&Value>, main_frame: bool) -> Result<String, String> {
    if !main_frame {
        return Err(crate::native::refusals::NON_PRIMARY_FRAME.to_owned());
    }
    match message {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(crate::native::refusals::STARTUP_FAILURE_NOT_TEXT.to_owned()),
    }
}

/// The script that marks `<html data-platform>` the way `markDocumentPlatform`
/// does.
#[must_use]
pub fn platform_marker_script(platform: &str) -> String {
    format!(
        "(() => {{ const mark = () => {{ const root = document.documentElement; if (root) root.dataset.platform = {}; }}; \
if (document.documentElement) mark(); else window.addEventListener('DOMContentLoaded', mark, {{ once: true }}); }})();",
        js_string(platform)
    )
}

/// The script that mirrors the fullscreen state onto `<html data-fullscreen>`
/// the way `syncWindowFullscreen` does.
#[must_use]
pub fn fullscreen_script(fullscreen: bool) -> String {
    if fullscreen {
        "(() => { const root = document.documentElement; if (root) root.dataset.fullscreen = 'true'; })();"
            .to_owned()
    } else {
        "(() => { const root = document.documentElement; if (root) delete root.dataset.fullscreen; })();"
            .to_owned()
    }
}

/// The script that publishes the Windows title-bar clearance the way
/// `preload-windows.ts` does.
#[must_use]
pub fn windows_metrics_script(height: u32) -> String {
    format!(
        "(() => {{ const root = document.documentElement; if (root) root.style.setProperty('{}', '{}px'); }})();",
        crate::native::theme::WINDOWS_TITLEBAR_HEIGHT_PROPERTY,
        height
    )
}

/// The script that installs `__DSH_DIRECTORY_PICKER__` only when the shell's
/// IPC is reachable from this document.
///
/// A document that cannot invoke the shell keeps the global absent, so the
/// client falls back to its own host-backed picker instead of calling a
/// function that always fails.
#[must_use]
pub fn directory_picker_script(command: &str) -> String {
    format!(
        "(() => {{ const tauri = globalThis.__TAURI__; \
if (!tauri || !tauri.core || typeof tauri.core.invoke !== 'function') return; \
globalThis.{DIRECTORY_PICKER_GLOBAL} = {{ pick: () => tauri.core.invoke({}) }}; }})();",
        js_string(command)
    )
}

/// The script that installs `__DSH_HOST_PATHS__` over the shell's drop paths.
#[must_use]
pub fn host_paths_script() -> String {
    format!(
        "(() => {{ globalThis.{HOST_PATHS_GLOBAL} = {{ pathFor: (file) => (file && typeof file.__dshPath === 'string' ? file.__dshPath : '') }}; }})();"
    )
}

/// Quote one JavaScript string literal.
#[must_use]
fn js_string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\u{2028}' => quoted.push_str("\\u2028"),
            '\u{2029}' => quoted.push_str("\\u2029"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_the_recorded_boot_reply() {
        let reply = boot_reply(Some("http://127.0.0.1:3080/"), Vec::new()).expect("ready host");
        assert_eq!(reply.stream_base_url, "http://127.0.0.1:3080");
        assert!(reply.injections.is_empty());
    }

    #[test]
    fn refuses_the_boot_handshake_before_the_host_exists() {
        assert_eq!(
            boot_reply(None, Vec::new()).unwrap_err(),
            "Desktop Host is unavailable"
        );
        assert_eq!(
            boot_reply(Some("not a url"), Vec::new()).unwrap_err(),
            "Desktop Host is unavailable"
        );
    }

    #[test]
    fn accepts_a_startup_failure_only_from_the_primary_frame() {
        assert_eq!(
            boot_failure(Some(&json!("plugin failed")), true),
            Ok("plugin failed".to_owned())
        );
        assert_eq!(
            boot_failure(Some(&json!("plugin failed")), false).unwrap_err(),
            "dsh desktop: rejected startup failure from a non-primary frame"
        );
        for message in [None, Some(json!(7)), Some(json!(null))] {
            assert_eq!(
                boot_failure(message.as_ref(), true).unwrap_err(),
                "dsh desktop: startup failure must be text"
            );
        }
    }

    #[test]
    fn marks_the_document_platform() {
        assert_eq!(
            platform_marker_script("win32"),
            "(() => { const mark = () => { const root = document.documentElement; if (root) root.dataset.platform = \"win32\"; }; if (document.documentElement) mark(); else window.addEventListener('DOMContentLoaded', mark, { once: true }); })();"
        );
    }

    #[test]
    fn mirrors_the_fullscreen_state() {
        assert!(fullscreen_script(true).contains("root.dataset.fullscreen = 'true'"));
        assert!(fullscreen_script(false).contains("delete root.dataset.fullscreen"));
    }

    #[test]
    fn publishes_the_windows_titlebar_clearance() {
        let script = windows_metrics_script(40);
        assert!(script.contains("--dsh-windows-titlebar-height"));
        assert!(script.contains("'40px'"));
    }

    #[test]
    fn installs_the_picker_only_where_the_shell_ipc_exists() {
        let script = directory_picker_script("directory_pick");
        assert!(script.contains("if (!tauri || !tauri.core"));
        assert!(script.contains("globalThis.__DSH_DIRECTORY_PICKER__"));
        assert!(script.contains("tauri.core.invoke(\"directory_pick\")"));
    }

    #[test]
    fn escapes_a_quoted_literal() {
        assert_eq!(js_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert_eq!(js_string("测试"), "\"测试\"");
    }
}
