fn main() {
    let attributes =
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "directory_pick",
            "open_external",
            "clipboard_write",
            "clipboard_read",
            "notify_update_ready",
            "set_theme",
            "window_state",
            "boot",
            "set_onboarding_active",
            "onboarding_has_api_key",
            "app_quit",
            "device_info",
            "file_save",
            "read_url_bytes",
            "shortcuts_get",
            "shortcuts_edit",
            "shortcuts_recording",
            "shortcuts_close_window",
            "window_minimize",
            "window_toggle_maximize",
            "window_set_fullscreen",
            "window_close",
        ]));
    tauri_build::try_build(attributes).expect("tauri build");
}
