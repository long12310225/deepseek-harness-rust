//! Real Windows ACL confinement: the `windows-acl-run` runner and the sandbox
//! seam's grant materialization, exercised on this host.
//!
//! Ports the intent of `packages/shell/pwsh-sandbox/tests/acl.e2e.ts`: read-only
//! denies writes, workspace-write allows its promised roots while denying escape
//! writes, and the partial-enforcement/denial facts ride the settled result.
//! These tests need no administrator rights — every directory they grant is
//! owned by the current user, which is the rung's documented precondition.
//!
//! The `cmd /c` command lines stay free of embedded quotes: the runner builds the
//! child command line with `CommandLineToArgvW` quoting (the oracle's rule, and
//! what pwsh expects), while `cmd.exe` does not implement that escaping. Every
//! path these tests use is quote-free, so cmd parses the line unchanged.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use dsh_sandbox::{
    ConfinedSandboxMode, LocalSandboxProvider, SandboxEnforcement, SandboxLocalConfig, SandboxMode,
    SandboxPlatform, SandboxPolicy, SandboxProvider,
};

/// The runner under test: Cargo builds it for the integration test and exports
/// its exact path, so the provider never has to guess an installation layout.
fn runner() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_windows-acl-run"))
}

/// A scratch workspace the current user owns.
fn scratch_workspace() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("dsh-acl-test-ws-")
        .tempdir_in(std::env::temp_dir())
        .expect("scratch workspace")
}

/// The runner's standalone argv for one mode over `workspace`.
fn runner_args(workspace: &Path, temp: &Path, mode: &str) -> Vec<String> {
    vec![
        "--workspace".to_owned(),
        workspace.to_string_lossy().into_owned(),
        "--temp".to_owned(),
        temp.to_string_lossy().into_owned(),
        "--mode".to_owned(),
        mode.to_owned(),
    ]
}

/// Run the runner binary with the given prefix and one `cmd /c` command line.
fn run_confined(prefix: &[String], command: &str) -> Output {
    let mut process = Command::new(&prefix[0]);
    process
        .args(&prefix[1..])
        .arg("--")
        .args(["cmd", "/c", command]);
    process.output().expect("runner spawn")
}

/// The stderr text of one settled run.
fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A path outside every granted root: the user profile, which the restricted
/// token may read but must not write.
fn outside_path(label: &str) -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("dsh-acl-test-{label}-{}.txt", std::process::id()))
}

/// A provider over the real host with this test's runner.
fn provider() -> LocalSandboxProvider {
    LocalSandboxProvider::for_host(SandboxLocalConfig {
        windows_acl_runner: Some(runner()),
        ..SandboxLocalConfig::default()
    })
    .expect("provider")
}

/// Confine one `cmd /c` invocation through the provider and run it.
fn run_through_provider(
    provider: &LocalSandboxProvider,
    policy: &SandboxPolicy,
    command: &str,
) -> (Output, dsh_sandbox::ConfinedArgv) {
    let confined = provider
        .confine(
            &["cmd".to_owned(), "/c".to_owned(), command.to_owned()],
            policy,
        )
        .expect("confine");
    let mut process = Command::new(&confined.argv[0]);
    process.args(&confined.argv[1..]);
    // The provider's argv already ends with the wrapped `cmd /c <command>`.
    (process.output().expect("confined spawn"), confined)
}

#[test]
fn a_restricted_read_only_run_of_a_trivial_command_succeeds() {
    let workspace = scratch_workspace();
    let prefix = {
        let mut argv = vec![runner().to_string_lossy().into_owned()];
        argv.extend(runner_args(
            workspace.path(),
            &std::env::temp_dir(),
            "read-only",
        ));
        argv
    };
    let output = run_confined(&prefix, "echo hello-from-confined");
    assert!(
        output.status.success(),
        "read-only run failed: {}",
        stderr(&output)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("hello-from-confined"),
        "missing child output: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !stderr(&output).contains("windows-acl-run:"),
        "unexpected runner failure: {}",
        stderr(&output)
    );
}

#[test]
fn workspace_write_allows_the_workspace_and_denies_an_escape_write() {
    let workspace = scratch_workspace();
    let mut prefix = vec![runner().to_string_lossy().into_owned()];
    prefix.extend(runner_args(
        workspace.path(),
        &std::env::temp_dir(),
        "workspace-write",
    ));

    let inside = workspace.path().join("inside.txt");
    let allowed = run_confined(&prefix, &format!("echo inside > {}", inside.display()));
    assert!(
        allowed.status.success(),
        "workspace write failed: {}",
        stderr(&allowed)
    );
    assert_eq!(
        std::fs::read_to_string(&inside).expect("workspace file"),
        "inside \r\n"
    );

    // The oracle's denial marker for the ACL dialect (cmd: "Access is denied.").
    let outside = outside_path("escape");
    let _ = std::fs::remove_file(&outside);
    let denied = run_confined(&prefix, &format!("echo outside > {}", outside.display()));
    assert!(!denied.status.success(), "escape write unexpectedly ran");
    let denied_stderr = stderr(&denied).to_lowercase();
    assert!(
        denied_stderr.contains("access is denied"),
        "missing the oracle's denial marker: {denied_stderr}"
    );
    assert!(!outside.exists(), "the escape write created a file");
}

#[test]
fn read_only_denies_a_workspace_write() {
    let workspace = scratch_workspace();
    let mut prefix = vec![runner().to_string_lossy().into_owned()];
    prefix.extend(runner_args(
        workspace.path(),
        &std::env::temp_dir(),
        "read-only",
    ));
    let target = workspace.path().join("read-only.txt");
    let denied = run_confined(&prefix, &format!("echo denied > {}", target.display()));
    assert!(!denied.status.success(), "read-only write unexpectedly ran");
    assert!(
        stderr(&denied).to_lowercase().contains("access is denied"),
        "missing the denial marker: {}",
        stderr(&denied)
    );
    assert!(!target.exists());
}

#[test]
fn a_private_temp_directory_inside_the_workspace_is_refused() {
    // The oracle's SANDBOX_INVALID_TEMP_ROOT boundary: a private temp directory
    // there would inherit the standing workspace grant.
    let workspace = scratch_workspace();
    let inner_temp = workspace.path().join("temp");
    std::fs::create_dir(&inner_temp).expect("inner temp");
    let mut prefix = vec![runner().to_string_lossy().into_owned()];
    prefix.extend(runner_args(
        workspace.path(),
        &inner_temp,
        "workspace-write",
    ));
    let output = run_confined(&prefix, "exit 0");
    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(127));
    assert!(
        stderr(&output)
            .contains("windows-acl-run: Windows ACL temp root must be outside the workspace"),
        "unexpected runner diagnostic: {}",
        stderr(&output)
    );
}

#[test]
fn a_missing_workspace_directory_fails_closed_at_the_runner_boundary() {
    let workspace = scratch_workspace();
    let missing = workspace.path().join("does-not-exist");
    let mut prefix = vec![runner().to_string_lossy().into_owned()];
    prefix.extend(runner_args(&missing, &std::env::temp_dir(), "read-only"));
    let output = run_confined(&prefix, "exit 0");
    assert_eq!(output.status.code(), Some(127));
    assert!(
        stderr(&output).contains("--workspace is not an existing directory"),
        "unexpected runner diagnostic: {}",
        stderr(&output)
    );
}

#[test]
fn the_seam_confines_through_the_provider_with_partial_enforcement_facts() {
    let workspace = scratch_workspace();
    let provider = provider();
    assert_eq!(provider.platform(), SandboxPlatform::Windows);

    // A session-bearing workspace-write policy materializes the capability
    // grants and hands the runner both SIDs.
    let mut policy = SandboxPolicy::new(ConfinedSandboxMode::WorkspaceWrite, workspace.path());
    policy.session_id = Some("test-session".to_owned());

    let inside = workspace.path().join("seam-inside.txt");
    let (allowed, confined) = run_through_provider(
        &provider,
        &policy,
        &format!("echo seam > {}", inside.display()),
    );
    assert_eq!(confined.enforcement, SandboxEnforcement::Partial);
    assert_eq!(
        confined.denial_signatures,
        vec![
            "access is denied".to_owned(),
            "access to the path".to_owned(),
            "permission denied".to_owned(),
            "operation not permitted".to_owned(),
        ]
    );
    assert_eq!(
        confined.runner_failure_rules[0].fatal_signatures,
        vec!["windows-acl-run: ".to_owned()]
    );
    assert_eq!(
        confined.runner_failure_rules[0].allowed_exit_codes,
        vec![127]
    );
    assert_eq!(Path::new(&confined.argv[0]), runner());
    assert!(confined.argv.iter().any(|part| part == "--write-sid"));
    assert!(confined.argv.iter().any(|part| part == "--temp-write-sid"));
    assert!(
        allowed.status.success(),
        "seam workspace write failed: {}",
        stderr(&allowed)
    );
    assert!(inside.exists());

    // ...and an escape write still fails with the ACL dialect.
    let outside = outside_path("seam");
    let _ = std::fs::remove_file(&outside);
    let (denied, _) = run_through_provider(
        &provider,
        &policy,
        &format!("echo seam > {}", outside.display()),
    );
    assert!(!denied.status.success(), "escape write unexpectedly ran");
    assert!(
        stderr(&denied).to_lowercase().contains("access is denied"),
        "missing the denial marker: {}",
        stderr(&denied)
    );
    assert!(!outside.exists());
}

#[test]
fn a_read_only_seam_policy_passes_no_capability_sids() {
    let workspace = scratch_workspace();
    let provider = provider();
    let policy = SandboxPolicy::new(ConfinedSandboxMode::ReadOnly, workspace.path());
    let confined = provider
        .confine(
            &["cmd".to_owned(), "/c".to_owned(), "exit 0".to_owned()],
            &policy,
        )
        .expect("confine");
    assert!(!confined.argv.iter().any(|part| part == "--write-sid"));
    assert!(!confined.argv.iter().any(|part| part == "--temp-write-sid"));
    assert_eq!(confined.enforcement, SandboxEnforcement::Partial);
}

#[test]
fn an_agentless_workspace_write_policy_reaches_the_runner_with_the_temp_root_only() {
    let workspace = scratch_workspace();
    let provider = provider();
    let policy = SandboxPolicy::new(ConfinedSandboxMode::WorkspaceWrite, workspace.path());
    let confined = provider
        .confine(&["cmd".to_owned()], &policy)
        .expect("confine");
    assert!(!confined.argv.iter().any(|part| part == "--write-sid"));
    let mode_index = confined
        .argv
        .iter()
        .position(|part| part == "--mode")
        .expect("mode argument");
    assert_eq!(confined.argv[mode_index + 1], "workspace-write");
}

#[test]
fn the_platform_chain_selects_the_rung_for_a_confined_preset() {
    let provider = provider();
    let selected = provider
        .selected(SandboxMode::ReadOnly.confined().expect("confined"))
        .expect("the Windows chain has a rung");
    assert_eq!(selected.runner.as_str(), "windows-acl");
    assert_eq!(selected.enforcement, SandboxEnforcement::Partial);
}

#[test]
fn a_windows_runner_path_that_is_not_absolute_is_refused() {
    let error = match LocalSandboxProvider::for_host(SandboxLocalConfig {
        windows_acl_runner: Some(PathBuf::from("windows-acl-run.exe")),
        ..SandboxLocalConfig::default()
    }) {
        Ok(_) => panic!("a relative runner path must be refused"),
        Err(error) => error,
    };
    assert_eq!(
        error,
        "sandbox-local: windowsAclRunner must be an absolute path, got windows-acl-run.exe"
    );
}
