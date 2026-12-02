//! The system clipboard.
//!
//! Oracle: `apps/desktop/src/main.ts` (`copySignInLink`:
//! `clipboard.writeText(platformLoginUrl(...))`) and
//! `apps/desktop/src/mandatory-update-window.ts`
//! (`clipboard.writeText(url)` followed by `clipboard.readText()`; a read that
//! does not return the same text fails with
//! `desktop policy: clipboard did not retain download address`).
//!
//! Tauri core ships no clipboard API, so the port drives the platform utility
//! the same way the oracle drives a native dialog: `pbcopy`/`pbpaste` on macOS,
//! `clip`/`powershell Get-Clipboard` on Windows, `wl-copy`/`wl-paste` or
//! `xclip` on Linux. Nothing here shells out with a rendered command line: the
//! text travels on the child's standard input.

/// Refusal when the clipboard could not retain the written text.
pub const DID_NOT_RETAIN: &str = "desktop policy: clipboard did not retain download address";

/// Refusal when no clipboard utility exists on this platform.
pub const UNAVAILABLE: &str = "the system clipboard is unavailable";

/// One clipboard command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardCommand {
    /// Executable name.
    pub program: &'static str,
    /// Arguments, in order.
    pub arguments: Vec<String>,
}

/// The write command for one platform, if the port has one.
#[must_use]
pub fn write_command(platform: &str) -> Option<ClipboardCommand> {
    match platform {
        "darwin" => Some(ClipboardCommand {
            program: "pbcopy",
            arguments: Vec::new(),
        }),
        "win32" => Some(ClipboardCommand {
            program: "powershell",
            arguments: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-Command".to_owned(),
                "$input | Set-Clipboard".to_owned(),
            ],
        }),
        "linux" => Some(ClipboardCommand {
            program: "wl-copy",
            arguments: Vec::new(),
        }),
        _ => None,
    }
}

/// The read command for one platform, if the port has one.
#[must_use]
pub fn read_command(platform: &str) -> Option<ClipboardCommand> {
    match platform {
        "darwin" => Some(ClipboardCommand {
            program: "pbpaste",
            arguments: Vec::new(),
        }),
        "win32" => Some(ClipboardCommand {
            program: "powershell",
            arguments: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-Command".to_owned(),
                "Get-Clipboard -Raw".to_owned(),
            ],
        }),
        "linux" => Some(ClipboardCommand {
            program: "wl-paste",
            arguments: vec!["--no-newline".to_owned()],
        }),
        _ => None,
    }
}

/// Validate one write: only text, never bytes or a file.
///
/// # Errors
///
/// [`UNAVAILABLE`] when the platform has no clipboard utility.
pub fn validate_write(platform: &str, text: &str) -> Result<ClipboardCommand, String> {
    let command = write_command(platform).ok_or_else(|| UNAVAILABLE.to_owned())?;
    let _ = text;
    Ok(command)
}

/// Verify a write the way the mandatory-update path does.
///
/// # Errors
///
/// [`DID_NOT_RETAIN`] when the clipboard read does not answer the written text.
pub fn verify_write(expected: &str, read_back: &str) -> Result<(), String> {
    if read_back == expected {
        Ok(())
    } else {
        Err(DID_NOT_RETAIN.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_platform_clipboard_utilities() {
        assert_eq!(write_command("darwin").unwrap().program, "pbcopy");
        assert_eq!(read_command("darwin").unwrap().program, "pbpaste");
        assert_eq!(write_command("win32").unwrap().program, "powershell");
        assert_eq!(
            write_command("win32").unwrap().arguments.last().unwrap(),
            "$input | Set-Clipboard"
        );
        assert_eq!(write_command("linux").unwrap().program, "wl-copy");
        assert_eq!(
            read_command("linux").unwrap().arguments,
            vec!["--no-newline"]
        );
        assert_eq!(write_command("freebsd"), None);
        assert_eq!(
            validate_write("freebsd", "text").unwrap_err(),
            "the system clipboard is unavailable"
        );
    }

    #[test]
    fn checks_that_the_clipboard_retained_the_text() {
        assert!(verify_write("https://example.test/x", "https://example.test/x").is_ok());
        assert_eq!(
            verify_write("https://example.test/x", "https://example.test/").unwrap_err(),
            "desktop policy: clipboard did not retain download address"
        );
    }
}
