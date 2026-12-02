//! The application window: its geometry, minimum sizes, and fullscreen marker.
//!
//! Oracle: `apps/desktop/src/main.ts`.
//!
//! * `createWindow` builds a 1280x820 window with a 520x600 minimum, initially
//!   hidden.
//! * `onboardingActive` raises the minimum to 960x600 while onboarding is
//!   running and widens a narrower window to 960, but never shrinks or resizes
//!   an already-wide window, and the size stays after onboarding completes
//!   (the minimum returns to 520x600).
//! * `windowFullscreen` mirrors the fullscreen state onto `<html
//!   data-fullscreen>`.
//!
//! Tauri does not restore a window's geometry from the operating system, so the
//! port persists it in the shell's own settings file. That persistence is the
//! one addition in this module: the oracle's fixed 1280x820 default and the
//! 520x600 minimum are preserved as the values a first launch uses, and a
//! stored geometry is clamped to the same minimums.

use serde_json::{Value, json};

/// Product name the window title uses.
pub const WINDOW_TITLE: &str = "DeepSeek Harness";

/// First-launch width (`createWindow`).
pub const DEFAULT_WIDTH: u32 = 1_280;

/// First-launch height (`createWindow`).
pub const DEFAULT_HEIGHT: u32 = 820;

/// Minimum width (`minWidth: 520`).
pub const MINIMUM_WIDTH: u32 = 520;

/// Minimum height (`minHeight: 600`).
pub const MINIMUM_HEIGHT: u32 = 600;

/// Onboarding minimum width (`window.setMinimumSize(active ? 960 : 520, 600)`).
pub const ONBOARDING_MINIMUM_WIDTH: u32 = 960;

/// Highest width or height a restored geometry may claim.
pub const MAXIMUM_EXTENT: u32 = 32_768;

/// File name of the persisted window geometry inside the shell's data
/// directory.
pub const STATE_FILE: &str = "window-state.json";

/// Version of the persisted document.
pub const STATE_VERSION: u32 = 1;

/// A window's width and height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSize {
    /// Width in logical pixels.
    pub width: u32,
    /// Height in logical pixels.
    pub height: u32,
}

impl WindowSize {
    /// The first-launch size.
    #[must_use]
    pub const fn default_size() -> Self {
        Self {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        }
    }

    /// The minimum size while onboarding is inactive.
    #[must_use]
    pub const fn minimum() -> Self {
        Self {
            width: MINIMUM_WIDTH,
            height: MINIMUM_HEIGHT,
        }
    }

    /// The minimum size while onboarding is active.
    #[must_use]
    pub const fn onboarding_minimum() -> Self {
        Self {
            width: ONBOARDING_MINIMUM_WIDTH,
            height: MINIMUM_HEIGHT,
        }
    }
}

/// A window's position and size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// Left edge in logical pixels.
    pub x: i32,
    /// Top edge in logical pixels.
    pub y: i32,
    /// Width in logical pixels.
    pub width: u32,
    /// Height in logical pixels.
    pub height: u32,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        }
    }
}

impl Geometry {
    /// The size as a [`WindowSize`].
    #[must_use]
    pub const fn size(self) -> WindowSize {
        WindowSize {
            width: self.width,
            height: self.height,
        }
    }
}

/// The window state the shell tracks for one application window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowState {
    geometry: Geometry,
    maximized: bool,
    onboarding: bool,
    fullscreen: bool,
}

impl WindowState {
    /// A first-launch state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The current geometry.
    #[must_use]
    pub const fn geometry(self) -> Geometry {
        self.geometry
    }

    /// Whether the window is maximized.
    #[must_use]
    pub const fn maximized(self) -> bool {
        self.maximized
    }

    /// Whether onboarding is active.
    #[must_use]
    pub const fn onboarding(self) -> bool {
        self.onboarding
    }

    /// Whether the window is fullscreen.
    #[must_use]
    pub const fn fullscreen(self) -> bool {
        self.fullscreen
    }

    /// The window's current minimum size.
    #[must_use]
    pub const fn minimum_size(self) -> WindowSize {
        if self.onboarding {
            WindowSize::onboarding_minimum()
        } else {
            WindowSize::minimum()
        }
    }

    /// `onboardingActive`: raise or lower the minimum and widen a narrow window.
    ///
    /// Returns the size the shell must apply, or `None` when the window already
    /// satisfies the new minimum (the oracle only calls `setSize` when the
    /// active window is narrower than 960 and never shrinks a window back).
    pub fn set_onboarding(&mut self, active: bool) -> Option<WindowSize> {
        self.onboarding = active;
        if !active || self.geometry.width >= ONBOARDING_MINIMUM_WIDTH {
            return None;
        }
        self.geometry.width = ONBOARDING_MINIMUM_WIDTH;
        Some(self.geometry.size())
    }

    /// Record one operator resize or move.
    pub fn set_geometry(&mut self, geometry: Geometry) {
        self.geometry = Geometry {
            x: geometry.x,
            y: geometry.y,
            width: geometry.width.max(self.minimum_size().width),
            height: geometry.height.max(self.minimum_size().height),
        };
    }

    /// Record the maximized state.
    pub fn set_maximized(&mut self, maximized: bool) {
        self.maximized = maximized;
    }

    /// Record the fullscreen state; the shell writes
    /// `<html data-fullscreen>` from it.
    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        self.fullscreen = fullscreen;
    }

    /// The persisted document.
    #[must_use]
    pub fn to_json(self) -> Value {
        json!({
            "version": STATE_VERSION,
            "width": self.geometry.width,
            "height": self.geometry.height,
            "x": self.geometry.x,
            "y": self.geometry.y,
            "maximized": self.maximized,
        })
    }

    /// Restore one persisted document, clamping an out-of-range geometry.
    ///
    /// A document that is not an object, carries another version, or omits a
    /// field yields the first-launch state; a geometry below the minimum is
    /// raised to the minimum, and one above [`MAXIMUM_EXTENT`] falls back to
    /// the default so a corrupted file cannot produce an unusable window.
    #[must_use]
    pub fn from_json(value: &Value) -> Self {
        let Some(object) = value.as_object() else {
            return Self::default();
        };
        if object.get("version").and_then(Value::as_u64) != Some(u64::from(STATE_VERSION)) {
            return Self::default();
        }
        let width = object
            .get("width")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        let height = object
            .get("height")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        let x = object
            .get("x")
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok());
        let y = object
            .get("y")
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok());
        let (Some(width), Some(height), Some(x), Some(y)) = (width, height, x, y) else {
            return Self::default();
        };
        let width = if (MINIMUM_WIDTH..=MAXIMUM_EXTENT).contains(&width) {
            width
        } else {
            DEFAULT_WIDTH
        };
        let height = if (MINIMUM_HEIGHT..=MAXIMUM_EXTENT).contains(&height) {
            height
        } else {
            DEFAULT_HEIGHT
        };
        Self {
            geometry: Geometry {
                x,
                y,
                width,
                height,
            },
            maximized: object
                .get("maximized")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            onboarding: false,
            fullscreen: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_uses_the_recorded_size_and_minimums() {
        let state = WindowState::new();
        assert_eq!(
            state.geometry(),
            Geometry {
                x: 0,
                y: 0,
                width: 1_280,
                height: 820
            }
        );
        assert_eq!(
            state.minimum_size(),
            WindowSize {
                width: 520,
                height: 600
            }
        );
        assert!(!state.maximized());
        assert!(!state.onboarding());
        assert!(!state.fullscreen());
        assert_eq!(WINDOW_TITLE, "DeepSeek Harness");
    }

    #[test]
    fn widens_only_a_narrow_onboarding_window() {
        let mut state = WindowState::new();
        state.set_geometry(Geometry {
            x: 0,
            y: 0,
            width: 800,
            height: 700,
        });
        assert_eq!(
            state.set_onboarding(true),
            Some(WindowSize {
                width: 960,
                height: 700
            })
        );
        assert_eq!(
            state.minimum_size(),
            WindowSize {
                width: 960,
                height: 600
            }
        );
        assert_eq!(
            state.set_onboarding(true),
            None,
            "the window is wide enough"
        );
        assert_eq!(
            state.set_onboarding(false),
            None,
            "completing onboarding never resizes"
        );
        assert_eq!(
            state.minimum_size(),
            WindowSize {
                width: 520,
                height: 600
            }
        );
        assert_eq!(state.geometry().width, 960, "the widened size stays");
    }

    #[test]
    fn clamps_a_resize_to_the_minimum() {
        let mut state = WindowState::new();
        state.set_geometry(Geometry {
            x: 12,
            y: 34,
            width: 100,
            height: 100,
        });
        assert_eq!(
            state.geometry(),
            Geometry {
                x: 12,
                y: 34,
                width: 520,
                height: 600
            }
        );
    }

    #[test]
    fn round_trips_the_persisted_geometry() {
        let mut state = WindowState::new();
        state.set_geometry(Geometry {
            x: -40,
            y: 24,
            width: 1_440,
            height: 900,
        });
        state.set_maximized(true);
        let restored = WindowState::from_json(&state.to_json());
        assert_eq!(restored.geometry(), state.geometry());
        assert!(restored.maximized());
        assert!(!restored.onboarding(), "onboarding is per launch");
        assert!(!restored.fullscreen(), "fullscreen is per launch");
    }

    #[test]
    fn falls_back_to_the_first_launch_state_for_a_corrupt_document() {
        for value in [
            json!(null),
            json!({"version": 2, "width": 900, "height": 700, "x": 0, "y": 0}),
            json!({"version": 1, "width": 900, "height": 700, "x": 0}),
            json!({"version": 1, "width": "wide", "height": 700, "x": 0, "y": 0}),
            json!({"version": 1, "width": 900, "height": 700, "x": 0, "y": 99999999999_i64}),
        ] {
            assert_eq!(
                WindowState::from_json(&value).geometry(),
                Geometry::default(),
                "{value}"
            );
        }
    }

    #[test]
    fn clamps_an_out_of_range_restored_geometry() {
        let small = WindowState::from_json(&json!({
            "version": 1, "width": 10, "height": 10, "x": 0, "y": 0
        }));
        assert_eq!(small.geometry().width, DEFAULT_WIDTH);
        assert_eq!(small.geometry().height, DEFAULT_HEIGHT);
        let huge = WindowState::from_json(&json!({
            "version": 1, "width": 999_999, "height": 999_999, "x": 0, "y": 0
        }));
        assert_eq!(huge.geometry().width, DEFAULT_WIDTH);
        assert_eq!(huge.geometry().height, DEFAULT_HEIGHT);
    }

    #[test]
    fn tracks_the_fullscreen_marker() {
        let mut state = WindowState::new();
        state.set_fullscreen(true);
        assert!(state.fullscreen());
        state.set_fullscreen(false);
        assert!(!state.fullscreen());
    }
}
