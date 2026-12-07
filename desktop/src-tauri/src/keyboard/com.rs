//! WebView2 `AcceleratorKeyPressed` collection for the Windows keyboard bridge.
//!
//! This module is the Tauri shell's only `unsafe` code: WebView2 and
//! `GetKeyState` are raw COM/Win32 calls. The handler runs synchronously on the
//! UI thread and blocks the browser process, so it only reads the event, routes
//! it, marks it handled, and emits the client input; it never runs blocking
//! work.

use dsh_desktop::native::keyboard::{KeyEvent, Modifiers, physical_code};
use tauri::{AppHandle, Emitter};
use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP,
    COREWEBVIEW2_PHYSICAL_KEY_STATUS, ICoreWebView2AcceleratorKeyPressedEventArgs,
    ICoreWebView2Controller,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};

/// The client event the preload forwards to the shortcut service.
const INPUT_EVENT: &str = "dsh-desktop:shortcuts-input";

/// Register the accelerator handler on one controller.
///
/// The controller keeps the registered handler alive until the window is
/// destroyed, so the callback stays valid for the window's lifetime.
pub fn install(controller: ICoreWebView2Controller, app: AppHandle) {
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_controller, args| {
        if let Some(args) = args {
            handle(&args, &app);
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        if let Err(error) = controller.add_AcceleratorKeyPressed(&handler, &mut token) {
            eprintln!("dsh desktop: keyboard accelerator hook failed: {error}");
        }
    }
}

fn handle(args: &ICoreWebView2AcceleratorKeyPressedEventArgs, app: &AppHandle) {
    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
    let mut virtual_key = 0u32;
    let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
    unsafe {
        if args.KeyEventKind(&mut kind).is_err()
            || args.VirtualKey(&mut virtual_key).is_err()
            || args.PhysicalKeyStatus(&mut status).is_err()
        {
            return;
        }
    }
    let pressed = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
        || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
    let released = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP
        || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP;
    if !pressed && !released {
        return;
    }
    let Some(code) = physical_code(virtual_key, status.ScanCode, status.IsExtendedKey.as_bool())
    else {
        return;
    };
    let event = KeyEvent {
        code,
        pressed,
        repeat: pressed && status.WasKeyDown.as_bool(),
        modifiers: modifiers(),
    };
    let outcome = crate::keyboard::dispatch(event);
    if outcome.handled {
        unsafe {
            let _ = args.SetHandled(true);
        }
    }
    if let Some(input) = outcome.input
        && let Ok(payload) = serde_json::to_value(&input)
    {
        let _ = app.emit_to(crate::shell::MAIN_WINDOW, INPUT_EVENT, payload);
    }
}

/// Read the held modifiers from the operating system.
fn modifiers() -> Modifiers {
    Modifiers {
        control: key_down(VK_CONTROL.0 as i32),
        alt: key_down(VK_MENU.0 as i32),
        shift: key_down(VK_SHIFT.0 as i32),
        meta: key_down(VK_LWIN.0 as i32) || key_down(VK_RWIN.0 as i32),
    }
}

fn key_down(virtual_key: i32) -> bool {
    unsafe { GetKeyState(virtual_key) < 0 }
}
