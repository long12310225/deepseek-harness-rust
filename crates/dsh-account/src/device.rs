//! The device identity the exchange registers with Platform.
//!
//! Port of the `node:os` half of the oracle's exchange body: `device_model` is
//! `platform()-arch()` and `os_version` is `platform() release()`, both in Node's
//! spelling. The port maps Rust's own constants to those values so Platform sees
//! the same strings, and takes the kernel version from the file the platform
//! exposes it in.

/// Device identity reported with one authorization exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceIdentity {
    /// `device_model`: the Node `platform()-arch()` pair.
    pub model: String,
    /// `os_version`: the Node `platform() release()` pair.
    pub os_version: String,
}

impl DeviceIdentity {
    /// Identify this host.
    ///
    /// `os_version` is read from `/proc/sys/kernel/osrelease` where the kernel
    /// publishes it; every other platform reports the platform name alone, and a
    /// native composition supplies the version with
    /// [`DeviceIdentity::with_os_version`].
    #[must_use]
    pub fn detect() -> Self {
        let mut os_version = node_platform().to_owned();
        if let Some(release) = kernel_release() {
            os_version.push(' ');
            os_version.push_str(&release);
        }
        Self {
            model: format!("{}-{}", node_platform(), node_arch()),
            os_version,
        }
    }

    /// Replace the reported kernel version.
    #[must_use]
    pub fn with_os_version(mut self, os_version: impl Into<String>) -> Self {
        self.os_version = os_version.into();
        self
    }
}

impl Default for DeviceIdentity {
    fn default() -> Self {
        Self::detect()
    }
}

/// Node's `platform()` spelling of the current operating system.
#[must_use]
pub fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

/// Node's `arch()` spelling of the current architecture.
#[must_use]
pub fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        "arm" => "arm",
        other => other,
    }
}

/// The running kernel release, where the platform publishes it without `libc`.
fn kernel_release() -> Option<String> {
    let text = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}
