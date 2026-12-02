//! The windows-acl confinement runner: the argv-prefix wrapper the sandbox seam
//! spawns in place of the caller's command.
//!
//! Ports `packages/sandbox/sandbox-windows-acl/src/runner.ts`, including its
//! stable argv contract:
//!
//! ```text
//! [runner, '--workspace', <dir>, '--temp', <dir>,
//!  '--mode', <read-only|workspace-write>,
//!  ['--write-sid', <S-1-4-…>, '--temp-write-sid', <S-1-4-…>], '--', <argv...>]
//! ```
//!
//! The oracle's own note says a native-exe runner keeps the same contract and
//! only swaps the prefix entries; this port IS that native runner, so the seam
//! builds the same argv and the confinement code ships as the
//! `windows-acl-run` binary beside `dsh`.
//!
//! # Modes
//!
//! - workspace-write: the workspace and private temp directories carry distinct
//!   capability-SID Write grants; other ACL-addressable writes are denied except
//!   for the documented `EVERYONE` and hard-link boundaries.
//! - read-only: no capability-SID grants; the restricting list carries no
//!   capability SID, so a standing grant ACE from an earlier workspace-write
//!   period stays inert.
//!
//! `--write-sid` + `--temp-write-sid` is the seam's grant contract: the CALLER
//! already materialized the distinct workspace and private-temp ACEs and owns
//! their revocation, so the runner neither grants nor revokes. Without the pair
//! (standalone use), workspace-write treats `--temp` as a ROOT, creates a random
//! private child directory, derives its own temp SID, and removes that directory
//! after the child exits. In both flows the runner rewrites `TMP`/`TEMP` in its
//! OWN environment to the private directory before spawning, and the child
//! inherits that block.
//!
//! # Failure contract
//!
//! Every runner-side failure prints `windows-acl-run: <detail>` to stderr and
//! exits 127 — the seam's runner-failure rule matches that signature and exit
//! gate. The child is NEVER spawned unrestricted.

use std::path::{Path, PathBuf};

use super::sandbox::{AclSandbox, AclSandboxOptions, temp_sid_for, workspace_sid_for};
use crate::mode::ConfinedSandboxMode;

/// The signature every runner-side failure prints.
pub(crate) const RUNNER_SIGNATURE: &str = "windows-acl-run";

/// The runner's documented failure exit.
pub(crate) const RUNNER_FAILURE_EXIT: i32 = 127;

/// One parsed runner invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunnerArgs {
    /// The workspace root `--workspace`.
    pub workspace: PathBuf,
    /// The temp directory or temp root `--temp`.
    pub temp: PathBuf,
    /// The file-effect mode `--mode`.
    pub mode: ConfinedSandboxMode,
    /// The seam-supplied workspace write SID.
    pub write_sid: Option<String>,
    /// The seam-supplied private temp write SID.
    pub temp_write_sid: Option<String>,
    /// The wrapped program after `--`.
    pub command: String,
    /// The wrapped arguments after the program.
    pub args: Vec<String>,
}

impl RunnerArgs {
    /// Whether the seam supplied either write SID (the caller owns the DACLs).
    pub(crate) fn seam_managed(&self) -> bool {
        self.write_sid.is_some() || self.temp_write_sid.is_some()
    }
}

/// Parse the runner's argv (everything after the program name).
pub(crate) fn parse_runner_args(raw: &[String]) -> Result<RunnerArgs, String> {
    let mut workspace: Option<PathBuf> = None;
    let mut temp: Option<PathBuf> = None;
    let mut mode: Option<ConfinedSandboxMode> = None;
    let mut write_sid: Option<String> = None;
    let mut temp_write_sid: Option<String> = None;
    let mut index = 0;
    while index < raw.len() {
        let token = raw[index].as_str();
        if token == "--" {
            index += 1;
            break;
        }
        index += 1;
        let value = raw
            .get(index)
            .ok_or_else(|| format!("missing value after {token}"))?;
        match token {
            "--workspace" => workspace = Some(PathBuf::from(value)),
            "--temp" => temp = Some(PathBuf::from(value)),
            "--mode" => {
                mode = Some(
                    ConfinedSandboxMode::parse(value)
                        .ok_or_else(|| format!("unknown mode: {value}"))?,
                )
            }
            "--write-sid" => write_sid = Some(value.clone()),
            "--temp-write-sid" => temp_write_sid = Some(value.clone()),
            other => return Err(format!("unknown argument: {other}")),
        }
        index += 1;
    }
    let workspace = workspace.ok_or_else(|| "missing --workspace".to_owned())?;
    let temp = temp.ok_or_else(|| "missing --temp".to_owned())?;
    let mode = mode.ok_or_else(|| "unknown mode: undefined".to_owned())?;
    let argv = raw.get(index..).unwrap_or_default();
    let command = argv
        .first()
        .cloned()
        .ok_or_else(|| "missing command after --".to_owned())?;
    Ok(RunnerArgs {
        workspace,
        temp,
        mode,
        write_sid,
        temp_write_sid,
        command,
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
    })
}

/// The outcome of one runner invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunnerOutcome {
    /// The confined child settled with this exit code.
    Ran(i32),
    /// The runner failed before the child could run; the signature line was
    /// already printed.
    Refused(i32),
}

/// Run one invocation end to end.
///
/// The argv-borne mode string is validated at this boundary; both directories
/// are validated in both modes so a provider bug that passes a bogus root fails
/// loudly at the runner boundary, never mid-child.
pub(crate) fn run_runner(raw: &[String]) -> RunnerOutcome {
    match run_runner_inner(raw) {
        Ok(code) => RunnerOutcome::Ran(code),
        Err(detail) => {
            eprintln!("{RUNNER_SIGNATURE}: {detail}");
            RunnerOutcome::Refused(RUNNER_FAILURE_EXIT)
        }
    }
}

fn require_directory(label: &str, path: &Path) -> Result<(), String> {
    if !path.is_dir() {
        return Err(format!(
            "{label} is not an existing directory: {}",
            path.display()
        ));
    }
    Ok(())
}

fn run_runner_inner(raw: &[String]) -> Result<i32, String> {
    let parsed = parse_runner_args(raw)?;
    require_directory("--workspace", &parsed.workspace)?;
    require_directory("--temp", &parsed.temp)?;
    let workspace_write = parsed.mode == ConfinedSandboxMode::WorkspaceWrite;
    if !workspace_write && parsed.seam_managed() {
        return Err("read-only does not accept --write-sid or --temp-write-sid".to_owned());
    }
    if workspace_write && parsed.write_sid.is_some() != parsed.temp_write_sid.is_some() {
        return Err(
            "workspace-write requires --write-sid and --temp-write-sid together".to_owned(),
        );
    }
    // A private temp directory inside the workspace would inherit the standing
    // workspace grant, so the two capabilities must stay disjoint.
    if workspace_write && is_inside(&parsed.workspace, &parsed.temp).unwrap_or(false) {
        return Err(format!(
            "Windows ACL temp root must be outside the workspace: workspace={}; temp={}",
            parsed.workspace.display(),
            parsed.temp.display()
        ));
    }
    AclSandbox::ignore_console_interrupt().map_err(|error| error.to_string())?;

    let seam_managed = parsed.seam_managed();
    let declared_workspace_sid = workspace_write.then(|| workspace_sid_for(&parsed.workspace));
    let mut owned_temp: Option<tempfile::TempDir> = None;
    let (private_temp, private_temp_sid) = if !workspace_write {
        (None, None)
    } else if seam_managed {
        let expected_workspace = declared_workspace_sid.as_deref().unwrap_or_default();
        if parsed.write_sid.as_deref() != Some(expected_workspace) {
            return Err("--write-sid does not match --workspace".to_owned());
        }
        let expected_temp = temp_sid_for(&parsed.temp);
        if parsed.temp_write_sid.as_deref() != Some(expected_temp.as_str()) {
            return Err("--temp-write-sid does not match --temp".to_owned());
        }
        (Some(parsed.temp.clone()), Some(expected_temp))
    } else {
        let created = tempfile::Builder::new()
            .prefix("dsh-")
            .tempdir_in(&parsed.temp)
            .map_err(|error| format!("private temp directory creation failed: {error}"))?;
        let path = created.path().to_path_buf();
        let sid = temp_sid_for(&path);
        owned_temp = Some(created);
        (Some(path), Some(sid))
    };

    let options = AclSandboxOptions {
        writable_dirs: if workspace_write {
            vec![parsed.workspace.clone()]
        } else {
            Vec::new()
        },
        temp_dir: private_temp.clone(),
        write_sid: declared_workspace_sid.clone(),
        temp_write_sid: private_temp_sid,
        mode: parsed.mode,
        manage_dacls: !seam_managed,
    };
    let mut sandbox = AclSandbox::new(options)?;
    sandbox.init().map_err(|error| error.to_string())?;
    if let Err(error) = sandbox.rewrite_temp_environment() {
        let cleanup = sandbox.dispose();
        report_cleanup(&cleanup);
        return Err(error.to_string());
    }
    let outcome = sandbox.run(
        &parsed.command,
        &parsed.args,
        &std::env::current_dir().unwrap_or_else(|_| parsed.workspace.clone()),
    );
    let cleanup = sandbox.dispose();
    report_cleanup(&cleanup);
    if let Some(owned) = owned_temp.take() {
        // Best effort: the private temp directory is this invocation's own.
        let _ = owned.close();
    }
    let child = outcome.map_err(|error| error.to_string())?;
    Ok(child.exit_code as i32)
}

/// Report runner-side cleanup failures without masking the child's exit code.
fn report_cleanup(failures: &[super::win32::Win32Error]) {
    for failure in failures {
        eprintln!("{RUNNER_SIGNATURE}: cleanup: {failure}");
    }
}

/// Whether `candidate` is `root` or lives underneath it (canonical spellings).
use super::path_boundary::is_inside;

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn the_argv_contract_parses_the_seam_shape() {
        let parsed = parse_runner_args(&argv(&[
            "--workspace",
            "C:\\ws",
            "--temp",
            "C:\\tmp\\dsh-x",
            "--mode",
            "workspace-write",
            "--write-sid",
            "S-1-4-1-2",
            "--temp-write-sid",
            "S-1-4-3-4-1",
            "--",
            "cmd",
            "/c",
            "exit 0",
        ]))
        .expect("parsed");
        assert_eq!(parsed.workspace, PathBuf::from("C:\\ws"));
        assert_eq!(parsed.temp, PathBuf::from("C:\\tmp\\dsh-x"));
        assert_eq!(parsed.mode, ConfinedSandboxMode::WorkspaceWrite);
        assert_eq!(parsed.write_sid.as_deref(), Some("S-1-4-1-2"));
        assert_eq!(parsed.temp_write_sid.as_deref(), Some("S-1-4-3-4-1"));
        assert_eq!(parsed.command, "cmd");
        assert_eq!(parsed.args, vec!["/c".to_owned(), "exit 0".to_owned()]);
        assert!(parsed.seam_managed());
    }

    #[test]
    fn a_standalone_read_only_invocation_needs_no_sids() {
        let parsed = parse_runner_args(&argv(&[
            "--workspace",
            "C:\\ws",
            "--temp",
            "C:\\tmp",
            "--mode",
            "read-only",
            "--",
            "cmd",
        ]))
        .expect("parsed");
        assert!(!parsed.seam_managed());
        assert_eq!(parsed.mode, ConfinedSandboxMode::ReadOnly);
        assert!(parsed.args.is_empty());
    }

    #[test]
    fn malformed_invocations_are_refused() {
        assert_eq!(
            parse_runner_args(&argv(&[
                "--temp",
                "C:\\tmp",
                "--mode",
                "read-only",
                "--",
                "cmd"
            ]))
            .expect_err("no workspace"),
            "missing --workspace"
        );
        assert_eq!(
            parse_runner_args(&argv(&[
                "--workspace",
                "C:\\ws",
                "--mode",
                "read-only",
                "--",
                "cmd"
            ]))
            .expect_err("no temp"),
            "missing --temp"
        );
        assert_eq!(
            parse_runner_args(&argv(&[
                "--workspace",
                "C:\\ws",
                "--temp",
                "C:\\tmp",
                "--mode",
                "danger-full-access",
                "--",
                "cmd"
            ]))
            .expect_err("unknown mode"),
            "unknown mode: danger-full-access"
        );
        assert_eq!(
            parse_runner_args(&argv(&[
                "--workspace",
                "C:\\ws",
                "--temp",
                "C:\\tmp",
                "--mode",
                "read-only",
                "--flag",
                "x",
                "--",
                "cmd"
            ]))
            .expect_err("unknown argument"),
            "unknown argument: --flag"
        );
        assert_eq!(
            parse_runner_args(&argv(&[
                "--workspace",
                "C:\\ws",
                "--temp",
                "C:\\tmp",
                "--mode",
                "read-only",
                "--"
            ]))
            .expect_err("no command"),
            "missing command after --"
        );
        assert_eq!(
            parse_runner_args(&argv(&[
                "--workspace",
                "C:\\ws",
                "--temp",
                "C:\\tmp",
                "--mode",
                "read-only",
                "--",
                "cmd",
                "--workspace"
            ]))
            .expect("trailing wrapped tokens belong to the child"),
            RunnerArgs {
                workspace: PathBuf::from("C:\\ws"),
                temp: PathBuf::from("C:\\tmp"),
                mode: ConfinedSandboxMode::ReadOnly,
                write_sid: None,
                temp_write_sid: None,
                command: "cmd".to_owned(),
                args: vec!["--workspace".to_owned()],
            }
        );
    }

    #[test]
    fn a_temp_root_inside_the_workspace_is_detected() {
        let root = std::env::temp_dir();
        assert!(is_inside(&root, &root.join("child")).expect("inside"));
        assert!(!is_inside(&root.join("child"), &root).expect("outside"));
    }

    #[test]
    fn the_failure_contract_constants_match_the_seam_rules() {
        assert_eq!(RUNNER_SIGNATURE, "windows-acl-run");
        assert_eq!(RUNNER_FAILURE_EXIT, 127);
    }
}
