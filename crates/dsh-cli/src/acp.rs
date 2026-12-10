//! `dsh acp`: boot the shipped ACP app through the profile's Node CLI.

use std::path::PathBuf;
use std::process::Command;

use crate::launcher::{ProfileInvocation, dsh_home};
use crate::plugin::profile_bundles;

/// Harness version the ACP profile packages use.
const HARNESS_VERSION: &str = "0.2.3-alpha.3";

/// Run `dsh acp`.
#[must_use]
pub fn run(invocation: &ProfileInvocation) -> i32 {
    let Some(home) = dsh_home() else {
        eprintln!("dsh: cannot resolve $DSH_HOME");
        return 1;
    };
    let dir = match dsh_host::profile::ensure_profile(&home, "acp", profile_bundles("acp")) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("dsh: acp profile: {error}");
            return 1;
        }
    };
    let node = std::env::var_os("DSH_NODE").map(PathBuf::from);
    let pnpm = std::env::var_os("DSH_PNPM").map(PathBuf::from);
    let prerequisites = ["@deepseek-ai/dsh", "@deepseek-ai/dsh-shell-env"];
    if !dsh_host::profile::missing_packages(&dir, &prerequisites).is_empty() {
        let Some(pnpm) = pnpm.as_deref() else {
            eprintln!("dsh: acp profile is missing @deepseek-ai/dsh; install pnpm and rerun");
            return 1;
        };
        let packages: Vec<String> = prerequisites
            .iter()
            .map(|package| (*package).to_owned())
            .collect();
        if let Err(error) = dsh_host::profile::install_bundles(
            &dir,
            &packages,
            HARNESS_VERSION,
            pnpm,
            node.as_deref(),
        ) {
            eprintln!("dsh: acp profile install: {error}");
            return 1;
        }
    }
    let bin = dir.join("node_modules/@deepseek-ai/dsh/lib/bin.js");
    if !bin.is_file() {
        eprintln!(
            "dsh: acp profile has no @deepseek-ai/dsh/lib/bin.js at {}",
            bin.display()
        );
        return 1;
    }
    let mut command = Command::new(node.unwrap_or_else(|| PathBuf::from("node")));
    command
        .arg(bin)
        .arg("--profile")
        .arg("acp")
        .args(&invocation.args)
        .env("DSH_HOME", &home);
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("dsh: cannot start the ACP app: {error}");
            1
        }
    }
}
