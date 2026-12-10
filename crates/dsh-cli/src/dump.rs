//! Boot-free profile config dumps via the Cordis sidecar's dump entry.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::launcher::{DumpConfigInvocation, DumpConfigSchemaInvocation, dsh_home};

/// Run `--dump-config` or `--dump-default-config`.
#[must_use]
pub fn run_config(invocation: &DumpConfigInvocation) -> i32 {
    run(invocation, false)
}

/// Run `--dump-config-schema`.
#[must_use]
pub fn run_schema(invocation: &DumpConfigSchemaInvocation) -> i32 {
    let config = DumpConfigInvocation {
        profile: invocation.profile.clone(),
        default_only: false,
        patches: invocation.patches.clone(),
    };
    run(&config, true)
}

fn run(invocation: &DumpConfigInvocation, schema: bool) -> i32 {
    let Some(home) = dsh_home() else {
        eprintln!("dsh: cannot resolve $DSH_HOME; set DSH_HOME to the Harness home");
        return 1;
    };
    let Some(entry) = dump_entry() else {
        eprintln!(
            "dsh: config dumps need the Node plugin host; set DSH_SIDECAR_ENTRY to sidecar/plugin-host/dist/index.js"
        );
        return 1;
    };
    let node = std::env::var_os("DSH_NODE").unwrap_or_else(|| "node".into());
    let mut command = Command::new(node);
    command
        .arg(entry)
        .arg("--home")
        .arg(home)
        .arg("--profile")
        .arg(&invocation.profile);
    if invocation.default_only {
        command.arg("--default-only");
    }
    if schema {
        command.arg("--schema");
    }
    for patch in &invocation.patches {
        command.arg("--overlay").arg(patch);
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("dsh: cannot run the config dump: {error}");
            1
        }
    }
}

fn dump_entry() -> Option<PathBuf> {
    if let Some(entry) = std::env::var_os("DSH_SIDECAR_ENTRY").filter(|entry| !entry.is_empty()) {
        let sibling = Path::new(&entry).parent()?.join("dump.js");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sidecar/plugin-host/dist/dump.js");
    source.is_file().then_some(source)
}

#[cfg(test)]
mod tests {
    use super::dump_entry;

    #[test]
    fn the_source_tree_dump_entry_is_discoverable() {
        let entry = dump_entry().expect("dump entry");
        assert!(
            entry.ends_with("sidecar/plugin-host/dist/dump.js"),
            "{}",
            entry.display()
        );
    }
}
