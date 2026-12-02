//! Creating a child under a restricted token.
//!
//! Ports the restricted-token half of
//! `packages/subprocess/win32-process/src/process.ts` plus
//! `spawnSandboxedInherited`: the child is created SUSPENDED, assigned to a
//! kill-on-close Job, and only then resumed, so it can never survive the
//! runner. Its stdio is the caller's own handles (bytes flow straight through),
//! which is what the argv-prefix runner contract needs.
//!
//! A creation failure is a hard failure: the child is never retried with the
//! caller's unrestricted token.

use std::path::Path;

use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessAsUserW, GetExitCodeProcess, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};

use super::win32::{OwnedHandle, Win32Error, check_bool, last_error, wide};

/// `SW_HIDE`: keep the child's initial window hidden without changing console
/// inheritance.
const SW_HIDE: u16 = 0;

/// `INFINITE` wait.
const INFINITE: u32 = 0xFFFF_FFFF;

/// One settled confined child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChildOutcome {
    /// The child's process id.
    pub pid: u32,
    /// The direct process exit code (full 32-bit range).
    pub exit_code: u32,
}

/// Quote one argument according to `CommandLineToArgvW` parsing.
pub(crate) fn quote_arg(argument: &str) -> String {
    if argument.is_empty() {
        return "\"\"".to_owned();
    }
    if !argument.contains([' ', '\t', '"']) {
        return argument.to_owned();
    }
    let mut quoted = String::from("\"");
    let chars: Vec<char> = argument.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let mut backslashes = 0;
        while index < chars.len() && chars[index] == '\\' {
            backslashes += 1;
            index += 1;
        }
        if index == chars.len() {
            quoted.push_str(&"\\".repeat(backslashes * 2));
        } else if chars[index] == '"' {
            quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
            quoted.push('"');
            index += 1;
        } else {
            quoted.push_str(&"\\".repeat(backslashes));
            quoted.push(chars[index]);
            index += 1;
        }
    }
    quoted.push('"');
    quoted
}

/// Build the mutable command line `CreateProcessAsUserW` accepts.
pub(crate) fn build_command_line(program: &str, args: &[String]) -> String {
    std::iter::once(quote_arg(program))
        .chain(args.iter().map(|arg| quote_arg(arg)))
        .collect::<Vec<String>>()
        .join(" ")
}

/// One inherited standard handle.
fn standard_handle(selector: u32, label: &'static str) -> Result<HANDLE, Win32Error> {
    let handle = unsafe { GetStdHandle(selector) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(Win32Error::new("GetStdHandle", last_error()).with_detail(label));
    }
    Ok(handle)
}

/// Enable inheritance on one handle (Node clears it at startup, and
/// `STARTF_USESTDHANDLES` needs it back).
fn enable_inherit(handle: HANDLE, label: &'static str) -> Result<(), Win32Error> {
    check_bool(
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) },
        "SetHandleInformation",
        Some(label),
    )
}

/// Clear inheritance again, best effort (the child is already created).
fn clear_inherit(handle: HANDLE) {
    unsafe {
        SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
    }
}

/// Create one kill-on-close Job so the child dies with its creator.
fn create_kill_on_close_job() -> Result<OwnedHandle, Win32Error> {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(Win32Error::new("CreateJobObjectW", last_error()));
    }
    let job = OwnedHandle::new(job);
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check_bool(
        unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        },
        "SetInformationJobObject",
        None,
    )?;
    Ok(job)
}

/// Spawn `program args` under `token` with the caller's stdio inherited, inside
/// a kill-on-close Job, and wait for it.
///
/// # Errors
///
/// [`Win32Error`] when the Job, the handle inheritance, or the creation fails —/// in which case no child exists and the caller must report the failure rather
/// than run the command unrestricted.
pub(crate) fn run_inherited(
    token: HANDLE,
    program: &str,
    args: &[String],
    cwd: &Path,
) -> Result<ChildOutcome, Win32Error> {
    let job = create_kill_on_close_job()?;
    let std_in = standard_handle(STD_INPUT_HANDLE, "stdin")?;
    let std_out = standard_handle(STD_OUTPUT_HANDLE, "stdout")?;
    let std_err = standard_handle(STD_ERROR_HANDLE, "stderr")?;
    enable_inherit(std_in, "stdin")?;
    enable_inherit(std_out, "stdout")?;
    enable_inherit(std_err, "stderr")?;
    let outcome = create_and_wait(token, program, args, cwd, std_in, std_out, std_err, &job);
    clear_inherit(std_in);
    clear_inherit(std_out);
    clear_inherit(std_err);
    outcome
}

#[allow(clippy::too_many_arguments)]
fn create_and_wait(
    token: HANDLE,
    program: &str,
    args: &[String],
    cwd: &Path,
    std_in: HANDLE,
    std_out: HANDLE,
    std_err: HANDLE,
    job: &OwnedHandle,
) -> Result<ChildOutcome, Win32Error> {
    let mut command_line: Vec<u16> = build_command_line(program, args)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let wide_cwd = wide(cwd.as_os_str());
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    startup.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    startup.wShowWindow = SW_HIDE;
    startup.hStdInput = std_in;
    startup.hStdOutput = std_out;
    startup.hStdError = std_err;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // The sandbox rewrites its OWN environment (TMP/TEMP) before this call;
    // an explicit block through this API is rejected with
    // ERROR_INVALID_PARAMETER, so `lpEnvironment` stays NULL.
    let created = unsafe {
        CreateProcessAsUserW(
            token,
            std::ptr::null(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            CREATE_SUSPENDED,
            std::ptr::null(),
            wide_cwd.as_ptr(),
            &raw const startup,
            &raw mut process,
        )
    };
    if created == 0 {
        return Err(Win32Error::new("CreateProcessAsUserW", last_error())
            .with_detail(format!("command: {program}, cwd: {}", cwd.display())));
    }
    let process_handle = OwnedHandle::new(process.hProcess);
    let thread_handle = OwnedHandle::new(process.hThread);
    if process.hProcess.is_null() || process.hThread.is_null() {
        if !process.hProcess.is_null() {
            unsafe { TerminateProcess(process.hProcess, 1) };
        }
        return Err(
            Win32Error::new("CreateProcessAsUserW", 0).with_detail(format!(
                "succeeded but returned null process/thread handles (pid {})",
                process.dwProcessId
            )),
        );
    }
    if unsafe { AssignProcessToJobObject(job.raw(), process_handle.raw()) } == 0 {
        let code = last_error();
        unsafe { TerminateProcess(process_handle.raw(), 1) };
        return Err(Win32Error::new("AssignProcessToJobObject", code)
            .with_detail(format!("pid {}", process.dwProcessId)));
    }
    let resumed = unsafe { ResumeThread(thread_handle.raw()) };
    if resumed == 0xFFFF_FFFF {
        return Err(Win32Error::new("ResumeThread", last_error())
            .with_detail(format!("pid {}", process.dwProcessId)));
    }
    drop(thread_handle);
    let waited = unsafe { WaitForSingleObject(process_handle.raw(), INFINITE) };
    if waited != WAIT_OBJECT_0 {
        return Err(Win32Error::new("WaitForSingleObject", last_error())
            .with_detail(format!("pid {}", process.dwProcessId)));
    }
    let mut exit_code: u32 = 0;
    check_bool(
        unsafe { GetExitCodeProcess(process_handle.raw(), &raw mut exit_code) },
        "GetExitCodeProcess",
        Some(&format!("pid {}", process.dwProcessId)),
    )?;
    Ok(ChildOutcome {
        pid: process.dwProcessId,
        exit_code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_quoted_by_command_line_to_argv_rules() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("two words"), "\"two words\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_arg("back\\slash"), "back\\slash");
        // A bare trailing backslash needs no quoting: only backslashes that
        // precede a closing quote are doubled.
        assert_eq!(quote_arg("trailing\\"), "trailing\\");
        assert_eq!(quote_arg("two words\\"), "\"two words\\\\\"");
    }

    #[test]
    fn a_command_line_joins_program_and_arguments() {
        assert_eq!(
            build_command_line("cmd.exe", &["/c".to_owned(), "exit 0".to_owned()]),
            "cmd.exe /c \"exit 0\""
        );
    }

    #[test]
    fn an_absent_program_still_yields_a_command_line() {
        assert_eq!(build_command_line("cmd.exe", &[]), "cmd.exe");
    }
}
