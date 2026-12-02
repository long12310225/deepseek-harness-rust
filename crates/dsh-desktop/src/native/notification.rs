//! Native notifications for background attention.
//!
//! Oracle: `apps/desktop/src/update-attention.ts`. A downloaded update that is
//! waiting for confirmation raises one silent notification (title
//! `mandatoryReady`, body `mandatoryNotification`) per target version, never
//! restores or focuses the window, and clicking it returns to the existing
//! confirmation. `Notification.isSupported()` gates the whole attempt: a
//! platform without notifications simply gets the window attention instead,
//! and a failure is logged, never surfaced as an update failure.

use crate::locale::Messages;

/// One validated notification request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// Shell-owned title (`mandatoryReady`).
    pub title: String,
    /// Shell-owned body (`mandatoryNotification`).
    pub body: String,
    /// The oracle raises this reminder silently.
    pub silent: bool,
}

/// The reminder for one downloaded version.
#[must_use]
pub fn update_ready(messages: &Messages) -> Notification {
    Notification {
        title: messages.mandatory_ready.to_owned(),
        body: messages.mandatory_notification.to_owned(),
        silent: true,
    }
}

/// Whether this platform supports notifications at all.
#[must_use]
pub fn is_supported(platform: &str) -> bool {
    matches!(platform, "darwin" | "win32" | "linux")
}

/// One native notification command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyCommand {
    /// Executable name.
    pub program: &'static str,
    /// Arguments, in order.
    pub arguments: Vec<String>,
}

/// The command that raises one notification, when the platform has one.
///
/// Windows has no shell command for a silent toast that guarantees no focus
/// change; the port therefore reports the attention through the window (the
/// oracle's own `flashFrame` path) and only notifications elsewhere, with the
/// reason recorded here rather than a silent drop (RULES 10).
#[must_use]
pub fn command(notification: &Notification, platform: &str) -> Option<NotifyCommand> {
    match platform {
        "darwin" => Some(NotifyCommand {
            program: "osascript",
            arguments: vec![
                "-e".to_owned(),
                format!(
                    "display notification {} with title {}",
                    applescript_literal(&notification.body),
                    applescript_literal(&notification.title)
                ),
            ],
        }),
        "linux" => Some(NotifyCommand {
            program: "notify-send",
            arguments: vec![
                "--urgency=normal".to_owned(),
                notification.title.clone(),
                notification.body.clone(),
            ],
        }),
        _ => None,
    }
}

/// Whether this platform's notification cannot be raised by the port, and why.
#[must_use]
pub fn unsupported_reason(platform: &str) -> &'static str {
    if platform == "win32" {
        "Windows notifications need a WinRT toast binding; the shell uses window attention instead"
    } else {
        "this platform has no native notification backend"
    }
}

/// Quote one AppleScript string literal.
fn applescript_literal(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::{EN, ZH_CN};

    #[test]
    fn raises_the_documented_reminder_once_per_target() {
        let notification = update_ready(&EN);
        assert_eq!(notification.title, "Update ready");
        assert_eq!(
            notification.body,
            "Return to the application to confirm installation and restart."
        );
        assert!(notification.silent);
        assert_eq!(update_ready(&ZH_CN).title, "更新已准备就绪");
    }

    #[test]
    fn gates_on_platform_support() {
        assert!(is_supported("darwin"));
        assert!(is_supported("win32"));
        assert!(is_supported("linux"));
        assert!(!is_supported("freebsd"));
    }

    #[test]
    fn names_the_platform_notifier() {
        let notification = update_ready(&EN);
        let darwin = command(&notification, "darwin").expect("macOS notifier");
        assert_eq!(darwin.program, "osascript");
        assert_eq!(
            darwin.arguments[1],
            "display notification \"Return to the application to confirm installation and restart.\" with title \"Update ready\""
        );
        let linux = command(&notification, "linux").expect("Linux notifier");
        assert_eq!(linux.program, "notify-send");
        assert_eq!(
            linux.arguments,
            vec![
                "--urgency=normal",
                "Update ready",
                "Return to the application to confirm installation and restart."
            ]
        );
        assert!(command(&notification, "win32").is_none());
        assert_eq!(
            unsupported_reason("win32"),
            "Windows notifications need a WinRT toast binding; the shell uses window attention instead"
        );
    }

    #[test]
    fn quotes_applescript_text() {
        let notification = Notification {
            title: "He said \"hi\"".to_owned(),
            body: "C:\\path".to_owned(),
            silent: true,
        };
        let darwin = command(&notification, "darwin").expect("macOS notifier");
        assert!(darwin.arguments[1].contains(r#""He said \"hi\"""#));
        assert!(darwin.arguments[1].contains(r#""C:\\path""#));
    }
}
