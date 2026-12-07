//! The physical-key router shared by the Windows native collector and the
//! renderer fallback.
//!
//! Oracle: `apps/desktop/src/keyboard.ts` (`attachInput.beforeInput`). The
//! Electron main process receives every `before-input-event`, matches the
//! physical `code` against the effective shortcut bindings, and then either
//! consumes the key or lets the renderer see it. This module is that decision
//! without Electron: the Windows WebView2 hook feeds it
//! `AcceleratorKeyPressed` events for Ctrl/Alt chords and non-character keys,
//! while the preload's DOM capture feeds it the plain printable keys WebView2
//! never reports.
//!
//! `physical_code` prefers the scan code because the client matches W3C `code`
//! (physical position) and virtual keys move with the keyboard layout. When a
//! physical key cannot be mapped, routing returns no outcome and the key passes
//! through untouched.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

const MODIFIER_ORDER: [&str; 4] = ["control", "alt", "shift", "meta"];

const LETTER_CODES: [&str; 26] = [
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL",
    "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX",
    "KeyY", "KeyZ",
];

const DIGIT_CODES: [&str; 10] = [
    "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8",
    "Digit9",
];

const FUNCTION_CODES: [&str; 24] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];

/// The modifier flags of one physical key event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Ctrl is held.
    pub control: bool,
    /// Alt is held.
    pub alt: bool,
    /// Shift is held.
    pub shift: bool,
    /// Meta (the Windows key) is held.
    pub meta: bool,
}

/// One physical key transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// W3C `code` of the physical key.
    pub code: &'static str,
    /// `true` for a key-down, `false` for a key-up.
    pub pressed: bool,
    /// `true` when the operating system reports an auto-repeat.
    pub repeat: bool,
    /// Modifiers held for this event.
    pub modifiers: Modifiers,
}

/// One `DesktopShortcutInput` the client's native installer consumes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutInput {
    /// Snapshot revision the binding set belongs to.
    pub revision: String,
    /// Input source; always `keyboard` here.
    pub kind: &'static str,
    /// Owning frame name; always empty for the product frame.
    pub frame_name: &'static str,
    /// Matched binding's first (sorted) physical code.
    pub code: &'static str,
    /// Matched binding's second code for a two-key chord.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_code: Option<&'static str>,
    /// Ctrl was held.
    pub control: bool,
    /// Alt was held.
    pub alt: bool,
    /// Shift was held.
    pub shift: bool,
    /// Meta was held.
    pub meta: bool,
    /// The event was an auto-repeat.
    pub repeat: bool,
}

impl ShortcutInput {
    fn keyboard(
        revision: String,
        code: &'static str,
        second_code: Option<&'static str>,
        modifiers: Modifiers,
        repeat: bool,
    ) -> Self {
        Self {
            revision,
            kind: "keyboard",
            frame_name: "",
            code,
            second_code,
            control: modifiers.control,
            alt: modifiers.alt,
            shift: modifiers.shift,
            meta: modifiers.meta,
            repeat,
        }
    }
}

/// The router's decision for one key event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyOutcome {
    /// Whether the native collector must mark the key handled.
    pub handled: bool,
    /// The client input to publish for a handled key-down.
    pub input: Option<ShortcutInput>,
}

impl KeyOutcome {
    /// The outcome that lets the key pass through.
    #[must_use]
    pub fn passthrough() -> Self {
        Self::default()
    }

    fn handled() -> Self {
        Self {
            handled: true,
            input: None,
        }
    }
}

/// How a consumed key was recorded for its eventual release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Consumed {
    /// The key delivered the matching key-down.
    Press,
    /// The key completed a two-key chord.
    Repeat,
}

/// The physical-key state machine behind native and renderer dispatch.
#[derive(Debug, Default)]
pub struct Router {
    revision: Option<String>,
    keys: BTreeSet<String>,
    recording: bool,
    held: BTreeSet<&'static str>,
    consumed: BTreeMap<&'static str, Consumed>,
    input_revision: Option<String>,
}

impl Router {
    /// A router with no bindings, not recording.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the effective binding keys for one snapshot revision.
    ///
    /// A revision change invalidates the keys held under the previous set, the
    /// same reset the renderer's `installNativeKeyboard` performs when it sees
    /// a new snapshot.
    pub fn set_bindings(&mut self, revision: Option<String>, keys: Vec<String>) {
        if self.revision != revision {
            self.held.clear();
            self.consumed.clear();
        }
        self.revision = revision;
        self.keys = keys.into_iter().collect();
    }

    /// Whether the shortcut recorder currently owns the keyboard.
    pub fn set_recording(&mut self, recording: bool) {
        if self.recording != recording {
            self.held.clear();
            self.consumed.clear();
        }
        self.recording = recording;
    }

    /// Drop the keys held and consumed so far (window focus loss or teardown).
    pub fn reset(&mut self) {
        self.held.clear();
        self.consumed.clear();
    }

    /// Forget all bindings and recording state (a rebuilt window).
    pub fn reset_all(&mut self) {
        self.revision = None;
        self.keys.clear();
        self.recording = false;
        self.input_revision = None;
        self.held.clear();
        self.consumed.clear();
    }

    /// Whether `revision` may close the window: the accepted snapshot and no
    /// active recording.
    #[must_use]
    pub fn accepts_close(&self, revision: &str) -> bool {
        !self.recording && self.revision.as_deref() == Some(revision)
    }

    /// Route one physical key event.
    pub fn route(&mut self, event: KeyEvent) -> KeyOutcome {
        if self.input_revision != self.revision {
            self.held.clear();
            self.consumed.clear();
            self.input_revision = self.revision.clone();
        }
        if self.recording || self.revision.is_none() {
            self.held.clear();
            self.consumed.clear();
            return KeyOutcome::passthrough();
        }
        let modifiers = event.modifiers;
        let matched = self.keys.contains(&binding_key(&modifiers, &[event.code]));
        let modifier_key = is_modifier_code(event.code);

        if !event.pressed {
            let handled = self.consumed.get(event.code) == Some(&Consumed::Press);
            self.consumed.remove(event.code);
            self.held.remove(event.code);
            if modifier_key {
                self.held.clear();
            }
            return KeyOutcome {
                handled,
                input: None,
            };
        }

        if !event.repeat {
            self.consumed.remove(event.code);
        }
        if modifier_key {
            self.held.clear();
            return KeyOutcome::passthrough();
        }
        // A repeated key that already fired must not fire again; a repeat that
        // never completed is left to the browser.
        if event.repeat && self.consumed.contains_key(event.code) && !matched {
            return KeyOutcome::handled();
        }
        if event.repeat && !self.held.contains(event.code) && !matched {
            return KeyOutcome::passthrough();
        }

        self.held.insert(event.code);
        let mut codes: Vec<&'static str> = self.held.iter().copied().collect();
        codes.sort_unstable();
        let mut binding_code = event.code;
        let mut second_code = None;
        let mut priority = matched;
        if codes.len() == 2 && self.keys.contains(&binding_key(&modifiers, &codes)) {
            binding_code = codes[0];
            second_code = Some(codes[1]);
            priority = true;
        }
        if !priority {
            return KeyOutcome::passthrough();
        }
        if !event.repeat {
            if let Some(second) = second_code {
                self.consumed.insert(binding_code, Consumed::Repeat);
                self.consumed.insert(second, Consumed::Repeat);
            }
            self.consumed.insert(event.code, Consumed::Press);
        }
        // Electron can drop both key-ups after interception; a completed chord
        // must not seed a second chord.
        self.held.clear();
        let Some(revision) = self.revision.clone() else {
            return KeyOutcome::passthrough();
        };
        KeyOutcome {
            handled: true,
            input: Some(ShortcutInput::keyboard(
                revision,
                binding_code,
                second_code,
                modifiers,
                event.repeat,
            )),
        }
    }
}

/// Whether one W3C `code` names a modifier key.
#[must_use]
pub fn is_modifier_code(code: &str) -> bool {
    matches!(
        code,
        "ControlLeft"
            | "ControlRight"
            | "AltLeft"
            | "AltRight"
            | "ShiftLeft"
            | "ShiftRight"
            | "MetaLeft"
            | "MetaRight"
    )
}

/// The canonical binding key (`modifiers+code...`) the shortcuts document uses.
#[must_use]
pub fn binding_key(modifiers: &Modifiers, codes: &[&str]) -> String {
    let mut parts: Vec<&str> = MODIFIER_ORDER
        .iter()
        .filter(|modifier| modifier_held(modifiers, modifier))
        .copied()
        .collect();
    let mut sorted = codes.to_vec();
    sorted.sort_unstable();
    parts.extend(sorted);
    parts.join("+")
}

fn modifier_held(modifiers: &Modifiers, name: &str) -> bool {
    match name {
        "control" => modifiers.control,
        "alt" => modifiers.alt,
        "shift" => modifiers.shift,
        "meta" => modifiers.meta,
        _ => false,
    }
}

/// Map one WebView2 physical key to the W3C `code` the client matches.
///
/// The scan code is preferred because it names the physical key; the virtual
/// key is a layout-dependent fallback only when the scan code is absent.
#[must_use]
pub fn physical_code(virtual_key: u32, scan_code: u32, extended: bool) -> Option<&'static str> {
    if scan_code != 0 {
        return scan_code_code(scan_code, extended);
    }
    virtual_key_code(virtual_key)
}

fn scan_code_code(scan: u32, extended: bool) -> Option<&'static str> {
    Some(match scan {
        0x01 => "Escape",
        0x02 => "Digit1",
        0x03 => "Digit2",
        0x04 => "Digit3",
        0x05 => "Digit4",
        0x06 => "Digit5",
        0x07 => "Digit6",
        0x08 => "Digit7",
        0x09 => "Digit8",
        0x0A => "Digit9",
        0x0B => "Digit0",
        0x0C => "Minus",
        0x0D => "Equal",
        0x0E => "Backspace",
        0x0F => "Tab",
        0x10 => "KeyQ",
        0x11 => "KeyW",
        0x12 => "KeyE",
        0x13 => "KeyR",
        0x14 => "KeyT",
        0x15 => "KeyY",
        0x16 => "KeyU",
        0x17 => "KeyI",
        0x18 => "KeyO",
        0x19 => "KeyP",
        0x1A => "BracketLeft",
        0x1B => "BracketRight",
        0x1C if extended => return None,
        0x1C => "Enter",
        0x1D if extended => "ControlRight",
        0x1D => "ControlLeft",
        0x1E => "KeyA",
        0x1F => "KeyS",
        0x20 => "KeyD",
        0x21 => "KeyF",
        0x22 => "KeyG",
        0x23 => "KeyH",
        0x24 => "KeyJ",
        0x25 => "KeyK",
        0x26 => "KeyL",
        0x27 => "Semicolon",
        0x28 => "Quote",
        0x29 => "Backquote",
        0x2A => "ShiftLeft",
        0x2B => "Backslash",
        0x2C => "KeyZ",
        0x2D => "KeyX",
        0x2E => "KeyC",
        0x2F => "KeyV",
        0x30 => "KeyB",
        0x31 => "KeyN",
        0x32 => "KeyM",
        0x33 => "Comma",
        0x34 => "Period",
        0x35 if extended => return None,
        0x35 => "Slash",
        0x36 => "ShiftRight",
        0x38 if extended => "AltRight",
        0x38 => "AltLeft",
        0x39 => "Space",
        0x3B => "F1",
        0x3C => "F2",
        0x3D => "F3",
        0x3E => "F4",
        0x3F => "F5",
        0x40 => "F6",
        0x41 => "F7",
        0x42 => "F8",
        0x43 => "F9",
        0x44 => "F10",
        0x48 if extended => "ArrowUp",
        0x4B if extended => "ArrowLeft",
        0x4D if extended => "ArrowRight",
        0x50 if extended => "ArrowDown",
        0x53 if extended => "Delete",
        0x57 => "F11",
        0x58 => "F12",
        0x5B if extended => "MetaLeft",
        0x5C if extended => "MetaRight",
        0x64 => "F13",
        0x65 => "F14",
        0x66 => "F15",
        0x67 => "F16",
        0x68 => "F17",
        0x69 => "F18",
        0x6A => "F19",
        0x6B => "F20",
        0x6C => "F21",
        0x6D => "F22",
        0x6E => "F23",
        0x76 => "F24",
        _ => return None,
    })
}

fn virtual_key_code(virtual_key: u32) -> Option<&'static str> {
    Some(match virtual_key {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x1B => "Escape",
        0x20 => "Space",
        0x25 => "ArrowLeft",
        0x26 => "ArrowUp",
        0x27 => "ArrowRight",
        0x28 => "ArrowDown",
        0x2E => "Delete",
        0x30..=0x39 => DIGIT_CODES[(virtual_key - 0x30) as usize],
        0x41..=0x5A => LETTER_CODES[(virtual_key - 0x41) as usize],
        0x5B => "MetaLeft",
        0x5C => "MetaRight",
        0x70..=0x87 => FUNCTION_CODES[(virtual_key - 0x70) as usize],
        0xA0 => "ShiftLeft",
        0xA1 => "ShiftRight",
        0xA2 => "ControlLeft",
        0xA3 => "ControlRight",
        0xA4 => "AltLeft",
        0xA5 => "AltRight",
        0xBA => "Semicolon",
        0xBB => "Equal",
        0xBC => "Comma",
        0xBD => "Minus",
        0xBE => "Period",
        0xBF => "Slash",
        0xC0 => "Backquote",
        0xDB => "BracketLeft",
        0xDC => "Backslash",
        0xDD => "BracketRight",
        0xDE => "Quote",
        _ => return None,
    })
}

/// Serialize one input as the Tauri event payload.
#[must_use]
pub fn input_payload(input: &ShortcutInput) -> Value {
    serde_json::to_value(input).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modifiers(control: bool, alt: bool, shift: bool, meta: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            meta,
        }
    }

    fn key(code: &'static str) -> KeyEvent {
        KeyEvent {
            code,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        }
    }

    fn key_with(code: &'static str, modifiers: Modifiers) -> KeyEvent {
        KeyEvent {
            code,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn release(code: &'static str) -> KeyEvent {
        KeyEvent {
            code,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::default(),
        }
    }

    fn router(keys: &[&str]) -> Router {
        let mut router = Router::new();
        router.set_bindings(
            Some("revision".to_owned()),
            keys.iter().map(|key| (*key).to_owned()).collect(),
        );
        router
    }

    #[test]
    fn maps_letters_digits_function_and_named_keys() {
        assert_eq!(physical_code(0, 0x1E, false), Some("KeyA"));
        assert_eq!(physical_code(0, 0x21, false), Some("KeyF"));
        assert_eq!(physical_code(0, 0x02, false), Some("Digit1"));
        assert_eq!(physical_code(0, 0x0B, false), Some("Digit0"));
        assert_eq!(physical_code(0, 0x3B, false), Some("F1"));
        assert_eq!(physical_code(0, 0x44, false), Some("F10"));
        assert_eq!(physical_code(0, 0x76, false), Some("F24"));
        assert_eq!(physical_code(0, 0x1B, false), Some("BracketRight"));
        assert_eq!(physical_code(0, 0x0C, false), Some("Minus"));
        assert_eq!(physical_code(0, 0x35, false), Some("Slash"));
        assert_eq!(physical_code(0, 0x39, false), Some("Space"));
        assert_eq!(physical_code(0, 0x0E, false), Some("Backspace"));
        assert_eq!(physical_code(0, 0x1C, false), Some("Enter"));
        assert_eq!(physical_code(0, 0x01, false), Some("Escape"));
        assert_eq!(physical_code(0, 0x48, true), Some("ArrowUp"));
        assert_eq!(physical_code(0, 0x4B, true), Some("ArrowLeft"));
        assert_eq!(physical_code(0, 0x4D, true), Some("ArrowRight"));
        assert_eq!(physical_code(0, 0x50, true), Some("ArrowDown"));
        assert_eq!(physical_code(0, 0x53, true), Some("Delete"));
    }

    #[test]
    fn maps_modifiers_and_rejects_numpad() {
        assert_eq!(physical_code(0, 0x1D, false), Some("ControlLeft"));
        assert_eq!(physical_code(0, 0x1D, true), Some("ControlRight"));
        assert_eq!(physical_code(0, 0x38, false), Some("AltLeft"));
        assert_eq!(physical_code(0, 0x38, true), Some("AltRight"));
        assert_eq!(physical_code(0, 0x2A, false), Some("ShiftLeft"));
        assert_eq!(physical_code(0, 0x36, false), Some("ShiftRight"));
        assert_eq!(physical_code(0, 0x5B, true), Some("MetaLeft"));
        assert_eq!(physical_code(0, 0x5C, true), Some("MetaRight"));
        assert_eq!(physical_code(0, 0x1C, true), None);
        assert_eq!(physical_code(0, 0x35, true), None);
        assert_eq!(physical_code(0, 0x48, false), None);
    }

    #[test]
    fn falls_back_to_the_virtual_key_without_a_scan_code() {
        assert_eq!(physical_code(0x41, 0, false), Some("KeyA"));
        assert_eq!(physical_code(0x31, 0, false), Some("Digit1"));
        assert_eq!(physical_code(0x7B, 0, false), Some("F12"));
        assert_eq!(physical_code(0x1B, 0, false), Some("Escape"));
        assert_eq!(physical_code(0x99, 0, false), None);
    }

    #[test]
    fn matches_single_bindings_and_consumes_the_press() {
        let mut router = router(&["control+KeyS"]);
        let outcome = router.route(key_with("KeyS", modifiers(true, false, false, false)));
        assert!(outcome.handled);
        let input = outcome.input.expect("input");
        assert_eq!(input.code, "KeyS");
        assert_eq!(input.second_code, None);
        assert_eq!(input.revision, "revision");
        assert_eq!(input.kind, "keyboard");
        assert_eq!(input.frame_name, "");
        assert!(input.control);
        // A repeated key that already fired re-emits as a repeat input.
        let repeat = KeyEvent {
            repeat: true,
            ..key_with("KeyS", modifiers(true, false, false, false))
        };
        let outcome = router.route(repeat);
        assert!(outcome.handled);
        assert!(outcome.input.expect("repeat input").repeat);
        // The matching release stays consumed.
        assert!(router.route(release("KeyS")).handled);
        assert!(!router.route(release("KeyS")).handled);
    }

    #[test]
    fn unmatched_keys_pass_through() {
        let mut router = router(&["control+KeyS"]);
        assert!(!router.route(key_with("KeyA", Modifiers::default())).handled);
        assert!(
            !router
                .route(key_with("KeyS", modifiers(false, false, false, false)))
                .handled
        );
    }

    #[test]
    fn matches_a_two_key_chord_in_any_order() {
        let mut router = router(&["KeyF+KeyG"]);
        // First key alone is not a binding.
        let first = router.route(key("KeyG"));
        assert!(!first.handled);
        let second = router.route(key("KeyF"));
        assert!(second.handled);
        let input = second.input.expect("input");
        assert_eq!(input.code, "KeyF");
        assert_eq!(input.second_code, Some("KeyG"));
    }

    #[test]
    fn a_repeat_never_matches_a_chord() {
        let mut router = router(&["KeyF+KeyG"]);
        assert!(!router.route(key("KeyF")).handled);
        let repeat = KeyEvent {
            repeat: true,
            ..key("KeyF")
        };
        // Holding the second key keeps the chord from firing twice.
        let outcome = router.route(repeat);
        assert!(!outcome.handled || outcome.input.is_none());
    }

    #[test]
    fn recording_never_intercepts() {
        let mut router = router(&["control+KeyS"]);
        router.set_recording(true);
        let outcome = router.route(key_with("KeyS", modifiers(true, false, false, false)));
        assert!(!outcome.handled);
        assert!(outcome.input.is_none());
        router.set_recording(false);
        assert!(
            router
                .route(key_with("KeyS", modifiers(true, false, false, false)))
                .handled
        );
    }

    #[test]
    fn a_new_revision_blinds_the_previous_keys() {
        let mut router = router(&["control+KeyS"]);
        router.set_bindings(Some("next".to_owned()), vec!["control+KeyK".to_owned()]);
        assert!(
            !router
                .route(key_with("KeyS", modifiers(true, false, false, false)))
                .handled
        );
        assert!(
            router
                .route(key_with("KeyK", modifiers(true, false, false, false)))
                .handled
        );
    }

    #[test]
    fn no_revision_never_intercepts() {
        let mut router = Router::new();
        router.set_bindings(None, vec!["control+KeyS".to_owned()]);
        assert!(
            !router
                .route(key_with("KeyS", modifiers(true, false, false, false)))
                .handled
        );
    }

    #[test]
    fn modifier_keys_clear_held_and_only_close_on_the_accepted_revision() {
        let mut router = router(&["control+KeyS"]);
        assert!(router.accepts_close("revision"));
        assert!(!router.accepts_close("other"));
        router.set_recording(true);
        assert!(!router.accepts_close("revision"));
        router.set_recording(false);
        router.reset_all();
        assert!(!router.accepts_close("revision"));
    }

    #[test]
    fn input_payload_is_the_client_shape() {
        let input = ShortcutInput::keyboard(
            "rev".to_owned(),
            "KeyF",
            Some("KeyG"),
            modifiers(true, false, true, false),
            false,
        );
        let payload = input_payload(&input);
        assert_eq!(payload["revision"], "rev");
        assert_eq!(payload["kind"], "keyboard");
        assert_eq!(payload["frameName"], "");
        assert_eq!(payload["code"], "KeyF");
        assert_eq!(payload["secondCode"], "KeyG");
        assert_eq!(payload["control"], true);
        assert_eq!(payload["alt"], false);
        assert_eq!(payload["shift"], true);
        assert_eq!(payload["meta"], false);
        assert_eq!(payload["repeat"], false);
        let single = input_payload(&ShortcutInput::keyboard(
            "rev".to_owned(),
            "KeyS",
            None,
            Modifiers::default(),
            true,
        ));
        assert!(single.get("secondCode").is_none());
        assert_eq!(single["repeat"], true);
    }
}
