//! Managed `lark-cli`: its executable location and the install script.
//!
//! Ports `packages/connector/feishu/src/cli.ts` up to the process seam. The
//! host supplies the executable/installer paths, because Rust has no Node
//! package resolution.

use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use crate::account::AccountError;
use crate::perform::CommandResult;

/// The name lark-cli's guides run it by.
pub const PROGRAM: &str = "lark-cli";

/// Name the executable file as `@larksuite/cli` installs it.
#[must_use]
pub fn executable_file_name(platform: &str) -> String {
    if platform == "win32" {
        format!("{PROGRAM}.exe")
    } else {
        PROGRAM.to_owned()
    }
}

/// The managed executable and its optional install script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LarkCli {
    /// Absolute executable path.
    pub executable: PathBuf,
    /// Absolute `@larksuite/cli` install script, absent for a `binDir`.
    pub installer: Option<PathBuf>,
}

impl LarkCli {
    /// Point at one executable and its installer.
    #[must_use]
    pub fn new(executable: impl Into<PathBuf>, installer: Option<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            installer,
        }
    }

    /// Whether the executable is an executable file.
    #[must_use]
    pub fn installed(&self) -> bool {
        executable(&self.executable)
    }

    /// Run the install script and require an executable once it exits.
    ///
    /// # Errors
    ///
    /// A `binDir` without an installer, the runner failure, cancellation, or
    /// a script that left no executable (the message carries its stderr).
    pub async fn install(
        &self,
        runner: &dyn InstallRunner,
        cancellation: &CancellationToken,
    ) -> Result<(), AccountError> {
        let Some(installer) = self.installer.as_deref() else {
            return Err(self.not_executable());
        };
        let result = runner.run(installer, cancellation).await?;
        if self.installed() {
            return Ok(());
        }
        let output = result.stderr.trim_end();
        Err(AccountError(
            format!(
                "feishu: {} exited with {} and left no executable {}\n{}",
                installer.display(),
                result.exit_code,
                self.executable.display(),
                output
            )
            .trim_end()
            .to_owned(),
        ))
    }

    fn not_executable(&self) -> AccountError {
        AccountError(format!(
            "feishu: {} is not executable; set binDir to a directory containing an executable {}",
            self.executable.display(),
            executable_file_name(std::env::consts::OS)
        ))
    }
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

/// Runs the package's install script.
#[async_trait::async_trait]
pub trait InstallRunner: Send + Sync {
    /// Run `installer` to completion.
    ///
    /// # Errors
    ///
    /// The spawn failure or cancellation.
    async fn run(
        &self,
        installer: &Path,
        cancellation: &CancellationToken,
    ) -> Result<CommandResult, AccountError>;
}

/// Parse one command's JSON output.
///
/// # Errors
///
/// The output is not JSON.
pub fn parse_json(args: &[String], output: &str) -> Result<serde_json::Value, AccountError> {
    serde_json::from_str(output).map_err(|_error| {
        AccountError(format!(
            "{} {} returned invalid JSON",
            PROGRAM,
            args.join(" ")
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::sync::Mutex;

    struct FakeRunner {
        result: Result<CommandResult, AccountError>,
        installs: Option<PathBuf>,
        calls: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl InstallRunner for FakeRunner {
        async fn run(
            &self,
            _installer: &Path,
            _cancellation: &CancellationToken,
        ) -> Result<CommandResult, AccountError> {
            *self.calls.lock().expect("calls") += 1;
            if let Some(path) = &self.installs {
                let mut file = std::fs::File::create(path).expect("create");
                file.write_all(b"#!/bin/sh\n").expect("write");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                        .expect("chmod");
                }
            }
            self.result.clone()
        }
    }

    fn outcome(exit_code: i32, stderr: &str) -> Result<CommandResult, AccountError> {
        Ok(CommandResult {
            exit_code,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        })
    }

    #[tokio::test]
    async fn names_the_windows_executable() {
        assert_eq!(executable_file_name("win32"), "lark-cli.exe");
        assert_eq!(executable_file_name("linux"), "lark-cli");
    }

    #[tokio::test]
    async fn accepts_an_executable_only_after_a_successful_install() {
        let directory = tempfile::tempdir().expect("tempdir");
        let executable = directory.path().join("lark-cli");
        let cli = LarkCli::new(&executable, Some(directory.path().join("install.js")));
        let runner = FakeRunner {
            result: outcome(0, ""),
            installs: Some(executable.clone()),
            calls: Mutex::new(0),
        };
        cli.install(&runner, &CancellationToken::new())
            .await
            .expect("install");
        assert!(cli.installed());
        assert_eq!(*runner.calls.lock().expect("calls"), 1);
    }

    #[tokio::test]
    async fn reports_the_script_exit_and_stderr_when_no_executable_appears() {
        let directory = tempfile::tempdir().expect("tempdir");
        let cli = LarkCli::new(
            directory.path().join("lark-cli"),
            Some(directory.path().join("install.js")),
        );
        let runner = FakeRunner {
            result: outcome(1, "Failed to install lark-cli: timeout\n"),
            installs: None,
            calls: Mutex::new(0),
        };
        let error = cli
            .install(&runner, &CancellationToken::new())
            .await
            .expect_err("missing executable");
        assert!(error.0.contains("exited with 1 and left no executable"));
        assert!(error.0.ends_with("Failed to install lark-cli: timeout"));
    }

    #[tokio::test]
    async fn a_bin_directory_without_an_installer_is_not_executable() {
        let directory = tempfile::tempdir().expect("tempdir");
        let cli = LarkCli::new(directory.path().join("lark-cli"), None);
        let runner = FakeRunner {
            result: outcome(0, ""),
            installs: None,
            calls: Mutex::new(0),
        };
        let error = cli
            .install(&runner, &CancellationToken::new())
            .await
            .expect_err("no installer");
        assert!(error.0.contains("is not executable; set binDir"));
    }

    #[test]
    fn parses_json_with_the_command_in_the_error() {
        assert_eq!(
            parse_json(&["auth".to_owned()], "{\"ok\":true}").expect("json")["ok"],
            true
        );
        assert_eq!(
            parse_json(&["auth".to_owned(), "status".to_owned()], "nope")
                .expect_err("invalid")
                .0,
            "lark-cli auth status returned invalid JSON"
        );
    }
}
