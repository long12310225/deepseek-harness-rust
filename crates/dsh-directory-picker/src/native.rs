//! The native single-directory chooser.
//!
//! Ports `packages/host/directory-picker-native/src/native-picker.ts`: Zenity
//! with a KDialog fallback on Linux, the JXA `NSOpenPanel` source on macOS, and
//! Windows PowerShell's WinForms folder chooser for the host path. The desktop
//! shell renders the same chooser through the Tauri dialog plugin (the
//! in-process `IFileOpenDialog` binding) with the window as its parent.

use std::io;
use std::process::Command;

use crate::NativeChooser;

/// The prompt every native chooser shows (`DIALOG_TITLE`).
pub const DIALOG_TITLE: &str = "Select Workspace Directory";

/// Linux refusal when neither Zenity nor KDialog is installed.
pub const MISSING_CHOOSER: &str =
    "no supported native directory picker found (install zenity or kdialog)";

/// Windows refusal when Windows PowerShell is unavailable.
pub const MISSING_WINDOWS_CHOOSER: &str =
    "no supported native directory picker found (Windows PowerShell is unavailable)";

/// The Windows PowerShell folder source.
///
/// `FolderBrowserDialog` must run on an STA thread, which `-STA` guarantees;
/// the hidden console keeps the dialog as the only visible window. A cancel
/// exits 1, which the common picker mapping treats as "no directory".
pub const WINDOWS_PANEL: &str = r#"Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Select Workspace Directory'
$dialog.ShowNewFolderButton = $true
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.Write($dialog.SelectedPath)
} else {
  exit 1
}"#;

/// The macOS panel source the native chooser runs (`MAC_PANEL`).
///
/// It installs the standard Edit menu before opening `NSOpenPanel`, because a
/// native panel resolves the main menu's key equivalents instead of handling
/// them in its focused field; a cancel prints an empty line.
pub const MAC_PANEL: &str = r#"
ObjC.import('AppKit');
function run(argv) {
  var app = $.NSApplication.sharedApplication;
  app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
  var mainMenu = $.NSMenu.alloc.init;
  mainMenu.addItem($.NSMenuItem.alloc.init);
  var editMenu = $.NSMenu.alloc.initWithTitle('Edit');
  var editItem = $.NSMenuItem.alloc.init;
  editItem.submenu = editMenu;
  mainMenu.addItem(editItem);
  editMenu.addItemWithTitleActionKeyEquivalent('Undo', 'undo:', 'z');
  editMenu.addItemWithTitleActionKeyEquivalent('Redo', 'redo:', 'Z');
  editMenu.addItemWithTitleActionKeyEquivalent('Cut', 'cut:', 'x');
  editMenu.addItemWithTitleActionKeyEquivalent('Copy', 'copy:', 'c');
  editMenu.addItemWithTitleActionKeyEquivalent('Paste', 'paste:', 'v');
  editMenu.addItemWithTitleActionKeyEquivalent('Select All', 'selectAll:', 'a');
  app.mainMenu = mainMenu;
  var panel = $.NSOpenPanel.openPanel;
  panel.canChooseFiles = false;
  panel.canChooseDirectories = true;
  panel.canCreateDirectories = true;
  panel.allowsMultipleSelection = false;
  panel.message = argv[0];
  $.NSOperationQueue.mainQueue.addOperationWithBlock(function() {
    app.activateIgnoringOtherApps(true);
  });
  if (panel.runModal !== $.NSModalResponseOK) return '';
  var urls = panel.URLs;
  if (urls.count < 1) return '';
  return ObjC.unwrap(urls.objectAtIndex(0).path);
}"#;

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
                MAC_PANEL.to_owned(),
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
        "win32" => Ok(vec![PickerCommand {
            program: "powershell.exe",
            arguments: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-STA".to_owned(),
                "-WindowStyle".to_owned(),
                "Hidden".to_owned(),
                "-Command".to_owned(),
                WINDOWS_PANEL.to_owned(),
            ],
        }]),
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
/// every Linux tier is missing the documented Linux refusal is reported.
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
        return Err(MISSING_WINDOWS_CHOOSER.to_owned());
    }
    Err(missing.unwrap_or_else(|| MISSING_CHOOSER.to_owned()))
}

/// Runs the platform chooser commands the shell plans.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, program: &str, arguments: &[String]) -> io::Result<CommandOutput> {
        let output = Command::new(program)
            .args(arguments)
            .stdin(std::process::Stdio::null())
            .output()?;
        Ok(CommandOutput {
            code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        })
    }
}

/// The production native chooser over the host platform.
#[derive(Clone, Debug)]
pub struct NativePicker {
    platform: String,
}

impl NativePicker {
    /// Build the chooser for one platform name (`process.platform` spelling).
    #[must_use]
    pub fn new(platform: impl Into<String>) -> Self {
        Self {
            platform: platform.into(),
        }
    }

    /// The platform this chooser serves.
    #[must_use]
    pub fn platform(&self) -> &str {
        &self.platform
    }
}

impl NativeChooser for NativePicker {
    fn pick(&self) -> Result<Picked, String> {
        pick(&self.platform, &SystemRunner)
    }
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
        assert_eq!(darwin[0].arguments[3], MAC_PANEL);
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

        let windows = plan("win32").expect("Windows chooser");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].program, "powershell.exe");
        assert!(windows[0].arguments.contains(&"-STA".to_owned()));
        assert!(windows[0].arguments.contains(&"-Command".to_owned()));
        assert!(windows[0].arguments.iter().any(|arg| arg == WINDOWS_PANEL));
        assert!(WINDOWS_PANEL.contains("FolderBrowserDialog"));
        assert!(WINDOWS_PANEL.contains("Select Workspace Directory"));
    }

    #[test]
    fn refuses_platforms_it_cannot_present_a_chooser_on() {
        assert_eq!(
            plan("freebsd").unwrap_err(),
            "native directory picker is unsupported on freebsd"
        );
    }

    #[test]
    fn windows_reports_a_missing_powershell() {
        let runner = ScriptedRunner::new(vec![Err(io::Error::new(
            io::ErrorKind::NotFound,
            "powershell.exe",
        ))]);
        assert_eq!(pick("win32", &runner).unwrap_err(), MISSING_WINDOWS_CHOOSER);
        assert_eq!(runner.calls()[0].0, "powershell.exe");
    }

    #[test]
    fn windows_maps_the_panel_output_and_cancel() {
        let runner = ScriptedRunner::new(vec![output(0, "C:\\Work Space\r\n")]);
        assert_eq!(
            pick("win32", &runner),
            Ok(Some("C:\\Work Space".to_owned()))
        );
        let cancel = ScriptedRunner::new(vec![output(1, "")]);
        assert_eq!(pick("win32", &cancel), Ok(None));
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
    }

    #[test]
    fn linux_falls_through_to_kdialog_when_zenity_is_missing() {
        let runner = ScriptedRunner::new(vec![
            Err(io::Error::new(io::ErrorKind::NotFound, "zenity")),
            output(0, "/picked\n"),
        ]);
        assert_eq!(pick("linux", &runner), Ok(Some("/picked".to_owned())));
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
    fn every_linux_tier_missing_reports_the_documented_refusal() {
        let runner = ScriptedRunner::new(vec![
            Err(io::Error::new(io::ErrorKind::NotFound, "zenity")),
            Err(io::Error::new(io::ErrorKind::NotFound, "kdialog")),
        ]);
        assert_eq!(pick("linux", &runner).unwrap_err(), MISSING_CHOOSER);
    }

    #[test]
    fn a_non_cancel_failure_propagates() {
        let runner = ScriptedRunner::new(vec![Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "denied",
        ))]);
        assert!(pick("linux", &runner).unwrap_err().contains("denied"));
    }
}
