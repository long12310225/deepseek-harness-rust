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
    /// The desktop update copy (`update*`, `installAndRestart`, `later`).
    pub update: UpdateMessages,
}

/// Update copy the shell and its dialogs render.
///
/// Oracle: the `update*` keys of `apps/desktop/src/locale.ts`. The failure
/// summaries are the copy `desktopUpdateErrorSummary` selects; the status
/// strings are what the update dialog shows while an operation runs.
#[derive(Clone, Copy, Debug)]
pub struct UpdateMessages {
    /// `updateConfigurationFailed`
    pub configuration_failed: &'static str,
    /// `updateConfigurationRead`
    pub configuration_read: &'static str,
    /// `updateConfigurationFormat`
    pub configuration_format: &'static str,
    /// `updateConfigurationChannel`
    pub configuration_channel: &'static str,
    /// `updateConfigurationCleanup`
    pub configuration_cleanup: &'static str,
    /// `updateCheckFailedTitle`
    pub check_failed_title: &'static str,
    /// `updateCheckFailed`
    pub check_failed: &'static str,
    /// `updateCheckNetworkFailed`
    pub check_network_failed: &'static str,
    /// `updateDownloadFailed`
    pub download_failed: &'static str,
    /// `updateDownloadSpaceFailed`
    pub download_space_failed: &'static str,
    /// `updateDownloadPermissionFailed`
    pub download_permission_failed: &'static str,
    /// `updateDownloadBusyFailed`
    pub download_busy_failed: &'static str,
    /// `updateDownloadNetworkFailed`
    pub download_network_failed: &'static str,
    /// `updateInstallFailed`
    pub install_failed: &'static str,
    /// `updateInstallNetworkFailed`
    pub install_network_failed: &'static str,
    /// `updateStopFailed`
    pub stop_failed: &'static str,
    /// `updateTasksChanged`
    pub tasks_changed: &'static str,
    /// `updateTasksUnavailable`
    pub tasks_unavailable: &'static str,
    /// `updateFullscreenTimeout`
    pub fullscreen_timeout: &'static str,
    /// `updateFailedTitle`
    pub failed_title: &'static str,
    /// `updateTechnicalDetails`
    pub technical_details: &'static str,
    /// `updateCurrent`
    pub current: &'static str,
    /// `updateCurrentDetail` (carries `{version}`)
    pub current_detail: &'static str,
    /// `updateChecking`
    pub checking: &'static str,
    /// `updateAvailable` (carries `{version}`)
    pub available: &'static str,
    /// `updateDownloading` (carries `{percent}`)
    pub downloading: &'static str,
    /// `updateVerifying`
    pub verifying: &'static str,
    /// `updateInstalling`
    pub installing: &'static str,
    /// `updateDownloadedTitle` (carries `{version}`)
    pub downloaded_title: &'static str,
    /// `updateDownloadedDetail`
    pub downloaded_detail: &'static str,
    /// `updateDownloadedDetailWindows`
    pub downloaded_detail_windows: &'static str,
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
    update: UpdateMessages {
        configuration_failed: "Update settings could not be applied. Fix the configuration file and restart, or select an update channel in Settings.",
        configuration_read: "Settings file error; updates are paused",
        configuration_format: "Settings file error; updates are paused",
        configuration_channel: "Settings file error; updates are paused",
        configuration_cleanup: "Updates paused: cannot discard previous update; restart the app",
        check_failed_title: "Update Check Failed",
        check_failed: "Could not check for updates. Please try again later.",
        check_network_failed: "Could not check for updates. Check your connection and try again.",
        download_failed: "Could not download the update. Please try again.",
        download_space_failed: "Not enough disk space to download the update. Free up space, then retry.",
        download_permission_failed: "Cannot write the update files. Check the folder permissions and retry.",
        download_busy_failed: "An update file is in use. Close the program using it, then retry.",
        download_network_failed: "Could not download the update. Check your connection and try again.",
        install_failed: "Could not install the update. Please try again later.",
        install_network_failed: "Could not install the update. Check your connection and try again.",
        stop_failed: "Could not safely stop the tasks. The update has not been installed. Please try again later.",
        tasks_changed: "New tasks have started. Confirm again to stop the tasks and update.",
        tasks_unavailable: "Task status is unavailable. Try updating again when the workspace is ready.",
        fullscreen_timeout: "Could not exit fullscreen. Exit fullscreen, then retry the update.",
        failed_title: "Update Failed",
        technical_details: "View technical details",
        current: "You’re up to date!",
        current_detail: "Current version: {version}",
        checking: "Checking for updates…",
        available: "New version available: {version}",
        downloading: "Downloading {percent}%…",
        verifying: "Verifying update files…",
        installing: "Preparing to restart…",
        downloaded_title: "Version {version} is ready to install",
        downloaded_detail: "The app will close during the update and reopen automatically when it is complete.",
        downloaded_detail_windows: "The app will close temporarily during the update and reopen automatically when it is complete.\n\nThe update may take some time. Please wait and do not launch the app again during installation.",
    },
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
    update: UpdateMessages {
        configuration_failed: "更新配置无法应用。请修正配置文件并重启，或在设置中选择更新渠道。",
        configuration_read: "配置文件异常，更新已暂停",
        configuration_format: "配置文件异常，更新已暂停",
        configuration_channel: "配置文件异常，更新已暂停",
        configuration_cleanup: "更新已暂停：无法清理旧更新，请重启应用",
        check_failed_title: "更新检查失败",
        check_failed: "检查更新失败，请稍后重试。",
        check_network_failed: "检查更新失败，请检查网络连接后重试。",
        download_failed: "下载更新失败，请重试。",
        download_space_failed: "磁盘空间不足，无法下载更新。请释放空间后重试。",
        download_permission_failed: "无法写入更新文件，请检查目录权限后重试。",
        download_busy_failed: "更新文件正被占用，请关闭占用它的程序后重试。",
        download_network_failed: "下载更新失败，请检查网络连接后重试。",
        install_failed: "安装更新失败，请稍后重试。",
        install_network_failed: "安装更新失败，请检查网络连接后重试。",
        stop_failed: "未能安全停止任务，更新尚未安装，请稍后重试。",
        tasks_changed: "有新任务开始运行，请重新确认是否停止任务并更新。",
        tasks_unavailable: "无法确认任务状态，请在工作区就绪后重试更新。",
        fullscreen_timeout: "无法退出全屏，请退出全屏后重试更新",
        failed_title: "更新失败",
        technical_details: "查看技术详情",
        current: "已是最新版本",
        current_detail: "当前版本：{version}",
        checking: "正在检查更新…",
        available: "发现新版本 {version}",
        downloading: "正在下载 {percent}%…",
        verifying: "正在校验更新文件…",
        installing: "正在准备重启…",
        downloaded_title: "新版本 {version} 已准备就绪",
        downloaded_detail: "更新期间应用将暂时关闭，完成后会自动打开。",
        downloaded_detail_windows: "更新期间应用将暂时关闭，完成后会自动打开。\n\n更新可能需要一些时间，请耐心等待，期间请勿重复启动应用。",
    },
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
