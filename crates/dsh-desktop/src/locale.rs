//! Shell-owned copy the desktop dialogs and menus render.
//!
//! Oracle: `apps/desktop/src/locale.ts`. Only the keys this port renders are
//! carried, with the oracle's English and Simplified Chinese values verbatim;
//! the remaining shipped languages stay with the locale unit that owns them.

/// One complete set of shell messages.
#[derive(Clone, Copy, Debug)]
pub struct Messages {
    /// `aboutProduct`
    pub about_product: &'static str,
    /// `aboutMenu`
    pub about_menu: &'static str,
    /// `application`
    pub application: &'static str,
    /// `settingsMenu`
    pub settings_menu: &'static str,
    /// `checkUpdatesMenu`
    pub check_updates: &'static str,
    /// `openApplication`
    pub open_application: &'static str,
    /// `quitApplication`
    pub quit_application: &'static str,
    /// `fileMenu`
    pub file_menu: &'static str,
    /// `undo`
    pub undo: &'static str,
    /// `redo`
    pub redo: &'static str,
    /// `cut`
    pub cut: &'static str,
    /// `copy`
    pub copy: &'static str,
    /// `paste`
    pub paste: &'static str,
    /// `delete`
    pub delete: &'static str,
    /// `selectAll`
    pub select_all: &'static str,
    /// `quit`
    pub quit: &'static str,
    /// `cancel`
    pub cancel: &'static str,
    /// `exitApplication`
    pub exit_application: &'static str,
    /// `restartApplication`
    pub restart_application: &'static str,
    /// `disableThirdPartyPlugins`
    pub disable_third_party_plugins: &'static str,
    /// `quitTitle`
    pub quit_title: &'static str,
    /// `quitActiveTasks`
    pub quit_active_tasks: &'static str,
    /// `quitScheduledTasks`
    pub quit_scheduled_tasks: &'static str,
    /// `quitActiveAndScheduledTasks`
    pub quit_active_and_scheduled_tasks: &'static str,
    /// `backgroundNoticeBody`
    pub background_notice_body: &'static str,
    /// `backgroundNoticeConfirm`
    pub background_notice_confirm: &'static str,
    /// `startupFailed`
    pub startup_failed: &'static str,
    /// `fatalSummary`
    pub fatal_summary: &'static str,
    /// `startupAddressInUse`
    pub startup_address_in_use: &'static str,
    /// `diagnosticTruncated`
    pub diagnostic_truncated: &'static str,
    /// `reportWrittenTo` (carries `{path}`)
    pub report_written_to: &'static str,
    /// `getDiagnosticReport`
    pub get_diagnostic_report: &'static str,
    /// `reportPending`
    pub report_pending: &'static str,
    /// `reportUnavailable`
    pub report_unavailable: &'static str,
    /// `reportShareHint`
    pub report_share_hint: &'static str,
    /// `reportRevealFailed`
    pub report_reveal_failed: &'static str,
    /// `startupReinstallAdvice`
    pub startup_reinstall_advice: &'static str,
    /// `recoveryOperationFailed`
    pub recovery_operation_failed: &'static str,
    /// `mandatoryReady`
    pub mandatory_ready: &'static str,
    /// `mandatoryNotification`
    pub mandatory_notification: &'static str,
    /// `unknownError`
    pub unknown_error: &'static str,
}

/// English shell copy (`resolveDesktopLocale('en')`).
pub const EN: Messages = Messages {
    about_product: "DeepSeek Harness",
    about_menu: "About DeepSeek Harness",
    application: "Application",
    settings_menu: "Settings…",
    check_updates: "Check for Updates…",
    open_application: "Open DeepSeek Harness",
    quit_application: "Quit DeepSeek Harness",
    file_menu: "File",
    undo: "Undo",
    redo: "Redo",
    cut: "Cut",
    copy: "Copy",
    paste: "Paste",
    delete: "Delete",
    select_all: "Select All",
    quit: "Quit",
    cancel: "Cancel",
    exit_application: "Exit",
    restart_application: "Restart",
    disable_third_party_plugins: "Disable third-party plugins, back up profile patch, and restart",
    quit_title: "Quit DeepSeek Harness?",
    quit_active_tasks: "Running tasks will be interrupted.",
    quit_scheduled_tasks: "Scheduled tasks will not run while the app is closed.",
    quit_active_and_scheduled_tasks: "Running tasks will be interrupted, and scheduled tasks will not run while the app is closed.",
    background_notice_body: "Running tasks will continue. You can reopen the window from the system tray.",
    background_notice_confirm: "Confirm",
    startup_failed: "DeepSeek Harness is unavailable",
    fatal_summary: "The application could not start or stopped unexpectedly.",
    startup_address_in_use: "Another DSH instance (such as dsh web or the desktop app) is running. They cannot start at the same time. Quit the other running DSH instance, then restart.",
    diagnostic_truncated: "… Error details shortened.",
    report_written_to: "Diagnostic report: {path}",
    get_diagnostic_report: "Get diagnostic report",
    report_pending: "The diagnostic report is still being saved. Choose Get diagnostic report to check again.",
    report_unavailable: "The diagnostic report could not be saved. You can provide a screenshot of this dialog when requesting support.",
    report_share_hint: "The report location has been opened. Attach the selected file to your support ticket.",
    report_reveal_failed: "The report location could not be opened. Use the path below to find the file.",
    startup_reinstall_advice: "If application files are missing or damaged, close the application and reinstall it. Your tasks are stored separately.",
    recovery_operation_failed: "The recovery operation failed",
    mandatory_ready: "Update ready",
    mandatory_notification: "Return to the application to confirm installation and restart.",
    unknown_error: "Unknown error",
};

/// Simplified Chinese shell copy (`resolveDesktopLocale('zh-CN')`).
pub const ZH_CN: Messages = Messages {
    about_product: "DeepSeek Harness",
    about_menu: "关于 DeepSeek Harness",
    application: "应用",
    settings_menu: "设置…",
    check_updates: "检查更新…",
    open_application: "打开 DeepSeek Harness",
    quit_application: "退出 DeepSeek Harness",
    file_menu: "文件",
    undo: "撤销",
    redo: "重做",
    cut: "剪切",
    copy: "复制",
    paste: "粘贴",
    delete: "删除",
    select_all: "全选",
    quit: "退出",
    cancel: "取消",
    exit_application: "退出",
    restart_application: "重启",
    disable_third_party_plugins: "禁用第三方插件、备份 profile patch 并重启",
    quit_title: "退出 DeepSeek Harness？",
    quit_active_tasks: "当前正在运行的任务将会中断",
    quit_scheduled_tasks: "应用关闭期间，定时任务不会运行",
    quit_active_and_scheduled_tasks: "当前正在运行的任务将会中断，且应用关闭期间，定时任务不会运行",
    background_notice_body: "正在运行的任务不会中断，可在系统托盘中重新打开窗口",
    background_notice_confirm: "确认",
    startup_failed: "DeepSeek Harness 无法使用",
    fatal_summary: "应用无法启动或已意外停止。",
    startup_address_in_use: "有其他正在运行的 DSH（如其他 dsh web、桌面端），无法同时启动，请退出其他正在运行的 DSH 后重启。",
    diagnostic_truncated: "… 错误详情已截短。",
    report_written_to: "诊断报告：{path}",
    get_diagnostic_report: "获取诊断报告",
    report_pending: "诊断报告仍在保存，可点击“获取诊断报告”再次检查。",
    report_unavailable: "诊断报告未能保存，反馈问题时可提供此窗口的截图。",
    report_share_hint: "已打开报告位置，请将选中的文件附在支持工单中。",
    report_reveal_failed: "无法打开报告位置，请通过下方路径查找文件。",
    startup_reinstall_advice: "如果应用文件缺失或损坏，请关闭应用并重新安装。任务数据存储在独立位置。",
    recovery_operation_failed: "恢复操作失败",
    mandatory_ready: "更新已准备就绪",
    mandatory_notification: "返回应用确认安装并重启。",
    unknown_error: "未知错误",
};

/// Shell language the desktop renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellLocale {
    /// English.
    En,
    /// Simplified Chinese.
    ZhCn,
}

impl ShellLocale {
    /// Resolve one desktop language id the way `resolveDesktopLocale` does for
    /// the shipped English and Chinese rows; anything else that starts with
    /// `zh` falls back to `zh-CN`, and every other id to English.
    #[must_use]
    pub fn resolve(id: &str) -> Self {
        if id.eq_ignore_ascii_case("zh") || id.to_ascii_lowercase().starts_with("zh-") {
            Self::ZhCn
        } else {
            Self::En
        }
    }

    /// The messages of this language.
    #[must_use]
    pub const fn messages(self) -> &'static Messages {
        match self {
            Self::En => &EN,
            Self::ZhCn => &ZH_CN,
        }
    }

    /// Resolve the shell language from the process environment
    /// (`LC_ALL`, then `LC_MESSAGES`, then `LANG`), defaulting to English.
    #[must_use]
    pub fn from_system() -> Self {
        for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(name)
                && !value.is_empty()
            {
                return Self::resolve(&value);
            }
        }
        Self::En
    }
}

/// Fill one `{name}` placeholder the way `formatDesktopMessage` does.
#[must_use]
pub fn format_message(template: &str, name: &str, value: &str) -> String {
    template.replace(&format!("{{{name}}}"), value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_the_report_path_placeholder() {
        assert_eq!(
            format_message(EN.report_written_to, "path", "C:\\logs\\crash-host.log"),
            "Diagnostic report: C:\\logs\\crash-host.log"
        );
        assert_eq!(
            format_message(ZH_CN.report_written_to, "path", "C:/logs/crash.log"),
            "诊断报告：C:/logs/crash.log"
        );
    }

    #[test]
    fn resolves_only_chinese_languages_to_the_chinese_row() {
        for id in ["zh", "zh-CN", "zh-TW", "ZH-cn"] {
            assert_eq!(ShellLocale::resolve(id), ShellLocale::ZhCn, "{id}");
        }
        for id in ["en", "en-US", "de", "ja", ""] {
            assert_eq!(ShellLocale::resolve(id), ShellLocale::En, "{id}");
        }
    }
}
