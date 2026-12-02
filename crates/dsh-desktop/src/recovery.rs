//! Native recovery for the first fatal failure in one shell process.
//!
//! Oracle: `apps/desktop/src/fatal-recovery.ts`. The dialog is the shell's only
//! crash surface: it reports the first fatal failure exactly once, offers exit,
//! restart, and (unless the port is already in use) disabling third-party
//! plugins, and names the diagnostic report when one could be written. Later
//! fatal reports are dropped so recovery never stacks dialogs.

use crate::locale::{Messages, ShellLocale, format_message};

/// Upper bound on waiting for the crash report before the dialog opens
/// (`CRASH_REPORT_WAIT_MS`).
pub const CRASH_REPORT_WAIT_MS: u64 = 1_000;

/// The dialog's `detail` budget in UTF-16 code units, within which the native
/// message box stays readable (`DETAIL_BUDGET`).
pub const DETAIL_BUDGET: usize = 1_200;

/// Tail lines of the error kept in the dialog; the report file holds the rest
/// (`DETAIL_TAIL_LINES`).
pub const DETAIL_TAIL_LINES: usize = 8;

/// One failure the shell may report, with the shape `desktopErrorState` reads.
///
/// A `AggregateError` prints its own message and then every contained error's
/// message recursively, one per line; the shell never inspects an error's
/// properties, so this is the whole diagnostic the dialog can show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// A single error: its message.
    Message(String),
    /// An aggregate: its message, then every contained error.
    Aggregate {
        /// The aggregate's own message.
        message: String,
        /// The contained failures.
        errors: Vec<Self>,
    },
}

impl Failure {
    /// One plain failure.
    #[must_use]
    pub fn message(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    /// One aggregate failure.
    #[must_use]
    pub fn aggregate(message: impl Into<String>, errors: Vec<Self>) -> Self {
        Self::Aggregate {
            message: message.into(),
            errors,
        }
    }

    /// The rendered diagnostic, porting `desktopErrorState(...).message`.
    #[must_use]
    pub fn diagnostic(&self) -> String {
        match self {
            Self::Message(message) => message.clone(),
            Self::Aggregate { message, errors } => {
                let mut lines = vec![message.clone()];
                lines.extend(errors.iter().map(Self::diagnostic));
                lines.join("\n")
            }
        }
    }
}

/// Where the diagnostic report write stands.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ReportState {
    /// The write is still running.
    #[default]
    Pending,
    /// The write finished without a usable path.
    Failed,
    /// The report exists at this path.
    Ready(String),
}

/// One button of the native recovery dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryChoice {
    /// Stop the host and exit (`Exit`).
    Exit,
    /// Stop the host and relaunch (`Restart`).
    Restart,
    /// Disable third-party plugins, back up the profile patch, then restart.
    DisableThirdPartyPlugins,
    /// Reveal the written diagnostic report without stopping anything.
    GetDiagnosticReport,
}

/// The dialog the shell renders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryDialog {
    /// `startupFailed`.
    pub title: &'static str,
    /// `fatalSummary`, or the last recovery outcome's heading.
    pub message: String,
    /// The bounded detail text.
    pub detail: String,
    /// Labels in the order the native box lays them out.
    pub buttons: Vec<&'static str>,
    /// `defaultId` (1: restart is pre-selected).
    pub default_id: usize,
    /// `cancelId`.
    pub cancel_id: usize,
    /// Index of "Get diagnostic report" when the report is not known failed.
    pub report_button: Option<usize>,
}

impl RecoveryDialog {
    /// The recovery choice one button index carries.
    #[must_use]
    pub fn choice(&self, index: usize) -> Option<RecoveryChoice> {
        if Some(index) == self.report_button {
            return Some(RecoveryChoice::GetDiagnosticReport);
        }
        match index {
            0 => Some(RecoveryChoice::Exit),
            1 => Some(RecoveryChoice::Restart),
            2 => Some(RecoveryChoice::DisableThirdPartyPlugins),
            _ => None,
        }
    }
}

/// What the shell does after one recovery step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryOutcome {
    /// Render this dialog and wait for a choice.
    ShowDialog(Box<RecoveryDialog>),
    /// Stop the host, then end the process.
    Exit,
    /// Stop the host (and, for [`RecoveryChoice::DisableThirdPartyPlugins`],
    /// disable plugins and back up the profile patch), then relaunch.
    Restart {
        /// Whether the operator asked to disable third-party plugins.
        disable_third_party_plugins: bool,
    },
    /// Stop nothing; reveal the written report and keep the dialog open.
    RevealReport(String),
    /// The first fatal failure was already reported; this one is dropped.
    Duplicate,
}

/// The one-shot fatal recovery state machine.
#[derive(Debug)]
pub struct FatalRecovery {
    messages: &'static Messages,
    reported: bool,
    report: ReportState,
    message: String,
    diagnostic: String,
}

impl FatalRecovery {
    /// Start recovery for one shell language.
    #[must_use]
    pub fn new(locale: ShellLocale) -> Self {
        let messages = locale.messages();
        Self {
            messages,
            reported: false,
            report: ReportState::Pending,
            message: messages.fatal_summary.to_owned(),
            diagnostic: String::new(),
        }
    }

    /// Whether this process already reported a fatal failure.
    #[must_use]
    pub fn active(&self) -> bool {
        self.reported
    }

    /// The current report state.
    #[must_use]
    pub fn report_state(&self) -> &ReportState {
        &self.report
    }

    /// Report the first fatal failure.
    ///
    /// Every later failure returns [`RecoveryOutcome::Duplicate`] so a
    /// re-displayed recovery dialog cannot be replaced by a newer error.
    pub fn report(&mut self, failure: &Failure) -> RecoveryOutcome {
        if self.reported {
            return RecoveryOutcome::Duplicate;
        }
        self.reported = true;
        self.diagnostic = failure.diagnostic();
        RecoveryOutcome::ShowDialog(Box::new(self.dialog()))
    }

    /// The report write settled: `path` names the file, or the write failed.
    pub fn report_settled(&mut self, path: Option<&str>) {
        self.report = match path {
            Some(path) => ReportState::Ready(path.to_owned()),
            None => ReportState::Failed,
        };
    }

    /// The operator chose one button.
    ///
    /// A report request only reveals the file and returns to the dialog; every
    /// other choice asks the shell to stop the host first, so the shell calls
    /// [`Self::recovery_failed`] if that stop fails and
    /// [`Self::revealed`] after a reveal.
    pub fn choose(&mut self, choice: RecoveryChoice) -> RecoveryOutcome {
        match choice {
            RecoveryChoice::GetDiagnosticReport => match &self.report {
                ReportState::Ready(path) => RecoveryOutcome::RevealReport(path.clone()),
                _ => RecoveryOutcome::ShowDialog(Box::new(self.dialog())),
            },
            RecoveryChoice::Exit => RecoveryOutcome::Exit,
            RecoveryChoice::Restart => RecoveryOutcome::Restart {
                disable_third_party_plugins: false,
            },
            RecoveryChoice::DisableThirdPartyPlugins => RecoveryOutcome::Restart {
                disable_third_party_plugins: true,
            },
        }
    }

    /// The report file was revealed (`true`) or the file manager refused.
    pub fn revealed(&mut self, revealed: bool) -> RecoveryOutcome {
        self.message = if revealed {
            self.messages.report_share_hint
        } else {
            self.messages.report_reveal_failed
        }
        .to_owned();
        RecoveryOutcome::ShowDialog(Box::new(self.dialog()))
    }

    /// A recovery operation (stop, plugin cleanup, reveal) failed; the new
    /// failure replaces the detail while the original report stays listed.
    pub fn recovery_failed(&mut self, failure: &Failure) -> RecoveryOutcome {
        self.message = self.messages.recovery_operation_failed.to_owned();
        self.diagnostic = failure.diagnostic();
        RecoveryOutcome::ShowDialog(Box::new(self.dialog()))
    }

    /// Build the dialog for the current state.
    #[must_use]
    pub fn dialog(&self) -> RecoveryDialog {
        let address_in_use = is_address_in_use(&self.diagnostic);
        let buttons = self.button_labels(address_in_use);
        let report_button = (self.report != ReportState::Failed).then_some(buttons.len());
        let mut buttons = buttons;
        if report_button.is_some() {
            buttons.push(self.messages.get_diagnostic_report);
        }
        RecoveryDialog {
            title: self.messages.startup_failed,
            message: self.message.clone(),
            detail: if address_in_use {
                format!(
                    "{}{}",
                    self.messages.startup_address_in_use,
                    self.report_line()
                )
            } else {
                dialog_detail(&self.diagnostic, self.messages, &self.report)
            },
            buttons,
            default_id: 1,
            cancel_id: 0,
            report_button,
        }
    }

    /// `[Exit, Restart]`, plus the plugin-disable recovery only when the port
    /// is not already taken by another DSH instance.
    fn button_labels(&self, address_in_use: bool) -> Vec<&'static str> {
        if address_in_use {
            vec![
                self.messages.exit_application,
                self.messages.restart_application,
            ]
        } else {
            vec![
                self.messages.exit_application,
                self.messages.restart_application,
                self.messages.disable_third_party_plugins,
            ]
        }
    }

    /// `reportLine(...)`: a newline plus the report status.
    fn report_line(&self) -> String {
        let line = match &self.report {
            ReportState::Pending => self.messages.report_pending.to_owned(),
            ReportState::Failed => self.messages.report_unavailable.to_owned(),
            ReportState::Ready(path) => {
                format_message(self.messages.report_written_to, "path", path)
            }
        };
        format!("\n{line}")
    }
}

/// Whether a detail text names the listener conflict
/// (`/\blisten EADDRINUSE\b/u`).
#[must_use]
pub fn is_address_in_use(detail: &str) -> bool {
    const NEEDLE: &str = "listen EADDRINUSE";
    let mut from = 0;
    while let Some(offset) = detail[from..].find(NEEDLE) {
        let start = from + offset;
        let end = start + NEEDLE.len();
        let before = detail[..start].chars().next_back();
        let after = detail[end..].chars().next();
        if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
            return true;
        }
        from = end;
    }
    false
}

/// JavaScript's `\w`: ASCII alphanumerics and underscore, independent of the
/// surrounding Unicode.
fn is_word(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// `dialogDetail(...)`: the error tail, the report status, and the reinstall
/// advice, all inside [`DETAIL_BUDGET`].
#[must_use]
pub fn dialog_detail(error: &str, messages: &Messages, report: &ReportState) -> String {
    let advice = format!("\n\n{}", messages.startup_reinstall_advice);
    let report_line = {
        let line = match report {
            ReportState::Pending => messages.report_pending.to_owned(),
            ReportState::Failed => messages.report_unavailable.to_owned(),
            ReportState::Ready(path) => format_message(messages.report_written_to, "path", path),
        };
        format!("\n{line}")
    };
    let lines = split_lines(error);
    let tail = lines
        .iter()
        .skip(lines.len().saturating_sub(DETAIL_TAIL_LINES))
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let reserved =
        utf16_len(&advice) + utf16_len(&report_line) + utf16_len(messages.diagnostic_truncated) + 1;
    let budget = DETAIL_BUDGET.saturating_sub(reserved);
    let shortened = utf16_tail(&tail, budget);
    let body = if shortened == error {
        error.to_owned()
    } else {
        format!("{}\n{shortened}", messages.diagnostic_truncated)
    };
    format!("{body}{report_line}{advice}")
}

/// Split on `/\r\n|[\n\r\u2028\u2029]/u`.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        let mut characters = rest.chars();
        let Some(character) = characters.next() else {
            break;
        };
        if character == '\r' && rest[1..].starts_with('\n') {
            lines.push(&text[start..index]);
            index += 2;
            start = index;
            continue;
        }
        if matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
            lines.push(&text[start..index]);
            index += character.len_utf8();
            start = index;
            continue;
        }
        index += character.len_utf8();
    }
    lines.push(&text[start..]);
    lines
}

/// Length in UTF-16 code units, the unit `String.prototype.length` and the
/// dialog budget use.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The last `budget` UTF-16 code units of `text`, dropping a leading low
/// surrogate so the result is always well formed
/// (`.slice(-budget).replace(/^[\uDC00-\uDFFF]/u, '')`).
fn utf16_tail(text: &str, budget: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if budget == 0 {
        return String::new();
    }
    let mut start = units.len().saturating_sub(budget);
    while start < units.len() && (0xDC00..=0xDFFF).contains(&units[start]) {
        start += 1;
    }
    String::from_utf16_lossy(&units[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::{EN, ZH_CN};

    const REPORT_PATH: &str = "C:\\Users\\someone\\AppData\\Roaming\\DeepSeek Harness\\logs\\crash-2026-09-22T10-30-00-000Z-host.log";

    #[test]
    fn offers_exit_and_restart_for_a_listener_conflict() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        // The report write settles before the dialog is built; this fixture's
        // write fails, so no report button is offered.
        recovery.report_settled(None);
        let failure = Failure::aggregate(
            "required startup failure",
            vec![Failure::message(
                "webserver (@deepseek-ai/dsh-host-webserver): Error: listen EADDRINUSE: address already in use 127.0.0.1:19387",
            )],
        );
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&failure) else {
            panic!("the first report shows the dialog");
        };
        assert_eq!(
            dialog.buttons,
            vec![EN.exit_application, EN.restart_application]
        );
        assert_eq!(dialog.title, "DeepSeek Harness is unavailable");
        assert_eq!(
            dialog.message,
            "The application could not start or stopped unexpectedly."
        );
        assert!(dialog.detail.starts_with(EN.startup_address_in_use));
        assert_eq!(
            dialog.detail,
            format!("{}\n{}", EN.startup_address_in_use, EN.report_unavailable)
        );
        assert_eq!(dialog.report_button, None);
        assert_eq!(dialog.default_id, 1);
        assert_eq!(dialog.cancel_id, 0);
    }

    #[test]
    fn offers_the_report_button_for_a_listener_conflict_when_the_report_was_written() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        recovery.report_settled(Some(REPORT_PATH));
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&Failure::message(
            "listen EADDRINUSE: address already in use 127.0.0.1:19387",
        )) else {
            panic!("the first report shows the dialog");
        };
        assert_eq!(dialog.buttons.len(), 3);
        assert_eq!(dialog.report_button, Some(2));
        assert_eq!(
            dialog.detail,
            format!(
                "{}\n{}",
                EN.startup_address_in_use,
                format_message(EN.report_written_to, "path", REPORT_PATH)
            )
        );
    }

    #[test]
    fn offers_the_full_recovery_set_for_other_failures() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&Failure::aggregate(
            "Desktop Host failed",
            vec![Failure::message("Plugin initialization failed")],
        )) else {
            panic!("the first report shows the dialog");
        };
        assert_eq!(
            dialog.buttons,
            vec![
                EN.exit_application,
                EN.restart_application,
                EN.disable_third_party_plugins,
                EN.get_diagnostic_report,
            ]
        );
        assert_eq!(
            dialog.detail,
            format!(
                "Desktop Host failed\nPlugin initialization failed\n{}\n\n{}",
                EN.report_pending, EN.startup_reinstall_advice
            )
        );
        assert_eq!(dialog.choice(0), Some(RecoveryChoice::Exit));
        assert_eq!(dialog.choice(1), Some(RecoveryChoice::Restart));
        assert_eq!(
            dialog.choice(2),
            Some(RecoveryChoice::DisableThirdPartyPlugins)
        );
        assert_eq!(dialog.choice(3), Some(RecoveryChoice::GetDiagnosticReport));
        assert_eq!(dialog.choice(4), None);
    }

    #[test]
    fn names_the_report_when_it_was_written() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        let failure = Failure::message("Desktop Host failed\nPlugin initialization failed");
        recovery.report_settled(Some(REPORT_PATH));
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&failure) else {
            panic!("the first report shows the dialog");
        };
        assert_eq!(
            dialog.detail,
            format!(
                "Desktop Host failed\nPlugin initialization failed\n{}\n\n{}",
                format_message(EN.report_written_to, "path", REPORT_PATH),
                EN.startup_reinstall_advice
            )
        );
        assert_eq!(dialog.report_button, Some(3));
        assert!(!dialog.detail.contains(EN.diagnostic_truncated));
    }

    #[test]
    fn drops_the_report_button_after_a_failed_write() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        recovery.report_settled(None);
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&Failure::message("fatal"))
        else {
            panic!("the first report shows the dialog");
        };
        assert_eq!(dialog.buttons.len(), 3);
        assert_eq!(dialog.report_button, None);
        assert_eq!(
            dialog.detail,
            format!(
                "fatal\n{}\n\n{}",
                EN.report_unavailable, EN.startup_reinstall_advice
            )
        );
        assert_eq!(
            dialog.choice(2),
            Some(RecoveryChoice::DisableThirdPartyPlugins)
        );
    }

    #[test]
    fn reports_the_first_failure_once_and_keeps_the_original_detail() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        let RecoveryOutcome::ShowDialog(first) =
            recovery.report(&Failure::message("first failure"))
        else {
            panic!("the first report shows the dialog");
        };
        assert!(first.detail.contains("first failure"));
        assert!(recovery.active());
        assert_eq!(
            recovery.report(&Failure::message("second failure")),
            RecoveryOutcome::Duplicate
        );
        let RecoveryOutcome::ShowDialog(again) = recovery.revealed(true) else {
            panic!("the dialog stays open");
        };
        assert!(again.detail.contains("first failure"));
        assert_eq!(again.message, EN.report_share_hint);
        assert_eq!(
            recovery.report(&Failure::message("third failure")),
            RecoveryOutcome::Duplicate
        );
    }

    #[test]
    fn maps_each_choice_to_its_recovery_action() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        recovery.report(&Failure::message("fatal"));
        assert_eq!(recovery.choose(RecoveryChoice::Exit), RecoveryOutcome::Exit);
        assert_eq!(
            recovery.choose(RecoveryChoice::Restart),
            RecoveryOutcome::Restart {
                disable_third_party_plugins: false
            }
        );
        assert_eq!(
            recovery.choose(RecoveryChoice::DisableThirdPartyPlugins),
            RecoveryOutcome::Restart {
                disable_third_party_plugins: true
            }
        );
        assert_eq!(
            recovery.choose(RecoveryChoice::GetDiagnosticReport),
            RecoveryOutcome::ShowDialog(Box::new(recovery.dialog()))
        );
        recovery.report_settled(Some(REPORT_PATH));
        assert_eq!(
            recovery.choose(RecoveryChoice::GetDiagnosticReport),
            RecoveryOutcome::RevealReport(REPORT_PATH.to_owned())
        );
    }

    #[test]
    fn keeps_the_original_failure_when_a_recovery_operation_fails() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        recovery.report_settled(Some(REPORT_PATH));
        recovery.report(&Failure::message("original startup failure"));
        let RecoveryOutcome::ShowDialog(dialog) =
            recovery.recovery_failed(&Failure::message("profile is read-only"))
        else {
            panic!("the dialog is shown again");
        };
        assert_eq!(dialog.message, EN.recovery_operation_failed);
        assert!(dialog.detail.contains("profile is read-only"));
        assert!(dialog.detail.contains(REPORT_PATH));
    }

    #[test]
    fn switches_the_heading_after_a_reveal_attempt() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        recovery.report(&Failure::message("fatal"));
        let RecoveryOutcome::ShowDialog(failed) = recovery.revealed(false) else {
            panic!("the dialog is shown again");
        };
        assert_eq!(failed.message, EN.report_reveal_failed);
        let RecoveryOutcome::ShowDialog(opened) = recovery.revealed(true) else {
            panic!("the dialog is shown again");
        };
        assert_eq!(opened.message, EN.report_share_hint);
    }

    #[test]
    fn bounds_a_long_diagnostic_inside_the_detail_budget() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        let long = format!("{}\nfinal backend failure", "😀".repeat(32_768));
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&Failure::message(long)) else {
            panic!("the first report shows the dialog");
        };
        assert!(
            utf16_len(&dialog.detail) <= DETAIL_BUDGET,
            "{}",
            utf16_len(&dialog.detail)
        );
        assert!(dialog.detail.split('\n').count() <= 12);
        assert!(dialog.detail.contains(EN.diagnostic_truncated));
        assert!(dialog.detail.contains(EN.startup_reinstall_advice));
        assert!(dialog.detail.contains("final backend failure"));
        assert!(dialog.detail.is_char_boundary(dialog.detail.len()));
    }

    #[test]
    fn renders_the_recording_of_a_recovery_dialog_with_the_report() {
        let mut recovery = FatalRecovery::new(ShellLocale::En);
        recovery.report_settled(Some(REPORT_PATH));
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&Failure::aggregate(
            "Desktop Host failed",
            vec![Failure::message("Plugin initialization failed")],
        )) else {
            panic!("the first report shows the dialog");
        };
        let recorded = format!(
            "{}\n{}\n{}\n{}\n",
            dialog.title,
            dialog.message,
            dialog.detail,
            dialog.buttons.join("\n")
        );
        assert_eq!(
            recorded,
            format!(
                "DeepSeek Harness is unavailable\nThe application could not start or stopped unexpectedly.\nDesktop Host failed\nPlugin initialization failed\n{}\n\n{}\nExit\nRestart\n{}\n{}\n",
                format_message(EN.report_written_to, "path", REPORT_PATH),
                EN.startup_reinstall_advice,
                EN.disable_third_party_plugins,
                EN.get_diagnostic_report,
            )
        );
    }

    #[test]
    fn renders_the_chinese_dialog() {
        let mut recovery = FatalRecovery::new(ShellLocale::ZhCn);
        let RecoveryOutcome::ShowDialog(dialog) = recovery.report(&Failure::message("fatal"))
        else {
            panic!("the first report shows the dialog");
        };
        assert_eq!(dialog.title, ZH_CN.startup_failed);
        assert_eq!(dialog.buttons[0], ZH_CN.exit_application);
        assert!(dialog.detail.starts_with("fatal\n"));
        assert!(dialog.detail.contains(ZH_CN.report_pending));
        assert!(dialog.detail.ends_with(ZH_CN.startup_reinstall_advice));
    }

    #[test]
    fn detects_the_listener_conflict_only_as_a_whole_word() {
        assert!(is_address_in_use(
            "listen EADDRINUSE: address already in use"
        ));
        assert!(is_address_in_use(
            "webserver: Error: listen EADDRINUSE: address already in use 127.0.0.1:19387"
        ));
        assert!(!is_address_in_use("listen EADDRINUSE_extra"));
        assert!(!is_address_in_use("notlisten EADDRINUSE"));
        assert!(!is_address_in_use("EADDRINUSE"));
        assert!(!is_address_in_use(""));
    }

    #[test]
    fn splits_on_every_javascript_line_break() {
        assert_eq!(
            split_lines("a\r\nb\nc\rd\u{2028}e"),
            vec!["a", "b", "c", "d", "e"]
        );
        assert_eq!(split_lines("only"), vec!["only"]);
        assert_eq!(split_lines(""), vec![""]);
    }

    #[test]
    fn keeps_the_tail_well_formed() {
        assert_eq!(utf16_tail("😀ab", 2), "ab");
        assert_eq!(utf16_tail("😀ab", 4), "😀ab");
        // A cut inside the surrogate pair drops the orphaned low surrogate.
        assert_eq!(utf16_tail("😀ab", 3), "ab");
        assert_eq!(utf16_tail("a😀", 1), "");
        assert_eq!(utf16_len("😀"), 2);
    }
}
