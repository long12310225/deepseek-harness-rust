//! Platform profile builders: the exact arguments each backend receives.
//!
//! Ports `packages/sandbox/sandbox-local/src/profiles.ts`. Each builder returns
//! everything before the trailing `--` argv separator; the provider appends
//! `--` and the caller's argv.

use std::path::Path;

use crate::mode::{ConfinedSandboxMode, SandboxPolicy};
use crate::roots::{
    SandboxInvalidRootError, json_string, workspace_writable_roots, writable_roots,
};

/// Build the bwrap profile arguments for one file-effect policy.
///
/// The profile is a read-only host root, a fresh `/dev`, and `/proc` from a
/// private PID namespace, so commands manage their descendants but cannot see
/// host processes and procfs magic links cannot bypass the mounts.
/// `workspace-write` adds an ephemeral `/tmp` and a writable bind for the
/// workspace and each explicit extra root; `read-only` adds nothing, so the
/// extra grants are ignored exactly as the mode promises.
///
/// # Errors
///
/// [`SandboxInvalidRootError`] for an extra root the policy cannot grant.
pub fn bwrap_profile_args(policy: &SandboxPolicy) -> Result<Vec<String>, SandboxInvalidRootError> {
    let mut args = vec![
        "--ro-bind".to_owned(),
        "/".to_owned(),
        "/".to_owned(),
        "--dev".to_owned(),
        "/dev".to_owned(),
        "--unshare-pid".to_owned(),
        "--proc".to_owned(),
        "/proc".to_owned(),
        "--die-with-parent".to_owned(),
    ];
    if policy.mode == ConfinedSandboxMode::WorkspaceWrite {
        args.push("--tmpfs".to_owned());
        args.push("/tmp".to_owned());
        for root in workspace_writable_roots(&policy.execution())? {
            let spelling = root.to_string_lossy().into_owned();
            args.push("--bind".to_owned());
            args.push(spelling.clone());
            args.push(spelling);
        }
    }
    Ok(args)
}

/// Build the Landlock launcher grant arguments for one file-effect policy.
///
/// Everything not granted is denied: the launcher's ruleset is an allow-list.
/// `/dev/null` is the writable file under both modes (never `/dev`, which would
/// re-open `/dev/shm` to a `read-only` run); `workspace-write` adds the host
/// `/tmp` and each workspace-owned root.
///
/// # Errors
///
/// [`SandboxInvalidRootError`] for an extra root the policy cannot grant.
pub fn landlock_profile_args(
    policy: &SandboxPolicy,
) -> Result<Vec<String>, SandboxInvalidRootError> {
    let mut read_write = vec![Path::new("/dev/null").to_path_buf()];
    if policy.mode == ConfinedSandboxMode::WorkspaceWrite {
        read_write.push(Path::new("/tmp").to_path_buf());
        read_write.extend(workspace_writable_roots(&policy.execution())?);
    }
    let mut args = vec!["--ro".to_owned(), "/".to_owned()];
    for root in read_write {
        args.push("--rw".to_owned());
        args.push(root.to_string_lossy().into_owned());
    }
    Ok(args)
}

/// Quote one path as an SBPL string literal.
fn sbpl_string(path: &Path) -> String {
    json_string(&path.to_string_lossy())
}

/// Build the `sandbox-exec` arguments and SBPL profile for one policy.
///
/// The profile is allow-default with `(deny file-write*)` plus write allow-lists
/// derived from the shared [`writable_roots`] helper (canonical, deduplicated),
/// so exactly the mode's promised file effects are governed and the Seatbelt
/// grant can never drift from the in-process filesystem fence.
///
/// # Errors
///
/// [`SandboxInvalidRootError`] for an extra root the policy cannot grant.
pub fn seatbelt_profile_args(
    policy: &SandboxPolicy,
) -> Result<Vec<String>, SandboxInvalidRootError> {
    let mut forms = vec![
        "(version 1)".to_owned(),
        "(allow default)".to_owned(),
        "(deny file-write*)".to_owned(),
        format!(
            "(allow file-write* (literal {}))",
            sbpl_string(Path::new("/dev/null"))
        ),
    ];
    let roots = writable_roots(&policy.execution())?;
    if !roots.is_empty() {
        let subpaths = roots
            .iter()
            .map(|root| format!("(subpath {})", sbpl_string(root)))
            .collect::<Vec<String>>()
            .join(" ");
        forms.push(format!("(allow file-write* {subpaths})"));
    }
    Ok(vec!["-p".to_owned(), forms.join(" ")])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roots::canonical_path;

    /// The profile every Seatbelt policy starts with.
    const SEATBELT_READ_ONLY: &str = concat!(
        "(version 1) (allow default) (deny file-write*) ",
        "(allow file-write* (literal \"/dev/null\"))"
    );

    fn policy(mode: ConfinedSandboxMode, root: impl Into<std::path::PathBuf>) -> SandboxPolicy {
        SandboxPolicy::new(mode, root)
    }

    #[test]
    fn bwrap_read_only_is_a_read_only_root_with_a_private_pid_namespace() {
        assert_eq!(
            bwrap_profile_args(&policy(ConfinedSandboxMode::ReadOnly, "/ws")).expect("profile"),
            vec![
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--unshare-pid",
                "--proc",
                "/proc",
                "--die-with-parent",
            ]
        );
    }

    #[test]
    fn bwrap_workspace_write_adds_an_ephemeral_tmp_and_a_workspace_bind() {
        assert_eq!(
            bwrap_profile_args(&policy(ConfinedSandboxMode::WorkspaceWrite, "/ws"))
                .expect("profile"),
            vec![
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--unshare-pid",
                "--proc",
                "/proc",
                "--die-with-parent",
                "--tmpfs",
                "/tmp",
                "--bind",
                "/ws",
                "/ws",
            ]
        );
    }

    #[test]
    fn bwrap_binds_each_explicit_extra_root_beside_the_workspace() {
        let extra = tempfile::tempdir().expect("extra");
        let physical = std::fs::canonicalize(extra.path()).expect("canonical");
        let mut policy = policy(ConfinedSandboxMode::WorkspaceWrite, "/ws");
        policy.additional_writable_roots.push(physical.clone());
        let args = bwrap_profile_args(&policy).expect("profile");
        let spelling = physical.to_string_lossy().into_owned();
        assert_eq!(
            args.last_chunk::<3>().expect("bind triple"),
            &["--bind".to_owned(), spelling.clone(), spelling]
        );
    }

    #[test]
    fn landlock_read_only_grants_the_tree_and_the_null_sink_only() {
        // /dev/null specifically, NOT /dev: a whole-/dev grant would let a
        // read-only run write real host paths beneath it (/dev/shm).
        assert_eq!(
            landlock_profile_args(&policy(ConfinedSandboxMode::ReadOnly, "/ws")).expect("grants"),
            vec!["--ro", "/", "--rw", "/dev/null"]
        );
    }

    #[test]
    fn landlock_workspace_write_adds_the_host_tmp_and_the_workspace() {
        assert_eq!(
            landlock_profile_args(&policy(ConfinedSandboxMode::WorkspaceWrite, "/ws"))
                .expect("grants"),
            vec![
                "--ro",
                "/",
                "--rw",
                "/dev/null",
                "--rw",
                "/tmp",
                "--rw",
                "/ws"
            ]
        );
    }

    #[test]
    fn landlock_workspace_write_adds_each_explicit_extra_root() {
        let extra = tempfile::tempdir().expect("extra");
        let physical = std::fs::canonicalize(extra.path()).expect("canonical");
        let mut policy = policy(ConfinedSandboxMode::WorkspaceWrite, "/ws");
        policy.additional_writable_roots.push(physical.clone());
        let grants = landlock_profile_args(&policy).expect("grants");
        assert_eq!(grants.len(), 10);
        assert_eq!(grants[8], "--rw");
        assert_eq!(grants[9], physical.to_string_lossy());
    }

    #[test]
    fn read_only_ignores_extra_roots_in_every_dialect() {
        let mut policy = policy(ConfinedSandboxMode::ReadOnly, "/ws");
        policy
            .additional_writable_roots
            .push(Path::new("/dsh-missing-grant").to_path_buf());
        let bwrap = bwrap_profile_args(&policy).expect("profile");
        assert!(!bwrap.contains(&"--bind".to_owned()));
        assert_eq!(
            landlock_profile_args(&policy).expect("grants"),
            vec!["--ro", "/", "--rw", "/dev/null"]
        );
        assert_eq!(
            seatbelt_profile_args(&policy).expect("profile"),
            vec!["-p".to_owned(), SEATBELT_READ_ONLY.to_owned()]
        );
    }

    #[test]
    fn seatbelt_read_only_is_allow_default_with_every_write_denied() {
        assert_eq!(
            seatbelt_profile_args(&policy(ConfinedSandboxMode::ReadOnly, "/ws")).expect("profile"),
            vec!["-p", SEATBELT_READ_ONLY]
        );
    }

    #[test]
    fn seatbelt_workspace_write_adds_one_allow_list_for_every_writable_root() {
        let profile = seatbelt_profile_args(&policy(ConfinedSandboxMode::WorkspaceWrite, "/ws"))
            .expect("profile");
        assert_eq!(profile[0], "-p");
        let text = &profile[1];
        assert!(text.starts_with(SEATBELT_READ_ONLY));
        // The workspace, /tmp, and the user temp dir, each as one subpath form.
        assert!(text.contains("(subpath \"/ws\")"));
        assert!(text.contains(&format!(
            "(subpath {})",
            json_string(&canonical_path(Path::new("/tmp")).to_string_lossy())
        )));
        assert!(text.contains(&format!(
            "(subpath {})",
            json_string(&canonical_path(&std::env::temp_dir()).to_string_lossy())
        )));
        // Exactly one allow-list form: the roots are joined inside it.
        assert_eq!(text.matches("(allow file-write*").count(), 2);
    }

    #[test]
    fn seatbelt_grants_every_explicit_extra_root() {
        let extra = tempfile::tempdir().expect("extra");
        let physical = std::fs::canonicalize(extra.path()).expect("canonical");
        let mut policy = policy(ConfinedSandboxMode::WorkspaceWrite, "/ws");
        policy.additional_writable_roots.push(physical.clone());
        let profile = seatbelt_profile_args(&policy).expect("profile");
        assert!(profile[1].contains(&format!(
            "(subpath {})",
            json_string(&physical.to_string_lossy())
        )));
    }

    #[test]
    fn seatbelt_dedups_a_workspace_root_that_already_is_the_temp_dir() {
        let temp = std::fs::canonicalize(std::env::temp_dir()).expect("canonical temp");
        let policy = policy(ConfinedSandboxMode::WorkspaceWrite, temp.clone());
        let profile = seatbelt_profile_args(&policy).expect("profile");
        let grant = format!("(subpath {})", json_string(&temp.to_string_lossy()));
        assert_eq!(profile[1].matches(&grant).count(), 1);
    }

    #[test]
    fn sbpl_strings_escape_quotes_and_backslashes() {
        assert_eq!(sbpl_string(Path::new("/ws")), "\"/ws\"");
        assert_eq!(sbpl_string(Path::new("/a\"b")), "\"/a\\\"b\"");
        assert_eq!(sbpl_string(Path::new("/a\\b")), "\"/a\\\\b\"");
    }
}
