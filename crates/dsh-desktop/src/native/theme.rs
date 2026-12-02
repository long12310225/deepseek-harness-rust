//! System theme, native chrome colours, and the DOM markers the preloads write.
//!
//! Oracle: `apps/desktop/src/preload-theme.ts` (watch
//! `html[data-ds-theme-source]` and forward it to the main process),
//! `apps/desktop/src/preload-platform.ts` (`data-platform`, `data-fullscreen`),
//! `apps/desktop/src/preload-windows.ts`
//! (`--dsh-windows-titlebar-height`), and `apps/desktop/src/main.ts`
//! (`nativeTheme.themeSource`, the Chrome-style window colours, and the
//! `windowsAppearance` colour validation).

/// Root attribute the Web UI's theme bootstrap and presenter write.
pub const THEME_SOURCE_ATTRIBUTE: &str = "data-ds-theme-source";

/// Root attribute carrying the host platform (`darwin`, `win32`, `linux`).
pub const PLATFORM_ATTRIBUTE: &str = "data-platform";

/// Root attribute marking a fullscreen window.
pub const FULLSCREEN_ATTRIBUTE: &str = "data-fullscreen";

/// Value of [`FULLSCREEN_ATTRIBUTE`] while the window is fullscreen.
pub const FULLSCREEN_VALUE: &str = "true";

/// Custom property the Windows title-bar clearance reads.
pub const WINDOWS_TITLEBAR_HEIGHT_PROPERTY: &str = "--dsh-windows-titlebar-height";

/// Height of the Windows caption overlay (`WINDOWS_TITLEBAR_HEIGHT`).
pub const WINDOWS_TITLEBAR_HEIGHT: u32 = 40;

/// Opaque window fill while the built-in light palette applies
/// (`chromeFallbackFill`, `--dsw-static-neutral-bluish-50`).
pub const CHROME_FALLBACK_LIGHT: &str = "#f9fafb";

/// Opaque window fill while the built-in dark palette applies
/// (`--dsw-static-neutral-bluish-900`).
pub const CHROME_FALLBACK_DARK: &str = "#1b1b1c";

/// Caption symbol colour on a light caption.
pub const SYMBOL_COLOR_LIGHT: &str = "#0f1115";

/// Caption symbol colour on a dark caption.
pub const SYMBOL_COLOR_DARK: &str = "#f9fafb";

/// Background colour of the macOS vibrancy window (transparent, so the sidebar
/// material shows through).
pub const TRANSPARENT: &str = "#00000000";

/// The three sources the Web UI publishes and the shell accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeSource {
    /// Follow the operating system.
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl ThemeSource {
    /// Parse one published attribute value; values outside the closed set are
    /// ignored by the oracle (its `ipcMain.on` handler returns silently).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    /// The published spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The effective appearance once the source is resolved against the
    /// operating system's current preference.
    #[must_use]
    pub const fn resolve(self, system_prefers_dark: bool) -> Appearance {
        match self {
            Self::Light => Appearance::Light,
            Self::Dark => Appearance::Dark,
            Self::System => {
                if system_prefers_dark {
                    Appearance::Dark
                } else {
                    Appearance::Light
                }
            }
        }
    }
}

/// The resolved appearance native chrome follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    /// Light chrome.
    Light,
    /// Dark chrome.
    Dark,
}

impl Appearance {
    /// `nativeTheme.shouldUseDarkColors`.
    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    /// `chromeFallbackFill()`.
    #[must_use]
    pub const fn chrome_fill(self) -> &'static str {
        match self {
            Self::Light => CHROME_FALLBACK_LIGHT,
            Self::Dark => CHROME_FALLBACK_DARK,
        }
    }

    /// The caption symbol colour the overlay is created with.
    #[must_use]
    pub const fn symbol_color(self) -> &'static str {
        match self {
            Self::Light => SYMBOL_COLOR_LIGHT,
            Self::Dark => SYMBOL_COLOR_DARK,
        }
    }

    /// The macOS window background colour.
    #[must_use]
    pub const fn macos_background(self) -> &'static str {
        TRANSPARENT
    }
}

/// The shell's theme state: the published source and the last resolved
/// appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeState {
    source: ThemeSource,
    appearance: Appearance,
}

impl Default for ThemeState {
    fn default() -> Self {
        Self {
            source: ThemeSource::System,
            appearance: Appearance::Light,
        }
    }
}

impl ThemeState {
    /// The current source.
    #[must_use]
    pub const fn source(self) -> ThemeSource {
        self.source
    }

    /// The current resolved appearance.
    #[must_use]
    pub const fn appearance(self) -> Appearance {
        self.appearance
    }

    /// Apply one published source. Returns whether the value was accepted; an
    /// unrecognized value changes nothing, exactly like the oracle's silent
    /// return.
    pub fn set_source(&mut self, value: &str, system_prefers_dark: bool) -> bool {
        let Some(source) = ThemeSource::parse(value) else {
            return false;
        };
        self.source = source;
        self.appearance = source.resolve(system_prefers_dark);
        true
    }

    /// The operating system's appearance changed while the source follows it.
    pub fn system_appearance_changed(&mut self, system_prefers_dark: bool) {
        self.appearance = self.source.resolve(system_prefers_dark);
    }
}

/// `windowsAppearance`: only CSS colour values cross the boundary
/// (`/^(?:#[\da-f]{3,8}|rgba?\([\d.,%\s]+\))$/iu`).
#[must_use]
pub fn is_css_color(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        return (3..=8).contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    for prefix in ["rgb(", "rgba("] {
        if let Some(body) = lower.strip_prefix(prefix)
            && let Some(body) = body.strip_suffix(')')
        {
            let allowed = body
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '%' | ' '));
            return allowed && !body.is_empty();
        }
    }
    false
}

/// The `data-platform` value one build target writes.
#[must_use]
pub fn platform_attribute(platform: &str) -> &str {
    platform
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_three_published_sources() {
        assert_eq!(ThemeSource::parse("system"), Some(ThemeSource::System));
        assert_eq!(ThemeSource::parse("light"), Some(ThemeSource::Light));
        assert_eq!(ThemeSource::parse("dark"), Some(ThemeSource::Dark));
        for value in ["", "Dark", "auto", "light "] {
            assert_eq!(ThemeSource::parse(value), None, "{value}");
        }
        assert_eq!(ThemeSource::Dark.as_str(), "dark");
    }

    #[test]
    fn ignores_an_unrecognized_source_like_the_ipc_handler() {
        let mut state = ThemeState::default();
        assert_eq!(state.source(), ThemeSource::System);
        assert!(!state.set_source("invalid", true));
        assert_eq!(state.source(), ThemeSource::System);
        assert_eq!(state.appearance(), Appearance::Light, "nothing changed");
        assert!(state.set_source("dark", false));
        assert_eq!(state.appearance(), Appearance::Dark);
        assert!(state.set_source("light", true));
        assert_eq!(state.appearance(), Appearance::Light);
        assert!(
            !state.set_source("Dark", false),
            "the value is case-sensitive"
        );
        assert_eq!(state.source(), ThemeSource::Light);
    }

    #[test]
    fn follows_the_system_only_while_the_source_is_system() {
        let mut state = ThemeState::default();
        state.set_source("system", false);
        state.system_appearance_changed(true);
        assert_eq!(state.appearance(), Appearance::Dark);
        state.set_source("light", true);
        state.system_appearance_changed(false);
        assert_eq!(state.appearance(), Appearance::Light);
        state.system_appearance_changed(true);
        assert_eq!(
            state.appearance(),
            Appearance::Light,
            "an explicit source ignores the system"
        );
    }

    #[test]
    fn chooses_the_recorded_chrome_colours() {
        assert_eq!(Appearance::Dark.chrome_fill(), "#1b1b1c");
        assert_eq!(Appearance::Light.chrome_fill(), "#f9fafb");
        assert_eq!(Appearance::Dark.symbol_color(), "#f9fafb");
        assert_eq!(Appearance::Light.symbol_color(), "#0f1115");
        assert_eq!(Appearance::Dark.macos_background(), "#00000000");
        assert!(Appearance::Dark.is_dark());
        assert!(!Appearance::Light.is_dark());
    }

    #[test]
    fn validates_the_caption_colours() {
        for value in [
            "#fff",
            "#ffffff",
            "#ffffffff",
            "#a1B2c3",
            "rgb(1, 2, 3)",
            "rgba(1,2,3,0.5)",
        ] {
            assert!(is_css_color(value), "{value}");
        }
        for value in [
            "",
            "#",
            "#ff",
            "#gggggg",
            "red",
            "rgb()",
            "url(x)",
            "rgb(1,2,3",
            "#fffffffff",
        ] {
            assert!(!is_css_color(value), "{value}");
        }
    }

    #[test]
    fn names_the_dom_markers_the_preloads_write() {
        assert_eq!(THEME_SOURCE_ATTRIBUTE, "data-ds-theme-source");
        assert_eq!(PLATFORM_ATTRIBUTE, "data-platform");
        assert_eq!(FULLSCREEN_ATTRIBUTE, "data-fullscreen");
        assert_eq!(FULLSCREEN_VALUE, "true");
        assert_eq!(
            WINDOWS_TITLEBAR_HEIGHT_PROPERTY,
            "--dsh-windows-titlebar-height"
        );
        assert_eq!(WINDOWS_TITLEBAR_HEIGHT, 40);
        assert_eq!(platform_attribute("win32"), "win32");
    }
}
