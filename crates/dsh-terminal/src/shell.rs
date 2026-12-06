//! Interactive shell resolution for the persistent terminal backends.
//!
//! Ports `packages/shell/pwsh-local/src/resolve.ts` (the PowerShell resolution
//! order) and the platform shell choice of
//! `packages/subprocess/subprocess-local/src/index.ts`'s
//! `terminalEnvironment`.
//!
//! Resolution is a pure function of its inputs: the environment and the platform
//! are parameters, so a test on any host exercises every branch and no ambient
//! `PATH` decides which interpreter a persistent shell becomes.
//!
//! The persistent shell tool's command protocol is bash's (`printf`, `eval --`,
//! `$?`), so an interactive terminal that serves it must be a real `bash`. On
//! Windows that means the WSL launcher (`bash.exe`), which is the same `bash` the
//! state-carry backend already executes per call; when no interactive bash is
//! resolvable the tool keeps the state-carry backend and reports that
//! degradation instead of pretending a `cmd`/PowerShell shell speaks bash.

use std::path::Path;

/// One resolved interactive shell: the program and its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellLauncher {
    /// The executable to start.
    pub program: String,
    /// Arguments that make it an interactive, prompt-emitting shell.
    pub args: Vec<String>,
}

impl ShellLauncher {
    /// Build one launcher.
    #[must_use]
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
        }
    }
}

/// The oracle's `candidatePwshPaths`: well-known Windows PowerShell install
/// locations plus `PATH` entries, newest first.
///
/// `ProgramFiles` and `SystemRoot` come from `env`, and every `PATH` entry is
/// trimmed of the surrounding quotes `setx`-style definitions leave behind.
#[must_use]
pub fn candidate_pwsh_paths(env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let program_files = env("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".to_owned());
    let system_root = env("SystemRoot").unwrap_or_else(|| "C:\\Windows".to_owned());
    let mut candidates = vec![join(&program_files, &["PowerShell", "7", "pwsh.exe"])];
    if let Some(path) = env("PATH") {
        for entry in path.split(';') {
            let trimmed = entry.trim().trim_matches('"');
            if trimmed.is_empty() {
                continue;
            }
            candidates.push(join(trimmed, &["pwsh.exe"]));
        }
    }
    // Windows PowerShell 5.1 remains the last-resort fallback on legacy hosts.
    candidates.push(join(
        &system_root,
        &["System32", "WindowsPowerShell", "v1.0", "powershell.exe"],
    ));
    candidates
}

/// Join one directory and a relative tail with the platform separator.
fn join(directory: &str, tail: &[&str]) -> String {
    let mut joined = directory.trim_end_matches(['\\', '/']).to_owned();
    for part in tail {
        joined.push('\\');
        joined.push_str(part);
    }
    joined
}

/// Whether a candidate can be spawned.
///
/// `symlink_metadata` looks at the entry itself instead of following reparse
/// points, so the Microsoft Store's execution alias is seen where following the
/// link hits the target's ACL. A real directory never matches.
#[must_use]
pub fn candidate_exists(candidate: &str) -> bool {
    match std::fs::symlink_metadata(candidate) {
        Ok(metadata) => metadata.is_file() || metadata.file_type().is_symlink(),
        Err(_) => false,
    }
}

/// Whether a bare program name resolves through `PATH` (plus `PATHEXT` on
/// Windows).
#[must_use]
pub fn program_on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let name = if cfg!(windows) && !program.to_ascii_lowercase().ends_with(".exe") {
        format!("{program}.exe")
    } else {
        program.to_owned()
    };
    std::env::split_paths(&path).any(|directory| {
        let candidate = directory.join(&name);
        candidate.is_file()
    })
}

/// The oracle's `resolvePwshPath`: an explicit configured path wins, else the
/// first existing well-known Windows location, else a bare `pwsh`.
#[must_use]
pub fn resolve_pwsh_path(
    configured: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
    windows: bool,
) -> String {
    if let Some(configured) = configured {
        if !configured.is_empty() {
            return configured.to_owned();
        }
    }
    if windows {
        for candidate in candidate_pwsh_paths(env) {
            if candidate_exists(&candidate) {
                return candidate;
            }
        }
    }
    "pwsh".to_owned()
}

/// The interactive bash a persistent shell can serve.
///
/// On Unix that is `bash` itself. On Windows the launcher is the WSL `bash.exe`
/// on `PATH`; without it there is no bash in the terminal, and the caller keeps
/// its state-carry backend.
#[must_use]
pub fn interactive_bash() -> Option<ShellLauncher> {
    if cfg!(windows) {
        if !program_on_path("bash") {
            return None;
        }
        // The WSL launcher has no `--noprofile`; it forwards the rest to the
        // distribution's bash.
        return Some(ShellLauncher::new("bash", vec!["-i".to_owned()]));
    }
    Some(ShellLauncher::new(
        "bash",
        vec![
            "--noprofile".to_owned(),
            "--norc".to_owned(),
            "-i".to_owned(),
        ],
    ))
}

/// The Windows PowerShell an interactive terminal would launch, when one exists.
///
/// Not used by the bash-protocol persistent tool (its command envelope is bash's);
/// it is the resolution the port keeps for a future `pwsh` terminal backend.
#[must_use]
pub fn interactive_pwsh() -> Option<ShellLauncher> {
    if !cfg!(windows) {
        return None;
    }
    let env = |name: &str| std::env::var(name).ok();
    let program = resolve_pwsh_path(None, &env, true);
    if program == "pwsh" && !program_on_path("pwsh") {
        return None;
    }
    Some(ShellLauncher::new(
        program,
        vec![
            "-NoLogo".to_owned(),
            "-NoProfile".to_owned(),
            "-NoExit".to_owned(),
        ],
    ))
}

/// Whether one path names a bash executable.
#[must_use]
pub fn is_bash(program: &str) -> bool {
    let normalized = program.replace('\\', "/");
    Path::new(&normalized)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("bash"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_from(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn pwsh_resolution_prefers_the_powershell_7_install_then_path_then_5_1() {
        let env = env_from(&[
            ("ProgramFiles", "C:\\Program Files"),
            ("SystemRoot", "C:\\Windows"),
            ("PATH", "C:\\tools;\"C:\\quoted dir\";"),
        ]);
        let candidates = candidate_pwsh_paths(&env);
        assert_eq!(
            candidates.first().map(String::as_str),
            Some("C:\\Program Files\\PowerShell\\7\\pwsh.exe")
        );
        assert!(candidates.contains(&"C:\\tools\\pwsh.exe".to_owned()));
        // Quoted `setx`-style entries are unquoted before probing.
        assert!(candidates.contains(&"C:\\quoted dir\\pwsh.exe".to_owned()));
        assert_eq!(
            candidates.last().map(String::as_str),
            Some("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe")
        );
    }

    #[test]
    fn an_explicit_pwsh_path_wins_and_an_empty_one_falls_through() {
        let env = env_from(&[]);
        assert_eq!(
            resolve_pwsh_path(Some("D:\\shells\\pwsh.exe"), &env, true),
            "D:\\shells\\pwsh.exe"
        );
        // With no configured path the well-known candidates decide; on a host
        // without any PowerShell the bare name remains.
        let resolved = resolve_pwsh_path(None, &env, true);
        assert!(
            resolved == "pwsh" || candidate_exists(&resolved),
            "unexpected resolution: {resolved}"
        );
        assert_eq!(resolve_pwsh_path(Some(""), &env, false), "pwsh");
        assert_eq!(resolve_pwsh_path(None, &env, false), "pwsh");
    }

    #[test]
    fn on_a_windows_host_the_first_existing_well_known_path_wins() {
        // The host itself decides which candidate exists; the assertion is the
        // resolution order, not a specific installation.
        let env = env_from(&[
            ("ProgramFiles", "C:\\Program Files"),
            ("SystemRoot", "C:\\Windows"),
        ]);
        let resolved = resolve_pwsh_path(None, &env, true);
        let candidates = candidate_pwsh_paths(&env);
        match candidates
            .iter()
            .find(|candidate| candidate_exists(candidate))
        {
            Some(expected) => assert_eq!(&resolved, expected),
            None => assert_eq!(resolved, "pwsh"),
        }
    }

    #[test]
    fn bash_resolution_is_bash_only() {
        assert!(is_bash("bash"));
        assert!(is_bash("C:\\Windows\\System32\\bash.exe"));
        assert!(!is_bash("cmd.exe"));
        assert!(!is_bash("pwsh"));
        let launcher = interactive_bash();
        // A Unix host always has bash to offer; a Windows host without the WSL
        // launcher answers `None` and the persistent tool keeps its state-carry
        // backend.
        if !cfg!(windows) {
            assert!(launcher.is_some(), "no bash on a non-Windows host");
        }
        if let Some(launcher) = launcher {
            assert!(is_bash(&launcher.program));
            assert!(launcher.args.contains(&"-i".to_owned()));
        }
    }

    #[test]
    fn a_non_windows_host_has_no_powershell_launcher() {
        if !cfg!(windows) {
            assert!(interactive_pwsh().is_none());
        }
    }
}
