//! The `windows-acl-run` confinement runner binary.
//!
//! The sandbox seam spawns this executable in place of the caller's command when
//! the Windows ACL rung is selected: it creates the write-restricted token for
//! the workspace, spawns the wrapped argv under it with the caller's stdio, and
//! mirrors the child's exit code. Its argv contract is the oracle's runner
//! contract; a standard Cargo install places it beside `dsh`, which is where the
//! provider resolves it.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    let code = dsh_sandbox::windows_acl_run(&args);
    #[cfg(not(windows))]
    let code = {
        let _ = &args;
        eprintln!(
            "windows-acl-run: the Windows ACL restricted-token rung is only available on Windows"
        );
        127
    };
    std::process::exit(code);
}
