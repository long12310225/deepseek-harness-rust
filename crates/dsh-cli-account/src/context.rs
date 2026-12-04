//! Runtime-context text that tells the model to run a connector CLI by its
//! absolute path.
//!
//! Ports `packages/connector/cli-account/src/context.ts`.

use std::path::Path;

/// The shell dialect a deployment's model uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliPlatform {
    /// POSIX shell.
    Posix,
    /// PowerShell.
    Windows,
}

/// What one app plugin states about its CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliPathContext {
    /// Product name in the text.
    pub product: String,
    /// Name the CLI's guides and skills run it by.
    pub program: String,
    /// Absolute path of the executable.
    pub executable: String,
    /// Whether the plugin's skill has scripts that run [`program`](Self::program) by name.
    pub scripts: bool,
}

/// Write the runtime-context text in the dialect of `platform`.
#[must_use]
pub fn cli_path_context_text(cli: &CliPathContext, platform: CliPlatform) -> String {
    match platform {
        CliPlatform::Windows => {
            let mut lines = vec![format!(
                "{} CLI: run `{}` by its absolute path with the call operator, & {}; the bare name may resolve to another installation or to none.",
                cli.product,
                cli.program,
                pwsh_literal(&cli.executable)
            )];
            if cli.scripts {
                lines.push(format!(
                    "Scripts in the {} skill call `{}` by name; start only the commands that run them with $env:PATH = {} + $env:PATH, and never run `{}` by name yourself.",
                    cli.product,
                    cli.program,
                    pwsh_literal(&format!("{};", win32_dirname(&cli.executable))),
                    cli.program
                ));
            }
            lines.join("\n")
        }
        CliPlatform::Posix => {
            let mut lines = vec![format!(
                "{} CLI: run `{}` by its absolute path {}; the bare name may resolve to another installation or to none.",
                cli.product,
                cli.program,
                json_string(&cli.executable)
            )];
            if cli.scripts {
                lines.push(format!(
                    "Scripts in the {} skill call `{}` by name; prefix only the commands that run them with PATH={}, and never export PATH or run `{}` by name yourself.",
                    cli.product,
                    cli.program,
                    json_string(&format!("{}:$PATH", posix_dirname(&cli.executable))),
                    cli.program
                ));
            }
            lines.join("\n")
        }
    }
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

fn pwsh_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn posix_dirname(path: &str) -> String {
    match Path::new(path).parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_string_lossy().into_owned(),
        _ => ".".to_owned(),
    }
}

fn win32_dirname(path: &str) -> String {
    let normalized = path.replace('/', "\\");
    match normalized.rfind('\\') {
        Some(0) => normalized[..1].to_owned(),
        Some(index) => normalized[..index].to_owned(),
        None => ".".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(scripts: bool) -> CliPathContext {
        CliPathContext {
            product: "Fixture".to_owned(),
            program: "fixture-cli".to_owned(),
            executable: "/opt/fixture/bin/fixture-cli".to_owned(),
            scripts,
        }
    }

    #[test]
    fn writes_posix_and_windows_dialects() {
        assert_eq!(
            cli_path_context_text(&cli(false), CliPlatform::Posix),
            "Fixture CLI: run `fixture-cli` by its absolute path \"/opt/fixture/bin/fixture-cli\"; the bare name may resolve to another installation or to none."
        );
        assert_eq!(
            cli_path_context_text(&cli(true), CliPlatform::Posix),
            "Fixture CLI: run `fixture-cli` by its absolute path \"/opt/fixture/bin/fixture-cli\"; the bare name may resolve to another installation or to none.\nScripts in the Fixture skill call `fixture-cli` by name; prefix only the commands that run them with PATH=\"/opt/fixture/bin:$PATH\", and never export PATH or run `fixture-cli` by name yourself."
        );
        assert_eq!(
            cli_path_context_text(&cli(true), CliPlatform::Windows),
            "Fixture CLI: run `fixture-cli` by its absolute path with the call operator, & '/opt/fixture/bin/fixture-cli'; the bare name may resolve to another installation or to none.\nScripts in the Fixture skill call `fixture-cli` by name; start only the commands that run them with $env:PATH = '\\opt\\fixture\\bin;' + $env:PATH, and never run `fixture-cli` by name yourself."
        );
        let quote = CliPathContext {
            executable: "C:\\it's\\cli.exe".to_owned(),
            ..cli(false)
        };
        assert!(
            cli_path_context_text(&quote, CliPlatform::Windows).contains("'C:\\it''s\\cli.exe'")
        );
    }
}
