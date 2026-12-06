//! Boot-time directory-picker backend resolution.
//!
//! Ports `packages/host/directory-picker-auto/src/{resolve,probe}.ts`: one pure
//! decision from sampled host facts to `native` or `browse`. `native` requires
//! every signal that the operator can see the host display; anything ambiguous
//! resolves to `browse`, which works everywhere.

use std::net::{IpAddr, Ipv6Addr};
use std::path::Path;

/// Concrete interaction backend the resolver chooses between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryPickerBackendKind {
    /// The OS chooser.
    Native,
    /// The in-app browse primitives.
    Browse,
}

impl DirectoryPickerBackendKind {
    /// The wire/display spelling (`"native"` or `"browse"`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Browse => "browse",
        }
    }
}

/// Host facts the backend choice is a pure function of, sampled once at boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryPickerHostFacts {
    /// Effective webserver bind address.
    pub bind_host: String,
    /// Whether the connection trust policy admits a non-loopback authority.
    pub allows_remote_authorities: bool,
    /// Host process platform.
    pub platform: String,
    /// SSH launch fact from the inherited process layer.
    pub ssh: bool,
    /// `DISPLAY` sample.
    pub display: Option<String>,
    /// `WAYLAND_DISPLAY` sample.
    pub wayland_display: Option<String>,
    /// Whether a Linux chooser binary is on `PATH`; consulted only on Linux.
    pub linux_chooser: bool,
}

fn present(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// Whether a bind address names the local loopback authority.
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let bare = host.split('%').next().unwrap_or(host);
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => address.is_loopback(),
        Ok(IpAddr::V6(address)) => ipv6_loopback(address),
        Err(_) => false,
    }
}

fn ipv6_loopback(address: Ipv6Addr) -> bool {
    if address.is_loopback() {
        return true;
    }
    let segments = address.segments();
    if segments[..5] == [0, 0, 0, 0, 0] && (segments[5] == 0 || segments[5] == 0xffff) {
        let octets = address.octets();
        return octets[12] == 127;
    }
    false
}

/// Whether the current process may execute the candidate path.
#[must_use]
pub fn can_execute(candidate: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(candidate) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Scan a PATH value for one of the native backend's Linux chooser binaries.
#[must_use]
pub fn has_linux_chooser_binary(
    path_value: Option<&str>,
    is_executable: impl Fn(&Path) -> bool,
) -> bool {
    let Some(path_value) = path_value else {
        return false;
    };
    for directory in path_value.split(':') {
        if directory.is_empty() {
            continue;
        }
        for name in ["zenity", "kdialog"] {
            if is_executable(&Path::new(directory).join(name)) {
                return true;
            }
        }
    }
    false
}

/// Resolve which backend serves this boot.
#[must_use]
pub fn resolve_directory_picker_backend(
    facts: &DirectoryPickerHostFacts,
) -> DirectoryPickerBackendKind {
    if facts.allows_remote_authorities || !is_loopback_host(&facts.bind_host) {
        return DirectoryPickerBackendKind::Browse;
    }
    if facts.ssh {
        return DirectoryPickerBackendKind::Browse;
    }
    if facts.platform == "darwin" || facts.platform == "win32" {
        return DirectoryPickerBackendKind::Native;
    }
    if facts.platform != "linux" || !facts.linux_chooser {
        return DirectoryPickerBackendKind::Browse;
    }
    if present(facts.display.as_deref()) || present(facts.wayland_display.as_deref()) {
        DirectoryPickerBackendKind::Native
    } else {
        DirectoryPickerBackendKind::Browse
    }
}

/// Sample the process environment for the resolver's SSH and display facts.
#[must_use]
pub fn inherited_environment() -> (bool, Option<String>, Option<String>, Option<String>) {
    let ssh = std::env::var("SSH_CONNECTION").is_ok_and(|value| !value.is_empty())
        || std::env::var("SSH_TTY").is_ok_and(|value| !value.is_empty());
    (
        ssh,
        std::env::var("DISPLAY").ok(),
        std::env::var("WAYLAND_DISPLAY").ok(),
        std::env::var("PATH").ok(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> DirectoryPickerHostFacts {
        DirectoryPickerHostFacts {
            bind_host: "127.0.0.1".to_owned(),
            allows_remote_authorities: false,
            platform: "linux".to_owned(),
            ssh: false,
            display: Some(":0".to_owned()),
            wayland_display: None,
            linux_chooser: true,
        }
    }

    #[test]
    fn recognizes_loopback_literals_only() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.1.2.3"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("::ffff:127.0.0.1"));
        assert!(!is_loopback_host("localhost"));
        assert!(!is_loopback_host("10.0.0.1"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("::"));
    }

    #[test]
    fn native_needs_display_loopback_and_chooser_on_linux() {
        assert_eq!(
            resolve_directory_picker_backend(&facts()),
            DirectoryPickerBackendKind::Native
        );
        let mut no_display = facts();
        no_display.display = None;
        assert_eq!(
            resolve_directory_picker_backend(&no_display),
            DirectoryPickerBackendKind::Browse
        );
        let mut wayland = facts();
        wayland.display = None;
        wayland.wayland_display = Some("wayland-0".to_owned());
        assert_eq!(
            resolve_directory_picker_backend(&wayland),
            DirectoryPickerBackendKind::Native
        );
        let mut no_chooser = facts();
        no_chooser.linux_chooser = false;
        assert_eq!(
            resolve_directory_picker_backend(&no_chooser),
            DirectoryPickerBackendKind::Browse
        );
        let mut remote = facts();
        remote.allows_remote_authorities = true;
        assert_eq!(
            resolve_directory_picker_backend(&remote),
            DirectoryPickerBackendKind::Browse
        );
        let mut non_loopback = facts();
        non_loopback.bind_host = "10.0.0.1".to_owned();
        assert_eq!(
            resolve_directory_picker_backend(&non_loopback),
            DirectoryPickerBackendKind::Browse
        );
        let mut ssh = facts();
        ssh.ssh = true;
        assert_eq!(
            resolve_directory_picker_backend(&ssh),
            DirectoryPickerBackendKind::Browse
        );
    }

    #[test]
    fn macos_and_windows_assume_a_display() {
        let mut darwin = facts();
        darwin.platform = "darwin".to_owned();
        darwin.display = None;
        darwin.linux_chooser = false;
        assert_eq!(
            resolve_directory_picker_backend(&darwin),
            DirectoryPickerBackendKind::Native
        );
        let mut windows = facts();
        windows.platform = "win32".to_owned();
        windows.display = None;
        windows.linux_chooser = false;
        assert_eq!(
            resolve_directory_picker_backend(&windows),
            DirectoryPickerBackendKind::Native
        );
        let mut freebsd = facts();
        freebsd.platform = "freebsd".to_owned();
        assert_eq!(
            resolve_directory_picker_backend(&freebsd),
            DirectoryPickerBackendKind::Browse
        );
    }

    #[test]
    fn finds_a_chooser_on_path() {
        let path = "/first:/second";
        let found = has_linux_chooser_binary(Some(path), |candidate| {
            candidate == Path::new("/second/kdialog")
        });
        assert!(found);
        assert!(!has_linux_chooser_binary(Some(path), |_| false));
        assert!(!has_linux_chooser_binary(None, |_| true));
        assert!(!has_linux_chooser_binary(Some(""), |_| true));
    }
}
