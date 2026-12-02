//! Classify observed sandbox runner failures and file-effect denials.
//!
//! Ports `packages/sandbox/sandbox/src/diagnostics.ts`. A consumer asks two
//! questions of a failed run: did the runner itself fail before the command
//! could start (a sandbox problem), or did confinement block a file effect (a
//! policy denial)? Exit status alone never answers either, so these helpers
//! require the backend's own stderr evidence.

use std::path::Path;

use crate::plan::RunnerFailureRule;

/// Classify one settled process against the selected backend's structured
/// runner-failure rules.
///
/// Each rule requires a nonzero exit, its optional exit-code gate, and a fatal
/// signature on one stderr line after exact informational lines are excluded.
///
/// # Returns
///
/// The first matching fatal stderr line, or `None` when the evidence is
/// insufficient. `None` for `exit_code` means the process died by signal.
#[must_use]
pub fn classify_runner_failure(
    exit_code: Option<i32>,
    stderr: &str,
    rules: &[RunnerFailureRule],
) -> Option<String> {
    let exit_code = exit_code.filter(|code| *code != 0)?;
    for rule in rules {
        if !rule.allowed_exit_codes.is_empty() && !rule.allowed_exit_codes.contains(&exit_code) {
            continue;
        }
        let informational: Vec<String> = rule
            .informational_lines
            .iter()
            .map(|line| line.to_lowercase())
            .collect();
        // An empty or whitespace-only substring is not meaningful runner
        // evidence; ignore it while keeping valid signatures beside it active.
        let fatal: Vec<String> = rule
            .fatal_signatures
            .iter()
            .filter(|signature| !signature.trim().is_empty())
            .map(|signature| signature.to_lowercase())
            .collect();
        for line in stderr_lines(stderr) {
            let lowered = line.to_lowercase();
            if informational.contains(&lowered) {
                continue;
            }
            if fatal.iter().any(|signature| lowered.contains(signature)) {
                return Some(line.to_owned());
            }
        }
    }
    None
}

/// Match a nonzero exit against case-insensitive stderr signatures.
///
/// # Returns
///
/// Whether this is a nonzero exit whose stderr matches one of the selected
/// backend's denial signatures — the evidence that confinement worked and
/// blocked a file effect.
#[must_use]
pub fn matches_signature(exit_code: Option<i32>, stderr: &str, signatures: &[String]) -> bool {
    let Some(exit_code) = exit_code else {
        return false;
    };
    if exit_code == 0 {
        return false;
    }
    let lowered = stderr.to_lowercase();
    signatures
        .iter()
        .any(|signature| lowered.contains(&signature.to_lowercase()))
}

/// Attribute a spawn rejection to the confinement runner.
///
/// The oracle requires Node's `ENOENT`/`EACCES`, an error path equal to the
/// runner program (`argv[0]`), and a spawn syscall, after independently ruling
/// out the caller-owned working directory. A Rust `std::io::Error` carries
/// neither a path nor a syscall, so this port keeps the two facts it can check —
/// a usable working directory and an executable-resolution/permission kind — and
/// leaves program identity to the caller: only the executor that spawned the
/// runner calls it, so `argv[0]` is implicit. A usable-cwd rejection therefore
/// identifies the runner's own start failure, and a rejection that never reached
/// the runner (an unusable cwd) does not.
///
/// The workdir is checked at classification time, not atomically with the spawn;
/// concurrent path replacement may change attribution but cannot permit an
/// unconfined execution.
///
/// # Returns
///
/// Whether the rejection has executable-specific runner evidence.
#[must_use]
pub fn is_runner_spawn_failure(error: &std::io::Error, workdir: &Path) -> bool {
    if !is_usable_workdir(workdir) {
        return false;
    }
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    )
}

/// Whether the caller-owned working directory can be entered.
fn is_usable_workdir(path: &Path) -> bool {
    path.is_dir() && std::fs::read_dir(path).is_ok()
}

/// Split stderr into lines the way the oracle's `/\r?\n/u` split does: on `\n`
/// alone, with a trailing `\r` removed from each line (a lone `\r` stays inside
/// its line).
fn stderr_lines(stderr: &str) -> impl Iterator<Item = &str> {
    stderr
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Runner;

    #[test]
    fn a_bwrap_fatal_line_identifies_a_runner_failure_on_any_nonzero_exit() {
        let rules = Runner::Bwrap.runner_failure_rules();
        let detail = classify_runner_failure(
            Some(1),
            "bwrap: setting up uid map: Permission denied\n",
            &rules,
        );
        assert_eq!(
            detail.as_deref(),
            Some("bwrap: setting up uid map: Permission denied")
        );
        assert_eq!(
            classify_runner_failure(Some(0), "bwrap: whatever", &rules),
            None
        );
        assert_eq!(
            classify_runner_failure(None, "bwrap: whatever", &rules),
            None
        );
        assert_eq!(classify_runner_failure(Some(1), "", &rules), None);
        assert_eq!(
            classify_runner_failure(Some(1), "sh: cannot open /x\n", &rules),
            None
        );
    }

    #[test]
    fn landlock_failure_is_exit_gated_and_its_partial_notice_is_informational() {
        let rules = Runner::Landlock.runner_failure_rules();
        // The informational line contains the fatal signature; it must never be
        // read as a runner failure.
        assert_eq!(
            classify_runner_failure(
                Some(crate::plan::LANDLOCK_FAILURE_EXIT),
                "landlock-run: partial enforcement (older Landlock ABI)\n",
                &rules
            ),
            None
        );
        // The exit gate keeps a wrapped command that merely prints the signature
        // from being misclassified.
        assert_eq!(
            classify_runner_failure(
                Some(1),
                "landlock-run: landlock is not enforced by this kernel (ABI unsupported or disabled)\n",
                &rules
            ),
            None
        );
        assert_eq!(
            classify_runner_failure(
                Some(crate::plan::LANDLOCK_FAILURE_EXIT),
                "landlock-run: landlock is not enforced by this kernel (ABI unsupported or disabled)\n",
                &rules
            )
            .as_deref(),
            Some(
                "landlock-run: landlock is not enforced by this kernel (ABI unsupported or disabled)"
            )
        );
    }

    #[test]
    fn informational_exclusion_is_case_insensitive_and_line_exact() {
        let rules = vec![RunnerFailureRule {
            allowed_exit_codes: vec![125],
            fatal_signatures: vec!["runner: ".to_owned()],
            informational_lines: vec!["runner: benign".to_owned()],
        }];
        assert_eq!(
            classify_runner_failure(Some(125), "RUNNER: BENIGN\nrunner: fatal\n", &rules)
                .as_deref(),
            Some("runner: fatal")
        );
        // A line that merely CONTAINS the informational text is not excluded.
        assert_eq!(
            classify_runner_failure(Some(125), "prefix runner: benign\n", &rules).as_deref(),
            Some("prefix runner: benign")
        );
    }

    #[test]
    fn carriageless_crlf_lines_still_match() {
        let rules = Runner::Bwrap.runner_failure_rules();
        assert_eq!(
            classify_runner_failure(Some(1), "first\r\nbwrap: boom\r\n", &rules).as_deref(),
            Some("bwrap: boom")
        );
    }

    #[test]
    fn blank_signatures_are_ignored() {
        let rules = vec![RunnerFailureRule {
            allowed_exit_codes: Vec::new(),
            fatal_signatures: vec!["   ".to_owned(), "real: ".to_owned()],
            informational_lines: Vec::new(),
        }];
        assert_eq!(
            classify_runner_failure(Some(2), "keep going\n", &rules),
            None
        );
        assert_eq!(
            classify_runner_failure(Some(2), "real: problem\n", &rules).as_deref(),
            Some("real: problem")
        );
    }

    #[test]
    fn denial_signatures_require_a_nonzero_exit_and_match_case_insensitively() {
        let signatures = Runner::Bwrap.denial_signatures();
        assert!(matches_signature(
            Some(1),
            "bash: line 1: /x: Read-only file system",
            &signatures
        ));
        assert!(!matches_signature(Some(0), "nothing", &signatures));
        assert!(!matches_signature(
            None,
            "Read-only file system",
            &signatures
        ));
        // A dialect never claims a denial another backend produces.
        assert!(!matches_signature(
            Some(1),
            "sh: /x: Permission denied",
            &signatures
        ));
        let landlock = Runner::Landlock.denial_signatures();
        assert!(matches_signature(
            Some(1),
            "sh: /x: Permission denied",
            &landlock
        ));
        let seatbelt = Runner::Seatbelt.denial_signatures();
        assert!(matches_signature(
            Some(1),
            "sh: /x: Operation not permitted",
            &seatbelt
        ));
    }

    #[test]
    fn a_runner_start_failure_needs_a_usable_workdir() {
        let workdir = tempfile::tempdir().expect("workdir");
        assert!(is_runner_spawn_failure(
            &std::io::Error::from(std::io::ErrorKind::NotFound),
            workdir.path()
        ));
        assert!(is_runner_spawn_failure(
            &std::io::Error::from(std::io::ErrorKind::PermissionDenied),
            workdir.path()
        ));
        assert!(!is_runner_spawn_failure(
            &std::io::Error::from(std::io::ErrorKind::Other),
            workdir.path()
        ));
        // The caller-owned cwd is ruled out independently: a missing workdir is
        // never attributed to the runner.
        let missing = workdir.path().join("gone");
        assert!(!is_runner_spawn_failure(
            &std::io::Error::from(std::io::ErrorKind::NotFound),
            &missing
        ));
    }
}
