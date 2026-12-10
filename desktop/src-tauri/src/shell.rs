//! Shell lifecycle: single instance, host supervision, window, menu, and tray.
//!
//! Every decision is made in `dsh-desktop`; this module performs it with Tauri.
//! The order follows the oracle's Electron main process:
//!
//! 1. Claim single-instance ownership before any profile work
//!    (`single-instance.ts`) and route later launches to the primary window.
//! 2. Start the Web host and wait for its address, then load the entry URL
//!    (which carries the launch token) in the application window.
//! 3. Set the application menu and, on Windows, the tray.
//! 4. Closing the window hides it and keeps the host running; quitting stops
//!    the host first.
//!
//! Tauri notes for the port: `WebviewWindowBuilder::initialization_script`
//! supplies the document markers the Electron preloads wrote; window geometry is
//! persisted in the shell's configuration directory because Tauri does not
//! restore it (see `dsh_desktop::native::window`); and a native recovery dialog
//! has no built-in provider, so `startup` renders the dialog's exact text on
//! standard error and stops. The dialog plan itself is `dsh_desktop::recovery`.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use dsh_desktop::backend::BackendState;
use dsh_desktop::deeplink::{LaunchArguments, Platform};
use dsh_desktop::locale::ShellLocale;
use dsh_desktop::native::boot;
use dsh_desktop::native::menu::tray_labels;
use dsh_desktop::native::theme::{ThemeState, WINDOWS_TITLEBAR_HEIGHT};
use dsh_desktop::native::window::{Geometry, STATE_FILE, WINDOW_TITLE, WindowState};
use dsh_desktop::recovery::{Failure, FatalRecovery, RecoveryDialog, RecoveryOutcome};
use dsh_desktop::single_instance::{InstanceOwnership, LoopbackInstance};
use dsh_desktop::supervisor::{
    DesktopSidecar, HealthWatchConfig, WebHostConfig, WebHostSupervisor,
};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// Application identifier (`tauri.conf.json`).
pub const IDENTIFIER: &str = "ai.deepseek.harness.rust";

/// The one application window.
pub const MAIN_WINDOW: &str = "main";

/// The shell's process-wide state.
pub struct Shell {
    /// The launch arguments this process received.
    pub launch: LaunchArguments,
    /// Shell language.
    pub locale: ShellLocale,
    /// Host platform.
    pub platform: Platform,
    /// Window geometry and flags.
    window: Mutex<WindowState>,
    /// Theme source and resolved appearance.
    theme: Mutex<ThemeState>,
    /// The host supervisor, once startup ran.
    supervisor: OnceLock<Arc<WebHostSupervisor>>,
    /// Fatal recovery state.
    recovery: Mutex<FatalRecovery>,
}

static SHELL: OnceLock<Shell> = OnceLock::new();

/// The shell state.
///
/// # Panics
///
/// Panics when called before [`run`] installed it.
#[must_use]
pub fn shell() -> &'static Shell {
    SHELL.get().expect("shell state is installed before use")
}

impl Shell {
    /// Current window state.
    #[must_use]
    pub fn window_state(&self) -> WindowState {
        *self
            .window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Record one resize or move.
    pub fn set_geometry(&self, geometry: Geometry) {
        self.window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_geometry(geometry);
    }

    /// `onboardingActive`: raise or lower the minimum size, returning the size
    /// the window must take when it has to widen.
    pub fn set_onboarding(&self, active: bool) -> Option<dsh_desktop::native::window::WindowSize> {
        self.window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_onboarding(active)
    }

    /// Record the maximized state.
    pub fn set_maximized(&self, maximized: bool) {
        self.window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_maximized(maximized);
    }

    /// `nativeThemeSet`: apply one published theme source.
    pub fn set_theme_source(&self, source: &str, system_prefers_dark: bool) -> bool {
        self.theme
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_source(source, system_prefers_dark)
    }

    /// The host supervisor, once startup ran.
    #[must_use]
    pub fn supervisor(&self) -> Option<&Arc<WebHostSupervisor>> {
        self.supervisor.get()
    }

    /// The URL the window loads, once the host is ready.
    #[must_use]
    pub fn entry_url(&self) -> Option<String> {
        self.supervisor()?.entry_url()
    }
}

/// Run the shell.
pub fn run() {
    let launch = LaunchArguments::parse(std::env::args().skip(1));
    let platform = Platform::current();
    let locale = ShellLocale::from_system();
    let initial = Shell {
        launch,
        locale,
        platform,
        window: Mutex::new(WindowState::new()),
        theme: Mutex::new(ThemeState::default()),
        supervisor: OnceLock::new(),
        recovery: Mutex::new(FatalRecovery::new(locale)),
    };

    // Single-instance ownership comes before any profile lifecycle. Tests set
    // DSH_DESKTOP_INSTANCE_SALT so an automated instance can run beside a real
    // one instead of forwarding its launch and exiting.
    let instance_identifier = std::env::var("DSH_DESKTOP_INSTANCE_SALT")
        .map(|salt| format!("{IDENTIFIER}:{salt}"))
        .unwrap_or_else(|_| IDENTIFIER.to_owned());
    let wake = initial
        .launch
        .deep_link
        .clone()
        .unwrap_or_else(|| dsh_desktop::deeplink::OPEN_URL.to_owned());
    let instance_port = dsh_desktop::single_instance::instance_port(&instance_identifier);
    let instance = match LoopbackInstance::acquire_at_with(instance_port, &wake) {
        Ok(InstanceOwnership::Primary(instance)) => instance,
        Ok(InstanceOwnership::Secondary) => {
            // The primary process was woken and focuses its window; this
            // process owns no profile and quits, like the oracle's `false`.
            // Say why: a silent exit looks like a broken launch.
            eprintln!(
                "dsh desktop: another instance is already running (instance port {instance_port}); this launch was forwarded to it"
            );
            std::process::exit(0);
        }
        Err(error) => {
            eprintln!("dsh desktop: single-instance guard unavailable: {error}");
            std::process::exit(1);
        }
    };
    let _ = SHELL.set(initial);

    // Later launches are routed to the primary window exactly like the
    // oracle's `second-instance` and `open-url` handlers.
    let app_handle: Arc<Mutex<Option<AppHandle>>> = Arc::new(Mutex::new(None));
    {
        let app_handle = Arc::clone(&app_handle);
        if let Err(error) = instance.handle_second_instances(move |link| {
            if dsh_desktop::deeplink::route(link)
                != dsh_desktop::deeplink::DeepLinkAction::FocusPrimary
            {
                return;
            }
            let handle = app_handle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(app) = handle {
                focus_primary_window(&app);
            }
        }) {
            eprintln!("dsh desktop: second-instance listener unavailable: {error}");
        }
    }

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            crate::commands::directory_pick,
            crate::commands::open_external,
            crate::commands::clipboard_write,
            crate::commands::clipboard_read,
            crate::commands::notify_update_ready,
            crate::commands::set_theme,
            crate::commands::window_state,
            crate::commands::set_onboarding_active,
            crate::commands::onboarding_has_api_key,
            crate::commands::boot,
            crate::commands::app_quit,
            crate::commands::device_info,
            crate::commands::file_save,
            crate::commands::read_url_bytes,
            crate::commands::shortcuts_get,
            crate::commands::shortcuts_edit,
            crate::commands::shortcuts_recording,
            crate::commands::shortcuts_close_window,
            crate::commands::window_minimize,
            crate::commands::window_toggle_maximize,
            crate::commands::window_is_maximized,
            crate::commands::window_start_dragging,
            crate::commands::window_set_fullscreen,
            crate::commands::window_close,
        ])
        .setup(move |app| {
            *app_handle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(app.handle().clone());
            startup(app.handle())?;
            Ok(())
        });
    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(error) => {
            eprintln!("dsh desktop: failed to build the application: {error}");
            std::process::exit(1);
        }
    };
    app.run(|app, event| {
        if let RunEvent::Exit = event {
            if let Some(supervisor) = shell().supervisor() {
                let _ = tauri::async_runtime::block_on(supervisor.controller().close());
            }
            save_window_state(app);
            // Background tasks held by the host must not keep the terminal
            // process alive after the shell has closed.
            std::process::exit(0);
        }
    });
}

/// Bring the primary window back, creating a new one when it was closed.
fn focus_primary_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    if let Err(error) = create_window(app) {
        eprintln!("dsh desktop: could not recreate the window: {error}");
    }
}

/// The persistent loopback port of the desktop host.
///
/// WebView storage (localStorage/IndexedDB) is scoped to the page origin, so an
/// ephemeral port would make every restart look like a first run to plugins.
/// Keep one port in the shell configuration directory and reuse it.
const HOST_PORT_FILE: &str = "host-port";

fn stable_bind(data_dir: &Path) -> SocketAddr {
    let path = data_dir.join(HOST_PORT_FILE);
    let stored = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok())
        .filter(|port| *port >= 1024);
    if let Some(port) = stored {
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return SocketAddr::from(([127, 0, 0, 1], port));
        }
        return SocketAddr::from(([127, 0, 0, 1], 0));
    }
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|listener| listener.local_addr().ok())
        .map(|address| address.port())
        .unwrap_or(0);
    if port != 0 {
        let _ = std::fs::write(&path, port.to_string());
    }
    SocketAddr::from(([127, 0, 0, 1], port))
}

/// Start the host, then build the window, menu, and tray.
fn startup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let state = shell();
    let data_dir = app
        .path()
        .app_config_dir()
        .map_err(|error| format!("dsh desktop: no configuration directory: {error}"))?;
    std::fs::create_dir_all(&data_dir)?;
    restore_window_state(state, &data_dir);

    let host_home = dsh_desktop::supervisor::default_host_home();
    let config = WebHostConfig::loopback(vendored_client_dir(), launch_token())
        .bind(stable_bind(&data_dir))
        .with_host_home(host_home.clone())
        .with_sidecar(desktop_sidecar(app, host_home));
    let locale = state.locale;
    let on_failure = move |message: String| {
        let mut recovery = state
            .recovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let outcome = recovery.report(&Failure::message(message));
        render_recovery(&outcome, locale);
    };
    let supervisor = WebHostSupervisor::new(
        config,
        Arc::new(|state: &BackendState| {
            println!("dsh desktop host: {state:?}");
        }),
        on_failure,
    );
    let _ = state.supervisor.set(Arc::clone(&supervisor));
    if let Err(error) = tauri::async_runtime::block_on(
        supervisor
            .controller()
            .start(async { Ok::<(), String>(()) }),
    ) {
        let mut recovery = state
            .recovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        eprintln!("dsh desktop: host start failed: {error}");
        let outcome = recovery.report(&Failure::message(error));
        render_recovery(&outcome, state.locale);
        return Err("dsh desktop: the web host did not start".into());
    }
    if let Err(error) = create_window(app) {
        let mut recovery = state
            .recovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        eprintln!("dsh desktop: failed to create the window: {error}");
        let outcome = recovery.report(&Failure::message(error.to_string()));
        render_recovery(&outcome, state.locale);
        std::process::exit(1);
    }
    install_menu(app);
    install_tray(app);
    watch_host(Arc::clone(&supervisor));
    Ok(())
}

/// Watch the running host and report it as stopped when it stops answering.
///
/// An in-process host has no child exit to observe, so `/api/health` is the
/// liveness signal: two consecutive failed probes report the same message a
/// child exit would (`dsh desktop host stopped`), which the controller turns
/// into the error state the recovery dialog reports. An intentional stop
/// cancels the attempt first, so a quit never looks like a crash.
fn watch_host(supervisor: Arc<WebHostSupervisor>) {
    let Some(addr) = supervisor.address().addr() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        let reporter = Arc::clone(&supervisor);
        dsh_desktop::supervisor::watch_health(
            addr,
            HealthWatchConfig::default(),
            move || reporter.report_stopped(),
            std::future::pending::<()>(),
        )
        .await;
    });
}

/// The vendored client directory (`vendor/dsh-frontend/dist`).
fn vendored_client_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/dsh-frontend/dist")
}

/// The desktop-owned sidecar bootstrap: the dev tree first, then a bundled
/// resource. A missing entry leaves the static shell (the product logs the
/// repair path from `dsh_status`).
fn desktop_sidecar(app: &AppHandle, home: Option<std::path::PathBuf>) -> Option<DesktopSidecar> {
    let home = home?;
    let entry = sidecar_entry(app)?;
    let sidecar = DesktopSidecar::new(entry, home).with_harness_runtime();
    sidecar.provision();
    Some(sidecar)
}

/// Locate the built sidecar entry script.
fn sidecar_entry(app: &AppHandle) -> Option<std::path::PathBuf> {
    let candidate = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../sidecar/plugin-host/dist/index.js");
    if candidate.is_file() {
        return Some(candidate);
    }
    app.path()
        .resource_dir()
        .ok()
        .map(|directory| directory.join("sidecar/plugin-host/dist/index.js"))
        .filter(|candidate| candidate.is_file())
}

/// The private launch token the window's entry URL carries.
fn launch_token() -> String {
    format!("dsh-desktop-{}", uuid::Uuid::new_v4())
}

/// Put a restored window back where it was, but only when that point still lies
/// on an attached monitor.
///
/// A geometry saved on a monitor that is gone would otherwise place the window
/// off-screen with no way to reach it, so the saved position is advisory.
fn restore_position(app: &AppHandle, window: &tauri::WebviewWindow, geometry: Geometry) {
    let Ok(monitors) = app.available_monitors() else {
        return;
    };
    if monitors.is_empty() {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let x = f64::from(geometry.x);
    let y = f64::from(geometry.y);
    let visible = monitors.iter().any(|monitor| {
        let origin = monitor.position();
        let size = monitor.size();
        let left = f64::from(origin.x);
        let top = f64::from(origin.y);
        let right = left + f64::from(size.width);
        let bottom = top + f64::from(size.height);
        let point = tauri::LogicalPosition::new(x, y).to_physical::<f64>(scale);
        point.x >= left && point.y >= top && point.x < right && point.y < bottom
    });
    if visible {
        let _ = window.set_position(tauri::LogicalPosition::new(x, y));
    }
}

/// Build the application window at the host's entry URL.
fn create_window(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let state = shell();
    let Some(entry) = state.entry_url() else {
        return Err("dsh desktop: no entry URL".into());
    };
    let window_state = state.window_state();
    let geometry = window_state.geometry();
    let minimum = window_state.minimum_size();
    // Linux dispatches gestures through the client's DOM adapter, so the
    // capability only needs a no-op native subscription. Windows also installs
    // the native collector and its renderer fallback; macOS keeps the
    // documented startup refusal until its own native bridge is ported.
    let desktop_api = match state.platform {
        Platform::Linux => boot::desktop_api_script(),
        Platform::Windows => format!(
            "{}\n{}",
            boot::desktop_api_script(),
            boot::windows_keyboard_script()
        ),
        Platform::MacOs | Platform::Other => String::new(),
    };
    let custom_titlebar = if state.platform == Platform::Linux {
        boot::custom_titlebar_script()
    } else {
        String::new()
    };
    let terminal_appearance = if state.platform == Platform::Linux {
        boot::terminal_appearance_script()
    } else {
        String::new()
    };
    let script = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        desktop_api,
        boot::onboarding_script(),
        boot::directory_picker_script("directory_pick"),
        boot::platform_marker_script(state.platform.as_str()),
        terminal_appearance,
        boot::client_module_reload_script(),
        boot::fullscreen_script(false),
        boot::windows_metrics_script(WINDOWS_TITLEBAR_HEIGHT),
        boot::release_prompt_dismiss_script(),
        custom_titlebar,
    );
    let parsed = url::Url::parse(&entry)?;
    let mut builder = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::External(parsed))
        .title(WINDOW_TITLE)
        .inner_size(f64::from(geometry.width), f64::from(geometry.height))
        .min_inner_size(f64::from(minimum.width), f64::from(minimum.height))
        .decorations(state.platform != Platform::Linux)
        .visible(false)
        .initialization_script(&script);
    // The window is created programmatically, so Tauri does not apply the
    // bundle icon automatically; without this the taskbar/minimized window has
    // no icon.
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone())?;
    }
    let window = builder.build()?;
    // `WebviewWindowBuilder::build` reports the creation request, not its
    // result: when WebView2 fails, Tauri hands the error to `log` and returns a
    // window whose dispatcher has no window behind it. Driving that handle
    // silently leaves the process running headless, so probe a getter and treat
    // an unreachable window as the startup failure it is.
    if let Err(error) = window.is_visible() {
        return Err(format!(
            "dsh desktop: the application window could not be created (the webview runtime failed to start): {error}"
        )
        .into());
    }
    // The COM hook belongs to the controller, so a rebuilt window must install
    // a new one; installing here covers the first window and every recreation.
    #[cfg(windows)]
    crate::keyboard::install(&window, app.clone());
    restore_position(app, &window, geometry);
    let handle = window.clone();
    let app_for_events = app.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            // Linux and Windows quit when their only window closes: a
            // terminal-launched build must not linger hidden with no visible
            // way back. macOS keeps the hide-until-reopened behavior.
            if matches!(shell().platform, Platform::Linux | Platform::Windows) {
                app_for_events.exit(0);
                return;
            }
            // Closing hides: the page and the host keep running, and the next
            // show resumes the same document.
            api.prevent_close();
            let _ = handle.hide();
        }
        WindowEvent::Resized(size) => {
            let scale = handle.scale_factor().unwrap_or(1.0);
            let logical = size.to_logical::<f64>(scale);
            let state = shell().window_state();
            shell().set_geometry(Geometry {
                x: state.geometry().x,
                y: state.geometry().y,
                width: logical.width.round().max(1.0) as u32,
                height: logical.height.round().max(1.0) as u32,
            });
            shell().set_maximized(handle.is_maximized().unwrap_or(false));
        }
        WindowEvent::Moved(position) => {
            let scale = handle.scale_factor().unwrap_or(1.0);
            let logical = position.to_logical::<f64>(scale);
            let state = shell().window_state();
            shell().set_geometry(Geometry {
                x: logical.x.round() as i32,
                y: logical.y.round() as i32,
                width: state.geometry().width,
                height: state.geometry().height,
            });
        }
        WindowEvent::Focused(false) => crate::keyboard::reset(),
        WindowEvent::Destroyed => {
            crate::keyboard::reset();
            save_window_state(&app_for_events);
        }
        _ => {}
    });
    window.show()?;
    window.set_focus()?;
    // The Windows installer passes `--updated`: the first workspace window is
    // raised and focused, and later launches never repeat that.
    if state.launch.raises_first_window(state.platform) {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    Ok(())
}

/// Build and install the application menu.
///
/// The oracle's shape is preserved: macOS gets the application, File, Edit, and
/// Window menus; Linux gets the application and Edit menus; Windows keeps no
/// visible menu because the client draws its own caption menu
/// (`windows-menu`). A menu the platform refuses never stops the shell.
fn install_menu(app: &AppHandle) {
    let state = shell();
    let Some(application) = application_submenu(app) else {
        return;
    };
    let Some(edit) = edit_submenu(app) else {
        return;
    };
    let menu = match state.platform {
        Platform::MacOs => {
            let Some(file) = file_submenu(app) else {
                return;
            };
            let Some(window) = window_submenu(app) else {
                return;
            };
            Menu::with_items(app, &[&application, &file, &edit, &window])
        }
        // Linux uses the injected client-side titlebar; a native menu would
        // remain as a separate top strip after decorations are removed.
        Platform::Linux => return,
        // Windows: the hidden developer-tools shortcuts have no Tauri
        // equivalent, and the client owns the visible menu.
        Platform::Windows | Platform::Other => return,
    };
    let Ok(menu) = menu else {
        return;
    };
    if let Err(error) = app.set_menu(menu) {
        eprintln!("dsh desktop: could not install the application menu: {error}");
    }
}

/// The application menu: about, settings, updates, quit.
fn application_submenu(app: &AppHandle) -> Option<Submenu<tauri::Wry>> {
    let messages = shell().locale.messages();
    let about =
        MenuItem::with_id(app, "role-about", messages.about_menu, true, None::<&str>).ok()?;
    let settings = MenuItem::with_id(
        app,
        "role-settings",
        messages.settings_menu,
        true,
        None::<&str>,
    )
    .ok()?;
    let updates = MenuItem::with_id(
        app,
        "role-check-updates",
        messages.check_updates,
        true,
        None::<&str>,
    )
    .ok()?;
    let separator = PredefinedMenuItem::separator(app).ok()?;
    let quit = PredefinedMenuItem::quit(app, Some(messages.quit_application)).ok()?;
    let items: [&dyn tauri::menu::IsMenuItem<tauri::Wry>; 7] = [
        &about, &separator, &settings, &separator, &updates, &separator, &quit,
    ];
    Submenu::with_items(app, messages.about_product, true, &items).ok()
}

/// The File menu: closing the page or window.
fn file_submenu(app: &AppHandle) -> Option<Submenu<tauri::Wry>> {
    let messages = shell().locale.messages();
    let close = PredefinedMenuItem::close_window(app, Some("Close Page or Window")).ok()?;
    let items: [&dyn tauri::menu::IsMenuItem<tauri::Wry>; 1] = [&close];
    Submenu::with_items(app, messages.file_menu, true, &items).ok()
}

/// The Window menu: minimize, maximize, and fullscreen.
fn window_submenu(app: &AppHandle) -> Option<Submenu<tauri::Wry>> {
    let minimize = PredefinedMenuItem::minimize(app, None).ok()?;
    let maximize = PredefinedMenuItem::maximize(app, None).ok()?;
    let fullscreen = PredefinedMenuItem::fullscreen(app, None).ok()?;
    let items: [&dyn tauri::menu::IsMenuItem<tauri::Wry>; 3] = [&minimize, &maximize, &fullscreen];
    Submenu::with_items(app, "Window", true, &items).ok()
}
/// The Edit menu, mapped from the shell's plan onto Tauri's predefined items.
///
/// The plan's `delete` entry has no Tauri predefined counterpart, so the
/// platform Edit menu omits it; the client's own caption menu
/// (`windows-menu`) still carries it.
fn edit_submenu(app: &AppHandle) -> Option<Submenu<tauri::Wry>> {
    let messages = shell().locale.messages();
    let undo = PredefinedMenuItem::undo(app, Some(messages.undo)).ok()?;
    let redo = PredefinedMenuItem::redo(app, Some(messages.redo)).ok()?;
    let cut = PredefinedMenuItem::cut(app, Some(messages.cut)).ok()?;
    let copy = PredefinedMenuItem::copy(app, Some(messages.copy)).ok()?;
    let paste = PredefinedMenuItem::paste(app, Some(messages.paste)).ok()?;
    let separator = PredefinedMenuItem::separator(app).ok()?;
    let select_all = PredefinedMenuItem::select_all(app, Some(messages.select_all)).ok()?;
    let items: [&dyn tauri::menu::IsMenuItem<tauri::Wry>; 8] = [
        &undo,
        &redo,
        &separator,
        &cut,
        &copy,
        &paste,
        &separator,
        &select_all,
    ];
    Submenu::with_items(app, "Edit", true, &items).ok()
}
/// Install the Windows tray: the always-present way back and the explicit quit.
fn install_tray(app: &AppHandle) {
    let state = shell();
    if state.platform != Platform::Windows {
        return;
    }
    let labels = tray_labels(state.locale.messages());
    let Ok(open) = MenuItem::with_id(app, "tray-open", &labels.open, true, None::<&str>) else {
        return;
    };
    let Ok(quit) = MenuItem::with_id(app, "tray-quit", &labels.quit, true, None::<&str>) else {
        return;
    };
    let Ok(separator) = PredefinedMenuItem::separator(app) else {
        return;
    };
    let Ok(tray_menu) = Menu::with_items(app, &[&open, &separator, &quit]) else {
        return;
    };
    let icon = match tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png")) {
        Ok(icon) => icon,
        Err(error) => {
            eprintln!("desktop tray: unavailable: {error}");
            return;
        }
    };
    let built = TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip(&labels.tooltip)
        .menu(&tray_menu)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_primary_window(tray.app_handle());
            }
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-open" => focus_primary_window(app),
            "tray-quit" => app.exit(0),
            _ => {}
        })
        .build(app);
    if let Err(error) = built {
        // A tray the platform refuses must not stop the shell: relaunching the
        // application still focuses the window.
        eprintln!("desktop tray: unavailable: {error}");
    }
}

/// Persist the window geometry next to the shell's other settings.
pub fn save_window_state(app: &AppHandle) {
    let Ok(directory) = app.path().app_config_dir() else {
        return;
    };
    let state = shell().window_state();
    let Ok(document) = serde_json::to_vec_pretty(&state.to_json()) else {
        return;
    };
    if let Err(error) = std::fs::create_dir_all(&directory) {
        eprintln!(
            "dsh desktop: could not save the window state in {}: {error}",
            directory.display()
        );
        return;
    }
    let path = directory.join(STATE_FILE);
    if let Err(error) = std::fs::write(&path, document) {
        eprintln!(
            "dsh desktop: could not save the window state to {}: {error}",
            path.display()
        );
    }
}

/// `onboarding-active`: raise or lower the window minimum while onboarding runs.
///
/// The oracle widens a narrower window to 960 and never shrinks one back, and
/// the size stays after onboarding completes; the minimum does return to
/// 520x600.
pub fn apply_onboarding_active(app: &AppHandle, active: bool) {
    let widened = shell().set_onboarding(active);
    let minimum = shell().window_state().minimum_size();
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    let _ = window.set_min_size(Some(tauri::LogicalSize::new(
        f64::from(minimum.width),
        f64::from(minimum.height),
    )));
    if let Some(size) = widened {
        let _ = window.set_size(tauri::LogicalSize::new(
            f64::from(size.width),
            f64::from(size.height),
        ));
    }
}

/// Restore the persisted window geometry, falling back to the first-launch
/// state.
fn restore_window_state(shell: &Shell, directory: &std::path::Path) {
    let Ok(raw) = std::fs::read(directory.join(STATE_FILE)) else {
        return;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return;
    };
    let restored = WindowState::from_json(&value);
    shell.set_geometry(restored.geometry());
    // The Linux custom titlebar cannot move a window the window manager
    // restored as maximized; start unmaximized and let the maximize button
    // opt in for this run.
    shell.set_maximized(false);
}

/// Render one recovery outcome.
///
/// A native message box needs a dialog provider the port does not vendor, so
/// the dialog's exact fields are printed in the order the native box lays them
/// out; a reveal or restart request is reported the same way.
fn render_recovery(outcome: &RecoveryOutcome, locale: ShellLocale) {
    match outcome {
        RecoveryOutcome::ShowDialog(dialog) => log_dialog(dialog, locale),
        other => eprintln!("dsh desktop: recovery outcome {other:?}"),
    }
}

/// Print one recovery dialog in the order the native box renders it.
fn log_dialog(dialog: &RecoveryDialog, locale: ShellLocale) {
    let messages = locale.messages();
    eprintln!("dsh desktop: {}", messages.startup_failed);
    eprintln!("{}", dialog.message);
    eprintln!("{}", dialog.detail);
    eprintln!("{}", dialog.buttons.join(" / "));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identifier_matches_the_tauri_configuration() {
        assert_eq!(IDENTIFIER, "ai.deepseek.harness.rust");
    }

    #[test]
    fn a_launch_token_is_private_and_unique() {
        let first = launch_token();
        let second = launch_token();
        assert!(first.starts_with("dsh-desktop-"));
        assert_ne!(first, second);
    }

    #[test]
    fn the_vendored_client_directory_is_the_repository_dist() {
        let directory = vendored_client_dir();
        assert!(directory.ends_with("vendor/dsh-frontend/dist"));
    }
}

#[cfg(test)]
mod stable_bind_tests {
    use super::stable_bind;

    #[test]
    fn reuses_a_persisted_loopback_port() {
        let directory = std::env::temp_dir().join(format!(
            "dsh-stable-bind-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |value| value.as_nanos())
        ));
        std::fs::create_dir_all(&directory).expect("directory");
        let first = stable_bind(&directory);
        if first.port() != 0 {
            assert_eq!(stable_bind(&directory).port(), first.port());
            let written = std::fs::read_to_string(directory.join("host-port")).expect("port file");
            assert_eq!(written, first.port().to_string());
        }
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }
}
