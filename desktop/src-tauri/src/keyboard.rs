//! The process-wide shortcut router shared by the Tauri commands.
//!
//! The decision logic lives in `dsh_desktop::native::keyboard`; this module owns
//! the single router instance for the Linux webview.

use std::sync::{Mutex, MutexGuard, OnceLock};

use dsh_desktop::native::keyboard::{KeyEvent, KeyOutcome, Router};
use serde_json::Value;

static RUNTIME: OnceLock<Mutex<Router>> = OnceLock::new();

fn router() -> MutexGuard<'static, Router> {
    RUNTIME
        .get_or_init(|| Mutex::new(Router::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Install the effective key set for one snapshot revision.
pub fn set_active(snapshot: &Value, keys: &[String]) {
    let revision = snapshot
        .get("revision")
        .and_then(Value::as_str)
        .map(str::to_owned);
    router().set_bindings(revision, keys.to_vec());
}

/// Record whether the shortcut recorder owns the keyboard.
pub fn set_recording(active: bool) {
    router().set_recording(active);
}

/// Drop the keys held across a focus loss or window teardown.
pub fn reset() {
    router().reset();
}

/// Forget every binding and recording flag for a rebuilt window.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn reset_all() {
    router().reset_all();
}

/// Route one physical key event.
#[must_use]
#[cfg_attr(not(windows), allow(dead_code))]
pub fn dispatch(event: KeyEvent) -> KeyOutcome {
    router().route(event)
}

/// Whether `revision` may close the window.
#[must_use]
pub fn allows_close(revision: &str) -> bool {
    router().accepts_close(revision)
}
