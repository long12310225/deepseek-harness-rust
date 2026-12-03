//! Managed wecom-cli location: the platform binary package that `@wecom/cli`
//! installs.
//!
//! Ports `directory.ts` without Node's package resolution; the caller supplies
//! the platform package's `bin` directory.

use std::path::{Path, PathBuf};

/// The name wecom-cli's guides and scripts run it by.
pub const PROGRAM: &str = "wecom-cli";

/// A missing or unusable CLI.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DirectoryError(pub String);

/// Name the executable file as the platform package installs it.
#[must_use]
pub fn executable_file_name(platform: &str) -> String {
    if platform == "win32" {
        format!("{PROGRAM}.exe")
    } else {
        PROGRAM.to_owned()
    }
}

/// Locate the managed executable.
///
/// # Errors
///
/// The platform package is missing, or the executable is not executable.
pub fn resolve_cli_executable(
    bin_dir: Option<&Path>,
    platform: &str,
    arch: &str,
    platform_bin: Option<&Path>,
) -> Result<PathBuf, DirectoryError> {
    let directory = match (bin_dir, platform_bin) {
        (Some(directory), _) => directory.to_path_buf(),
        (None, Some(directory)) => directory.to_path_buf(),
        (None, None) => {
            return Err(DirectoryError(format!(
                "wecom: @wecom/cli-{platform}-{arch} is not installed; @wecom/cli has no binary for this platform, or set binDir"
            )));
        }
    };
    let program = directory.join(executable_file_name(platform));
    if !executable(&program) {
        return Err(DirectoryError(format!(
            "wecom: {} is not executable; reinstall the plugin or set binDir",
            program.display()
        )));
    }
    Ok(program)
}

fn executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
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
