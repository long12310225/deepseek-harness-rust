//! The boot handshake and the document globals the client reads.
//!
//! Oracle: `apps/desktop/src/preload-app.ts` (the `contextBridge` surface),
//! `apps/desktop/src/main.ts` (`dsh-desktop:boot` / `dsh-desktop:boot-failed`),
//! and `apps/desktop/src/preload-{platform,theme,windows}.ts` (the document
//! markers).
//!
//! The client decides whether it runs under a desktop shell from these globals
//! alone: `dshDesktop` (with `protocolVersion: 1`), the two renderer globals
//! `__DSH_DIRECTORY_PICKER__` and `__DSH_HOST_PATHS__`, `dshDesktopBoot`,
//! `dshOnboarding`, `dshPlatform`, and `__DSH_LOCALE__`. When a global is
//! absent the client falls back to its browser behaviour, so a script that
//! cannot provide one must not define it.

use serde_json::Value;

/// Global carrying the product API (`dshDesktop`).
pub const DESKTOP_GLOBAL: &str = "dshDesktop";

/// Global carrying the native directory pick (`__DSH_DIRECTORY_PICKER__`).
pub const DIRECTORY_PICKER_GLOBAL: &str = "__DSH_DIRECTORY_PICKER__";

/// Global mapping a dropped `File` to its host path (`__DSH_HOST_PATHS__`).
pub const HOST_PATHS_GLOBAL: &str = "__DSH_HOST_PATHS__";

/// Global carrying the boot handshake (`dshDesktopBoot`).
pub const BOOT_GLOBAL: &str = "dshDesktopBoot";

/// Global carrying the onboarding gate (`dshOnboarding`).
pub const ONBOARDING_GLOBAL: &str = "dshOnboarding";

/// Global carrying the embedded Platform view commands (`dshPlatform`).
pub const PLATFORM_GLOBAL: &str = "dshPlatform";

/// Global carrying the shell locale (`__DSH_LOCALE__`).
pub const LOCALE_GLOBAL: &str = "__DSH_LOCALE__";

/// `DshDesktopProductApi.protocolVersion`.
pub const PRODUCT_PROTOCOL_VERSION: u32 = 1;

/// The refusal when the boot handshake runs before the host is ready.
pub const HOST_UNAVAILABLE: &str = "Desktop Host is unavailable";

/// The reply one boot handshake answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootReply {
    /// Boot injections the client installs before it mounts.
    pub injections: Vec<Value>,
    /// Origin of the host, which the client uses as its stream base.
    pub stream_base_url: String,
}

/// Answer the boot handshake once the host is ready.
///
/// # Errors
///
/// [`HOST_UNAVAILABLE`] before the host exists.
pub fn boot_reply(host_url: Option<&str>, injections: Vec<Value>) -> Result<BootReply, String> {
    let Some(host_url) = host_url else {
        return Err(HOST_UNAVAILABLE.to_owned());
    };
    let parsed = url::Url::parse(host_url).map_err(|_| HOST_UNAVAILABLE.to_owned())?;
    Ok(BootReply {
        injections,
        stream_base_url: parsed.origin().ascii_serialization(),
    })
}

/// `boot-failed`: only the primary application frame may report a startup
/// failure, and the message must be text.
///
/// # Errors
///
/// The frame or message refusal.
pub fn boot_failure(message: Option<&Value>, main_frame: bool) -> Result<String, String> {
    if !main_frame {
        return Err(crate::native::refusals::NON_PRIMARY_FRAME.to_owned());
    }
    match message {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(crate::native::refusals::STARTUP_FAILURE_NOT_TEXT.to_owned()),
    }
}

/// The script that installs the restricted `dshDesktop` product API.
///
/// The Linux shell has no native shortcut collector, so its keyboard capability
/// is a no-op subscription; the client's DOM adapter still dispatches Linux
/// gestures. The presence of the capability is required for the desktop
/// runtime to mount its shortcuts service. Windows replaces `api.keyboard`
/// with [`windows_keyboard_script`] after this script runs.
///
/// The shortcut commands return a wrapper (`{snapshot, keys}` /
/// `{result, keys}`); this bridge hands the client the unwrapped value and
/// publishes the revision and effective key set to the shared router state the
/// renderer fallback reads.
#[must_use]
pub fn desktop_api_script() -> String {
    "(() => { const api = globalThis.dshDesktop ?? (globalThis.dshDesktop = {}); \
api.protocolVersion = 1; \
const shared = globalThis.__DSH_DESKTOP_SHORTCUT_STATE__ ?? (globalThis.__DSH_DESKTOP_SHORTCUT_STATE__ = { revision: null, keys: [], recording: false }); \
if (!api.keyboard) api.keyboard = { subscribe: () => () => {}, closeWindow: () => Promise.resolve() }; \
const tauri = globalThis.__TAURI__; \
if (tauri && tauri.core && typeof tauri.core.invoke === 'function') { \
  const invoke = tauri.core.invoke; \
  if (!api.openExternal) api.openExternal = (url) => invoke('open_external', { url }); \
  if (!api.windowOpen && api.openExternal) { api.windowOpen = true; \
    const nativeOpen = globalThis.open; \
    globalThis.open = (url, target, features) => { \
      if (typeof url === 'string' && /^https?:\\/\\//i.test(url)) { void api.openExternal(url); return null; } \
      return typeof nativeOpen === 'function' ? nativeOpen.call(globalThis, url, target, features) : null; }; } \
  if (!api.deviceInfo) api.deviceInfo = () => invoke('device_info'); \
  if (!api.clipboard) api.clipboard = { read: () => invoke('clipboard_read'), write: (text) => invoke('clipboard_write', { text }) }; \
  if (!api.window) api.window = { state: () => invoke('window_state'), quit: () => invoke('app_quit'), minimize: () => invoke('window_minimize'), toggleMaximize: () => invoke('window_toggle_maximize'), isMaximized: () => invoke('window_is_maximized'), startDragging: () => invoke('window_start_dragging'), setFullscreen: (fullscreen) => invoke('window_set_fullscreen', { fullscreen }), close: () => invoke('window_close') }; \
  if (!api.fileActions) api.fileActions = { save: (request) => invoke('file_save', { request }), readClipboardImage: (url) => invoke('read_url_bytes', { url }).then((r) => ({ bytes: new Uint8Array(r.bytes), mediaType: r.mediaType })) }; \
  if (!api.shortcuts) api.shortcuts = (() => { \
    let definitions = []; \
    return { \
      get: (catalog) => { definitions = Array.isArray(catalog) ? catalog : []; \
        return invoke('shortcuts_get', { definitions }).then((reply) => { \
          shared.revision = reply.snapshot.revision; \
          shared.keys = Array.isArray(reply.keys) ? reply.keys : []; \
          return reply.snapshot; }); }, \
      edit: async (edit, expected) => { \
        const reply = await invoke('shortcuts_edit', { definitions, edit, revision: expected }); \
        shared.revision = reply.result.snapshot.revision; \
        shared.keys = Array.isArray(reply.keys) ? reply.keys : []; \
        return reply.result; }, \
      recording: (active) => { const value = active === true; shared.recording = value; \
        return invoke('shortcuts_recording', { active: value }); }, \
      subscribe: () => () => {}, \
    }; \
  })(); \
} })();"
        .to_owned()
}

/// The script that installs the Windows native keyboard bridge.
///
/// WebView2's `AcceleratorKeyPressed` only reports Ctrl/Alt chords and keys that
/// do not map to a character, so the preload also installs a capture-phase DOM
/// fallback for plain printable keys and two-key chords. Both paths read the
/// same `__DSH_DESKTOP_SHORTCUT_STATE__` revision and key set, dispatch through
/// the client's `installNativeKeyboard` subscription, and never intercept while
/// the shortcut recorder is active.
#[must_use]
pub fn windows_keyboard_script() -> String {
    r#"(() => {
  const api = globalThis.dshDesktop;
  if (!api) return;
  const shared = globalThis.__DSH_DESKTOP_SHORTCUT_STATE__ ?? (globalThis.__DSH_DESKTOP_SHORTCUT_STATE__ = { revision: null, keys: [], recording: false });
  const listeners = new Set();
  let listening = false;
  const dispatch = (input) => {
    for (const listener of Array.from(listeners)) {
      try { listener(input); } catch (error) { console.error('desktop shortcut listener failed', error); }
    }
  };
  const listen = () => {
    if (listening) return;
    listening = true;
    const tauri = globalThis.__TAURI__;
    if (!tauri || !tauri.event || typeof tauri.event.listen !== 'function') return;
    tauri.event.listen('dsh-desktop:shortcuts-input', (event) => {
      const input = event && event.payload;
      if (input) dispatch(input);
    }).catch((error) => console.error('desktop shortcut listener unavailable', error));
  };
  api.keyboard = {
    subscribe: (listener) => {
      if (typeof listener !== 'function') return () => {};
      listeners.add(listener);
      listen();
      return () => { listeners.delete(listener); };
    },
    closeWindow: (revision) => {
      const tauri = globalThis.__TAURI__;
      return tauri && tauri.core && typeof tauri.core.invoke === 'function'
        ? tauri.core.invoke('shortcuts_close_window', { revision })
        : Promise.resolve();
    },
  };

  const modifierOrder = ['control', 'alt', 'shift', 'meta'];
  const held = new Set();
  const consumed = new Map();
  let dead = false;
  const isModifier = (code) => /^(Control|Alt|Shift|Meta)(Left|Right)$/.test(code);
  const bindingKey = (event, codes) => {
    const parts = modifierOrder.filter((name) =>
      name === 'control' ? event.ctrlKey
        : name === 'alt' ? event.altKey
        : name === 'shift' ? event.shiftKey
        : event.metaKey);
    return parts.concat(codes.slice().sort()).join('+');
  };
  const reset = () => { dead = false; held.clear(); consumed.clear(); };
  window.addEventListener('blur', reset, true);
  const onKey = (event) => {
    if (!event.code) return;
    const composing = event.isComposing || event.key === 'Dead' || event.key === 'Process' || dead;
    if (event.type === 'keydown') dead = event.key === 'Dead';
    if (composing) { reset(); return; }
    if (shared.recording || typeof shared.revision !== 'string') { reset(); return; }
    const keys = Array.isArray(shared.keys) ? shared.keys : [];
    const code = event.code;
    const modifierKey = isModifier(code);
    if (event.type === 'keyup') {
      if (consumed.get(code) === 'press') event.preventDefault();
      consumed.delete(code);
      held.delete(code);
      if (modifierKey) held.clear();
      return;
    }
    if (modifierKey) { held.clear(); return; }
    // Ctrl/Alt chords and non-character keys are owned by the native collector.
    if (event.ctrlKey || event.altKey) return;
    if (typeof event.key !== 'string' || event.key.length !== 1) return;
    const match = keys.indexOf(bindingKey(event, [code])) !== -1;
    const repeat = event.repeat === true;
    if (!repeat) consumed.delete(code);
    if (repeat && consumed.has(code) && !match) { event.preventDefault(); return; }
    if (repeat && !held.has(code) && !match) return;
    held.add(code);
    const codes = Array.from(held).sort();
    let bindingCode = code;
    let secondCode = null;
    let priority = match;
    if (codes.length === 2 && keys.indexOf(bindingKey(event, codes)) !== -1) {
      bindingCode = codes[0];
      secondCode = codes[1];
      priority = true;
    }
    if (!priority) return;
    event.preventDefault();
    if (!repeat) {
      if (secondCode !== null) { consumed.set(bindingCode, 'repeat'); consumed.set(secondCode, 'repeat'); }
      consumed.set(code, 'press');
    }
    held.clear();
    const input = { revision: shared.revision, kind: 'keyboard', frameName: '', code: bindingCode, control: event.ctrlKey, alt: event.altKey, shift: event.shiftKey, meta: event.metaKey, repeat };
    if (secondCode !== null) input.secondCode = secondCode;
    dispatch(input);
  };
  window.addEventListener('keydown', onKey, true);
  window.addEventListener('keyup', onKey, true);
})();"#
    .to_owned()
}

/// The script that installs the onboarding bridge (`dshOnboarding`).
///
/// `setActive` drives the window minimum while the introduction covers the
/// workspace; `hasApiKey` lets the desktop introduction detect an API-key login
/// through the native credential store.
#[must_use]
pub fn onboarding_script() -> String {
    "(() => { const tauri = globalThis.__TAURI__; \
if (!tauri || !tauri.core || typeof tauri.core.invoke !== 'function') return; \
const onboarding = globalThis.dshOnboarding ?? (globalThis.dshOnboarding = {}); \
if (!onboarding.setActive) onboarding.setActive = (active) => { void tauri.core.invoke('set_onboarding_active', { active }); }; \
if (!onboarding.hasApiKey) onboarding.hasApiKey = () => tauri.core.invoke('onboarding_has_api_key'); \
})();"
        .to_owned()
}

/// The style element the Linux terminal appearance override installs.
pub const TERMINAL_APPEARANCE_STYLE_ID: &str = "dsh-terminal-appearance";

/// The script that dismisses the client's host-release prompt.
///
/// The desktop pins the client boot graph served by the Rust host. The sidecar's
/// live client-module graph can carry another release; the client then opens a
/// blocking "service version changed" dialog. Dismissing it keeps the pinned
/// page, whose plugin updates already arrive through the boot-revision reload.
#[must_use]
pub fn release_prompt_dismiss_script() -> String {
    "(() => { \
if (window.top !== window) return; \
const dismiss = () => { \
const button = document.querySelector('[data-modal-autofocus]'); \
if (button instanceof HTMLElement && /暂不刷新|稍后|Refresh later|Not now|Later/i.test(button.textContent || '')) button.click(); \
}; \
new MutationObserver(dismiss).observe(document, { childList: true, subtree: true }); \
if (document.readyState !== 'loading') dismiss(); \
})();"
        .to_owned()
}

/// The script that reloads the desktop page when a plugin changes the boot
/// graph.
///
/// A newly installed client-UI plugin is mounted by the sidecar immediately,
/// but the Host's client-module table was fixed when the web server started.
/// The host now rebuilds that table on demand; this poll notices the new
/// revision and reloads the page, so the plugin's tabs and menus appear without
/// quitting the desktop app.
#[must_use]
pub fn client_module_reload_script() -> String {
    "(() => { \
if (window.top !== window) return; \
const MARKET_VIEW = 'dsh.reloadView.plugin-market'; \
const marketOpen = () => { \
const text = document.body ? document.body.innerText : ''; \
if (text.includes('发现社区为 DeepSeek Harness 开发的插件')) return true; \
return Array.from(document.querySelectorAll('h1,h2,h3,[role=heading]')).some((node) => (node.textContent || '').trim() === '插件市场'); \
}; \
let restoreAttempts = 0; \
const restoreMarket = () => { \
let saved = null; \
try { saved = sessionStorage.getItem(MARKET_VIEW); } catch {} \
if (saved !== '1') return; \
const button = document.querySelector('[aria-label=\"插件市场\"]'); \
if (button instanceof HTMLElement) { \
try { sessionStorage.removeItem(MARKET_VIEW); } catch {} \
button.click(); \
return; \
} \
if (++restoreAttempts < 120) setTimeout(restoreMarket, 250); \
}; \
restoreMarket(); \
let started = false; \
let attempts = 0; \
const start = () => { \
const boot = globalThis.__DSH_BOOT__; \
if (!boot || typeof boot.rev !== 'string') { if (++attempts < 240) setTimeout(start, 250); return; } \
if (started) return; \
started = true; \
const initial = boot.rev; \
let reloading = false; \
const check = async () => { \
if (reloading) return; \
try { \
const response = await fetch('/api/boot-revision', { cache: 'no-store', credentials: 'same-origin' }); \
if (!response.ok) return; \
const value = await response.json(); \
if (value && typeof value.rev === 'string' && value.rev !== initial) { \
reloading = true; \
try { if (marketOpen()) sessionStorage.setItem(MARKET_VIEW, '1'); } catch {} \
location.reload(); \
} \
} catch {} \
}; \
setInterval(check, 3000); \
}; \
start(); \
})();"
        .to_owned()
}

/// The script that fixes the Linux terminal font and draws its cursor as a line.
///
/// The sidebar terminal appends its built-in `ui-monospace` stack to the theme
/// font, and Linux fontconfig resolves that name to a proportional CJK face, so
/// xterm's canvas metrics produce letter-spaced output and an oversized cell.
/// The boot body variable makes the theme's first paint use the generic
/// `monospace` face, which is the system's real monospace family; a user font
/// choice still arrives through the theme snapshot after mount. The CSS draws
/// the shipped block cursor as a 1px bar and keeps the cell's own colors, so the
/// character under the cursor stays readable. Both are scoped to
/// `html[data-platform="linux"]`.
#[must_use]
pub fn terminal_appearance_script() -> String {
    const CSS: &str = "html[data-platform=\"linux\"] .xterm .xterm-rows .xterm-cursor.xterm-cursor-block,html[data-platform=\"linux\"] .xterm .xterm-rows .xterm-cursor.xterm-cursor-outline{background-color:var(--terminal-cursor-cell-background,transparent) !important;color:var(--terminal-cursor-cell-foreground,currentColor) !important;outline:none !important;animation:none !important;box-shadow:inset 1px 0 0 var(--terminal-cursor,currentColor) !important}";
    format!(
        "(() => {{ \
const setTerminalFont = () => {{ \
if (!document.body) return false; \
document.body.style.setProperty('--dsh-font-family-terminal', {}); \
return true; \
}}; \
if (!setTerminalFont()) {{ \
const observer = new MutationObserver(() => {{ if (setTerminalFont()) observer.disconnect(); }}); \
observer.observe(document, {{ childList: true, subtree: true }}); \
}} \
const css = {}; \
const install = () => {{ \
if (document.getElementById({})) return; \
const root = document.head || document.documentElement; \
if (!root) return; \
const style = document.createElement('style'); \
style.id = {}; \
style.textContent = css; \
root.appendChild(style); \
}}; \
if (!install()) window.addEventListener('DOMContentLoaded', install, {{ once: true }}); }})();",
        js_string("monospace"),
        js_string(CSS),
        js_string(TERMINAL_APPEARANCE_STYLE_ID),
        js_string(TERMINAL_APPEARANCE_STYLE_ID)
    )
}

/// The script that marks `<html data-platform>` the way `markDocumentPlatform`
/// does.
#[must_use]
pub fn platform_marker_script(platform: &str) -> String {
    format!(
        "(() => {{ const mark = () => {{ const root = document.documentElement; if (root) root.dataset.platform = {}; }}; \
if (document.documentElement) mark(); else window.addEventListener('DOMContentLoaded', mark, {{ once: true }}); }})();",
        js_string(platform)
    )
}

/// The script that mirrors the fullscreen state onto `<html data-fullscreen>`
/// the way `syncWindowFullscreen` does.
#[must_use]
pub fn fullscreen_script(fullscreen: bool) -> String {
    if fullscreen {
        "(() => { const root = document.documentElement; if (root) root.dataset.fullscreen = 'true'; })();"
            .to_owned()
    } else {
        "(() => { const root = document.documentElement; if (root) delete root.dataset.fullscreen; })();"
            .to_owned()
    }
}

/// The script that publishes the Windows title-bar clearance the way
/// `preload-windows.ts` does.
#[must_use]
pub fn windows_metrics_script(height: u32) -> String {
    format!(
        "(() => {{ const root = document.documentElement; if (root) root.style.setProperty('{}', '{}px'); }})();",
        crate::native::theme::WINDOWS_TITLEBAR_HEIGHT_PROPERTY,
        height
    )
}

/// The script that installs `__DSH_DIRECTORY_PICKER__` only when the shell's
/// IPC is reachable from this document.
///
/// A document that cannot invoke the shell keeps the global absent, so the
/// client falls back to its own host-backed picker instead of calling a
/// function that always fails.
#[must_use]
pub fn directory_picker_script(command: &str) -> String {
    format!(
        "(() => {{ const tauri = globalThis.__TAURI__; \
if (!tauri || !tauri.core || typeof tauri.core.invoke !== 'function') return; \
globalThis.{DIRECTORY_PICKER_GLOBAL} = {{ pick: () => tauri.core.invoke({}) }}; }})();",
        js_string(command)
    )
}

/// The script that installs `__DSH_HOST_PATHS__` over the shell's drop paths.
#[must_use]
pub fn host_paths_script() -> String {
    format!(
        "(() => {{ globalThis.{HOST_PATHS_GLOBAL} = {{ pathFor: (file) => (file && typeof file.__dshPath === 'string' ? file.__dshPath : '') }}; }})();"
    )
}

/// Quote one JavaScript string literal.
#[must_use]
fn js_string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\u{2028}' => quoted.push_str("\\u2028"),
            '\u{2029}' => quoted.push_str("\\u2029"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// Inject the Linux client-side titlebar.
///
/// The window is frameless on Linux, so the native title and application menu
/// are gone. This bar supplies the drag region and custom minimize, maximize
/// and close controls backed by the same `dshDesktop.window` commands the
/// native controls used.
#[must_use]
pub fn custom_titlebar_script() -> String {
    r#"(() => {
  const install = () => {
    if (document.getElementById('dsh-custom-titlebar') !== null) return;
    const style = document.createElement('style');
    style.id = 'dsh-custom-titlebar-style';
    style.textContent = `
      :root { --dsh-linux-titlebar-height: 36px; }
      body { padding-top: var(--dsh-linux-titlebar-height) !important; box-sizing: border-box !important; }
      #dsh-custom-titlebar { position: fixed; top: 0; left: 0; right: 0; height: var(--dsh-linux-titlebar-height); display: flex; align-items: stretch; z-index: 2147483647; box-sizing: border-box; background: var(--dsw-alias-bg-layer-1, rgba(18, 22, 32, 0.94)); color: var(--dsw-alias-label-primary, #e5e7eb); border-bottom: 1px solid var(--dsw-alias-border-l2, rgba(128, 128, 128, 0.25)); user-select: none; -webkit-user-select: none; font: 12px/1 system-ui, sans-serif; }
      #dsh-custom-titlebar .dsh-titlebar-drag { flex: 1; height: 100%; -webkit-app-region: drag; }
      #dsh-custom-titlebar button { -webkit-app-region: no-drag; }
      #dsh-custom-titlebar .dsh-titlebar-buttons { display: flex; align-items: center; height: 100%; padding-right: 6px; gap: 2px; }
      #dsh-custom-titlebar button { width: 36px; height: 26px; border: 0; border-radius: 6px; background: transparent; color: inherit; display: grid; place-items: center; padding: 0; font-size: 15px; line-height: 1; cursor: default; }
      #dsh-custom-titlebar button:hover { background: rgba(128, 128, 128, 0.18); }
      #dsh-custom-titlebar button[data-action="close"]:hover { background: #e81123; color: #ffffff; }
    `;
    document.head.appendChild(style);
    const bar = document.createElement('div');
    bar.id = 'dsh-custom-titlebar';
    bar.setAttribute('data-tauri-drag-region', '');
    const drag = document.createElement('div');
    drag.className = 'dsh-titlebar-drag';
    drag.setAttribute('data-tauri-drag-region', '');
    const buttons = document.createElement('div');
    buttons.className = 'dsh-titlebar-buttons';
    const make = (action, label, glyph) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.dataset.action = action;
      button.setAttribute('aria-label', label);
      button.title = label;
      button.textContent = glyph;
      buttons.appendChild(button);
      return button;
    };
    const minimize = make('minimize', '最小化', '—');
    const maximize = make('maximize', '最大化', '□');
    const close = make('close', '关闭', '×');
    bar.append(drag, buttons);
    document.body.appendChild(bar);
    const windowApi = globalThis.dshDesktop && globalThis.dshDesktop.window;
    const call = (name) => {
      try {
        return windowApi && typeof windowApi[name] === 'function' ? windowApi[name]() : undefined;
      } catch {
        return undefined;
      }
    };
    const callAsync = async (name) => {
      try {
        return windowApi && typeof windowApi[name] === 'function' ? await windowApi[name]() : undefined;
      } catch {
        return undefined;
      }
    };
    minimize.addEventListener('click', (event) => { event.stopPropagation(); call('minimize'); });
    maximize.addEventListener('click', (event) => { event.stopPropagation(); call('toggleMaximize'); });
    close.addEventListener('click', (event) => { event.stopPropagation(); call('close'); });
    drag.addEventListener('mousedown', (event) => {
      if (event.button !== 0 || event.detail > 1) return;
      // The native data-tauri-drag-region handler moves the window. A
      // maximized window cannot be moved by the compositor, so restore it and
      // let the next drag move the now-normal window.
      if (windowApi && typeof windowApi.isMaximized === 'function') {
        void Promise.resolve(windowApi.isMaximized()).then((maximized) => {
          if (maximized === true) call('toggleMaximize');
        }).catch(() => {});
      }
    });
    drag.addEventListener('dblclick', () => call('toggleMaximize'));
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', install); else install();
})();"#
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_the_recorded_boot_reply() {
        let reply = boot_reply(Some("http://127.0.0.1:3080/"), Vec::new()).expect("ready host");
        assert_eq!(reply.stream_base_url, "http://127.0.0.1:3080");
        assert!(reply.injections.is_empty());
    }

    #[test]
    fn refuses_the_boot_handshake_before_the_host_exists() {
        assert_eq!(
            boot_reply(None, Vec::new()).unwrap_err(),
            "Desktop Host is unavailable"
        );
        assert_eq!(
            boot_reply(Some("not a url"), Vec::new()).unwrap_err(),
            "Desktop Host is unavailable"
        );
    }

    #[test]
    fn accepts_a_startup_failure_only_from_the_primary_frame() {
        assert_eq!(
            boot_failure(Some(&json!("plugin failed")), true),
            Ok("plugin failed".to_owned())
        );
        assert_eq!(
            boot_failure(Some(&json!("plugin failed")), false).unwrap_err(),
            "dsh desktop: rejected startup failure from a non-primary frame"
        );
        for message in [None, Some(json!(7)), Some(json!(null))] {
            assert_eq!(
                boot_failure(message.as_ref(), true).unwrap_err(),
                "dsh desktop: startup failure must be text"
            );
        }
    }

    #[test]
    fn installs_the_desktop_keyboard_capability() {
        let script = desktop_api_script();
        assert!(script.contains("globalThis.dshDesktop"));
        assert!(script.contains("keyboard"));
        assert!(script.contains("closeWindow"));
        assert!(script.contains("globalThis.__TAURI__"));
        assert!(script.contains("open_external"));
        assert!(script.contains("api.windowOpen"));
        assert!(script.contains("globalThis.open"));
        assert!(script.contains("device_info"));
        assert!(script.contains("clipboard_read"));
        assert!(script.contains("window_state"));
        assert!(script.contains("window_toggle_maximize"));
        assert!(script.contains("window_is_maximized"));
        assert!(script.contains("window_start_dragging"));
        assert!(script.contains("window_set_fullscreen"));
        assert!(script.contains("shortcuts_get"));
        assert!(script.contains("shortcuts_edit"));
        assert!(script.contains("shortcuts_recording"));
        assert!(script.contains("__DSH_DESKTOP_SHORTCUT_STATE__"));
        assert!(script.contains("reply.snapshot"));
        assert!(script.contains("reply.result"));
        assert!(script.contains("shared.keys"));
        assert!(!script.contains("tauri.event.listen"));
    }

    #[test]
    fn the_windows_keyboard_bridge_uses_the_native_event_and_a_dom_fallback() {
        let script = windows_keyboard_script();
        assert!(script.contains("tauri.event.listen"));
        assert!(script.contains("dsh-desktop:shortcuts-input"));
        assert!(script.contains("shortcuts_close_window"));
        assert!(script.contains("addEventListener('keydown'"));
        assert!(script.contains("addEventListener('keyup'"));
        assert!(script.contains("__DSH_DESKTOP_SHORTCUT_STATE__"));
        assert!(script.contains("secondCode"));
        assert!(script.contains("consumed.get(code) === 'press'"));
    }

    #[test]
    fn installs_the_onboarding_bridge() {
        let script = onboarding_script();
        assert!(script.contains("globalThis.dshOnboarding"));
        assert!(script.contains("set_onboarding_active"));
        assert!(script.contains("onboarding_has_api_key"));
    }

    #[test]
    fn marks_the_document_platform() {
        assert_eq!(
            platform_marker_script("win32"),
            "(() => { const mark = () => { const root = document.documentElement; if (root) root.dataset.platform = \"win32\"; }; if (document.documentElement) mark(); else window.addEventListener('DOMContentLoaded', mark, { once: true }); })();"
        );
    }

    #[test]
    fn dismisses_the_host_release_prompt() {
        let script = release_prompt_dismiss_script();
        assert!(script.contains("data-modal-autofocus"));
        assert!(script.contains("暂不刷新"));
        assert!(script.contains("MutationObserver"));
        assert!(script.contains("button.click()"));
    }

    #[test]
    fn reloads_the_page_when_the_boot_graph_changes() {
        let script = client_module_reload_script();
        assert!(script.contains("__DSH_BOOT__"));
        assert!(script.contains("/api/boot-revision"));
        assert!(script.contains("location.reload()"));
        assert!(script.contains("setInterval"));
        assert!(script.contains("dsh.reloadView.plugin-market"));
        assert!(script.contains("发现社区为 DeepSeek Harness 开发的插件"));
        assert!(script.contains("restoreMarket"));
        assert!(script.contains("button.click()"));
    }

    #[test]
    fn draws_the_linux_terminal_cursor_as_a_line() {
        let script = terminal_appearance_script();
        assert!(script.contains(TERMINAL_APPEARANCE_STYLE_ID));
        assert!(script.contains("data-platform=\\\"linux\\\""));
        assert!(script.contains("--dsh-font-family-terminal"));
        assert!(script.contains("monospace"));
        assert!(script.contains("xterm-cursor-block"));
        assert!(script.contains("xterm-cursor-outline"));
        assert!(script.contains("box-shadow:inset 1px 0 0"));
        assert!(script.contains("!important"));
        assert!(script.contains("DOMContentLoaded"));
    }

    #[test]
    fn mirrors_the_fullscreen_state() {
        assert!(fullscreen_script(true).contains("root.dataset.fullscreen = 'true'"));
        assert!(fullscreen_script(false).contains("delete root.dataset.fullscreen"));
    }

    #[test]
    fn publishes_the_windows_titlebar_clearance() {
        let script = windows_metrics_script(40);
        assert!(script.contains("--dsh-windows-titlebar-height"));
        assert!(script.contains("'40px'"));
    }

    #[test]
    fn installs_the_picker_only_where_the_shell_ipc_exists() {
        let script = directory_picker_script("directory_pick");
        assert!(script.contains("if (!tauri || !tauri.core"));
        assert!(script.contains("globalThis.__DSH_DIRECTORY_PICKER__"));
        assert!(script.contains("tauri.core.invoke(\"directory_pick\")"));
    }

    #[test]
    fn installs_the_linux_custom_titlebar() {
        let script = custom_titlebar_script();
        assert!(script.contains("dsh-custom-titlebar"));
        assert!(script.contains("data-tauri-drag-region"));
        assert!(script.contains("isMaximized"));
        assert!(script.contains("mousedown"));
        assert!(script.contains("minimize"));
        assert!(script.contains("toggleMaximize"));
        assert!(script.contains("close"));
        assert!(script.contains("DOMContentLoaded"));
    }

    #[test]
    fn escapes_a_quoted_literal() {
        assert_eq!(js_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert_eq!(js_string("测试"), "\"测试\"");
    }
}
