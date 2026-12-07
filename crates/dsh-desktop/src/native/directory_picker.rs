//! The native single-directory chooser and the window-owned pick request.
//!
//! Oracle:
//!
//! * `apps/desktop/src/directory-picker.ts` — the IPC handler. Only the current
//!   application window may open the dialog; concurrent requests share one
//!   dialog; the window is restored, shown, and focused first; the options are
//!   `['openDirectory', 'createDirectory']`; a cancelled or destroyed window
//!   answers `null`.
//! * `apps/desktop/src/preload-app.ts` — the client-visible
//!   `__DSH_DIRECTORY_PICKER__.pick()` global.
//! * `packages/host/directory-picker-native/src/native-picker.ts` — the OS
//!   chooser the Host's `directoryPicker/pick` Remote drives, including the
//!   dialog title and the missing-chooser refusal.

use std::io;

use crate::native::refusals;

/// The prompt every native chooser shows (`DIALOG_TITLE`).
pub const DIALOG_TITLE: &str = "Select Workspace Directory";

/// Linux refusal when neither Zenity nor KDialog is installed.
pub const MISSING_CHOOSER: &str =
    "no supported native directory picker found (install zenity or kdialog)";

/// The refusal for a platform no chooser binding covers.
#[must_use]
pub fn unsupported_platform(platform: &str) -> String {
    format!("native directory picker is unsupported on {platform}")
}

/// One native command a chooser tier runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerCommand {
    /// Executable name.
    pub program: &'static str,
    /// Arguments, in order.
    pub arguments: Vec<String>,
}

/// The chooser tiers one platform runs, best first.
///
/// # Errors
///
/// The refusal text for a platform with no chooser binding.
pub fn plan(platform: &str) -> Result<Vec<PickerCommand>, String> {
    match platform {
        "darwin" => Ok(vec![PickerCommand {
            program: "osascript",
            arguments: vec![
                "-l".to_owned(),
                "JavaScript".to_owned(),
                "-e".to_owned(),
                // The panel source is long; the port carries it verbatim in the
                // Tauri command rather than in this decision table.
                "$MAC_PANEL".to_owned(),
                DIALOG_TITLE.to_owned(),
            ],
        }]),
        "linux" => Ok(vec![
            PickerCommand {
                program: "zenity",
                arguments: vec![
                    "--file-selection".to_owned(),
                    "--directory".to_owned(),
                    format!("--title={DIALOG_TITLE}"),
                ],
            },
            PickerCommand {
                program: "kdialog",
                arguments: vec![
                    "--getexistingdirectory".to_owned(),
                    ".".to_owned(),
                    "--title".to_owned(),
                    DIALOG_TITLE.to_owned(),
                ],
            },
        ]),
        "win32" => dsh_directory_picker::native::plan("win32").map(|tiers| {
            tiers
                .into_iter()
                .map(|tier| PickerCommand {
                    program: tier.program,
                    arguments: tier.arguments,
                })
                .collect()
        }),
        other => Err(unsupported_platform(other)),
    }
}

/// One command's captured result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    /// Exit code the chooser reported.
    pub code: i32,
    /// Captured standard output.
    pub stdout: String,
}

/// Runs one native command; tests replace it with a scripted runner.
pub trait CommandRunner {
    /// Run `program` with `arguments` and capture its standard output.
    ///
    /// # Errors
    ///
    /// The spawn failure, including `NotFound` when the program is missing.
    fn run(&self, program: &str, arguments: &[String]) -> io::Result<CommandOutput>;
}

/// The chosen directory, or `null` when the operator cancelled.
pub type Picked = Option<String>;

/// `outputPath`: strip trailing line breaks; an empty result is a cancel.
#[must_use]
pub fn output_path(stdout: &str) -> Picked {
    let path = stdout.trim_end_matches(['\r', '\n']);
    if path.is_empty() {
        None
    } else {
        Some(path.to_owned())
    }
}

/// Run the chooser tiers for one platform.
///
/// A tier that reports exit code 1 is a cancel; a tier that is missing
/// (`NotFound`) falls through to the next tier; anything else propagates. When
/// every Linux tier is missing the documented Linux refusal is reported; a
/// platform with a single tier reports that tier's own spawn failure, exactly
/// like the oracle.
///
/// # Errors
///
/// The platform refusal or the runner failure.
pub fn pick(platform: &str, runner: &dyn CommandRunner) -> Result<Picked, String> {
    let tiers = plan(platform)?;
    let mut missing: Option<String> = None;
    for tier in &tiers {
        match runner.run(tier.program, &tier.arguments) {
            Ok(output) => {
                return Ok(if output.code == 1 {
                    None
                } else {
                    output_path(&output.stdout)
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing = Some(error.to_string());
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    if platform == "linux" {
        return Err(MISSING_CHOOSER.to_owned());
    }
    if platform == "win32" {
        return Err(dsh_directory_picker::native::MISSING_WINDOWS_CHOOSER.to_owned());
    }
    Err(missing.unwrap_or_else(|| MISSING_CHOOSER.to_owned()))
}

/// One window's pending pick; a second request while one is open joins it
/// instead of stacking dialogs.
#[derive(Debug, Default)]
pub struct PickGate {
    busy: bool,
}

impl PickGate {
    /// Start one pick, or join the open one.
    ///
    /// Returns true when this request must open the dialog; false when it must
    /// wait for the result of the dialog already open.
    pub fn begin(&mut self) -> bool {
        if self.busy {
            return false;
        }
        self.busy = true;
        true
    }

    /// Settle the open pick.
    pub fn finish(&mut self) {
        self.busy = false;
    }

    /// Whether a pick is open.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.busy
    }
}

/// The refusal a picker request from an unowned window answers.
#[must_use]
pub fn reject_unowned() -> String {
    refusals::UNOWNED_PICKER.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[derive(Default)]
    struct ScriptedRunner {
        responses: Mutex<VecDeque<io::Result<CommandOutput>>>,
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl ScriptedRunner {
        fn new(responses: Vec<io::Result<CommandOutput>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl CommandRunner for ScriptedRunner {
        fn run(&self, program: &str, arguments: &[String]) -> io::Result<CommandOutput> {
            self.calls
                .lock()
                .unwrap()
                .push((program.to_owned(), arguments.to_vec()));
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(io::Error::new(io::ErrorKind::NotFound, program.to_owned())))
        }
    }

    fn output(code: i32, stdout: &str) -> io::Result<CommandOutput> {
        Ok(CommandOutput {
            code,
            stdout: stdout.to_owned(),
        })
    }

    #[test]
    fn plans_the_documented_chooser_per_platform() {
        let darwin = plan("darwin").expect("macOS chooser");
        assert_eq!(darwin[0].program, "osascript");
        assert_eq!(darwin[0].arguments[0], "-l");
        assert_eq!(darwin[0].arguments[1], "JavaScript");
        assert_eq!(darwin[0].arguments.last().unwrap(), DIALOG_TITLE);

        let linux = plan("linux").expect("Linux chooser");
        assert_eq!(linux[0].program, "zenity");
        assert_eq!(
            linux[0].arguments,
            vec![
                "--file-selection",
                "--directory",
                "--title=Select Workspace Directory"
            ]
        );
        assert_eq!(linux[1].program, "kdialog");
        assert_eq!(
            linux[1].arguments,
            vec![
                "--getexistingdirectory",
                ".",
                "--title",
                "Select Workspace Directory"
            ]
        );
    }

    #[test]
    fn plans_the_windows_chooser_from_the_shared_binding() {
        let windows = plan("win32").expect("Windows chooser");
        assert_eq!(windows[0].program, "powershell.exe");
        assert!(windows[0].arguments.contains(&"-STA".to_owned()));
        assert!(
            windows[0]
                .arguments
                .iter()
                .any(|argument| argument.contains("FolderBrowserDialog"))
        );
    }

    #[test]
    fn refuses_platforms_it_cannot_present_a_chooser_on() {
        assert_eq!(
            plan("freebsd").unwrap_err(),
            "native directory picker is unsupported on freebsd"
        );
    }

    #[test]
    fn an_empty_choice_is_a_cancel() {
        assert_eq!(output_path(""), None);
        assert_eq!(output_path("\r\n"), None);
        assert_eq!(output_path("/workspace\n"), Some("/workspace".to_owned()));
        assert_eq!(
            output_path("C:\\Work Space\r\n"),
            Some("C:\\Work Space".to_owned())
        );
        assert_eq!(
            output_path("/has\nnewline\n"),
            Some("/has\nnewline".to_owned())
        );
    }

    #[test]
    fn linux_falls_through_to_kdialog_when_zenity_is_missing() {
        let runner = ScriptedRunner::new(vec![
            Err(io::Error::new(io::ErrorKind::NotFound, "zenity")),
            output(0, "/picked\n"),
        ]);
        let picked = pick("linux", &runner).expect("second tier answers");
        assert_eq!(picked, Some("/picked".to_owned()));
        let calls = runner.calls();
        assert_eq!(calls[0].0, "zenity");
        assert_eq!(calls[1].0, "kdialog");
    }

    #[test]
    fn a_cancelled_tier_answers_no_directory() {
        let runner = ScriptedRunner::new(vec![output(1, "")]);
        assert_eq!(pick("linux", &runner), Ok(None));
        assert_eq!(runner.calls().len(), 1);
    }

    #[test]
    fn reports_the_missing_chooser_when_every_tier_is_absent() {
        let runner = ScriptedRunner::new(vec![
            Err(io::Error::new(io::ErrorKind::NotFound, "zenity")),
            Err(io::Error::new(io::ErrorKind::NotFound, "kdialog")),
        ]);
        assert_eq!(
            pick("linux", &runner).unwrap_err(),
            "no supported native directory picker found (install zenity or kdialog)"
        );
    }

    #[test]
    fn one_window_opens_one_dialog_at_a_time() {
        let mut gate = PickGate::default();
        assert!(gate.begin(), "the first request opens the dialog");
        assert!(gate.is_busy());
        assert!(!gate.begin(), "a second request joins the open dialog");
        gate.finish();
        assert!(!gate.is_busy());
        assert!(gate.begin(), "the next request opens a fresh dialog");
    }

    #[test]
    fn unowned_windows_get_the_documented_refusal() {
        assert_eq!(
            reject_unowned(),
            "dsh desktop: rejected directory picker from an unowned renderer"
        );
    }
}
