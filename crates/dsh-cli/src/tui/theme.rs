//! Terminal colour palettes for the interactive CLI.
//!
//! The five palettes mirror the reference agent TUI: `midnight` (default),
//! `ember`, `forest`, `sakura`, and `mono`. Only the pure colour data lives
//! here; layout and styling live in [`super::render`].

use ratatui::style::Color;

/// One named palette.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    /// Palette name shown in `/theme` and the status bar.
    pub name: &'static str,
    /// Screen background.
    pub bg: Color,
    /// Default foreground.
    pub fg: Color,
    /// Primary accent (banner, focus).
    pub primary: Color,
    /// Secondary accent (thinking, prompts).
    pub accent: Color,
    /// Raised panel background.
    pub panel: Color,
    /// Muted text (system, tool, hints).
    pub muted: Color,
    /// Dim border lines.
    pub border: Color,
    /// User message text.
    pub user: Color,
    /// Assistant message text.
    pub ai: Color,
    /// Running/idle indicator.
    pub ok: Color,
    /// Warning/error text.
    pub warn: Color,
    /// Status bar background.
    pub status_bg: Color,
    /// Status bar text.
    pub status_fg: Color,
    /// Mode badge background.
    pub badge_bg: Color,
    /// Mode badge text.
    pub badge_fg: Color,
}

/// The default palette index.
pub const DEFAULT_THEME: usize = 0;

/// All palettes in cycle order.
pub const THEMES: [Theme; 5] = [
    Theme {
        name: "midnight",
        bg: Color::Rgb(14, 14, 26),
        fg: Color::Rgb(228, 228, 244),
        primary: Color::Rgb(124, 107, 255),
        accent: Color::Rgb(167, 139, 250),
        panel: Color::Rgb(26, 26, 46),
        muted: Color::Rgb(122, 122, 150),
        border: Color::Rgb(58, 58, 85),
        user: Color::Rgb(246, 193, 119),
        ai: Color::Rgb(196, 184, 255),
        ok: Color::Rgb(120, 220, 160),
        warn: Color::Rgb(255, 107, 107),
        status_bg: Color::Rgb(20, 20, 31),
        status_fg: Color::Rgb(184, 184, 212),
        badge_bg: Color::Rgb(124, 107, 255),
        badge_fg: Color::Rgb(10, 10, 18),
    },
    Theme {
        name: "ember",
        bg: Color::Rgb(26, 15, 8),
        fg: Color::Rgb(244, 228, 212),
        primary: Color::Rgb(255, 123, 60),
        accent: Color::Rgb(255, 184, 107),
        panel: Color::Rgb(43, 24, 16),
        muted: Color::Rgb(163, 144, 128),
        border: Color::Rgb(90, 58, 40),
        user: Color::Rgb(255, 209, 102),
        ai: Color::Rgb(255, 196, 153),
        ok: Color::Rgb(160, 220, 140),
        warn: Color::Rgb(255, 85, 119),
        status_bg: Color::Rgb(34, 21, 16),
        status_fg: Color::Rgb(232, 200, 168),
        badge_bg: Color::Rgb(255, 123, 60),
        badge_fg: Color::Rgb(26, 15, 8),
    },
    Theme {
        name: "forest",
        bg: Color::Rgb(8, 21, 16),
        fg: Color::Rgb(216, 232, 212),
        primary: Color::Rgb(95, 184, 108),
        accent: Color::Rgb(143, 214, 148),
        panel: Color::Rgb(15, 31, 21),
        muted: Color::Rgb(138, 160, 144),
        border: Color::Rgb(44, 90, 58),
        user: Color::Rgb(245, 215, 110),
        ai: Color::Rgb(184, 230, 192),
        ok: Color::Rgb(143, 214, 148),
        warn: Color::Rgb(255, 107, 107),
        status_bg: Color::Rgb(13, 24, 18),
        status_fg: Color::Rgb(176, 212, 180),
        badge_bg: Color::Rgb(95, 184, 108),
        badge_fg: Color::Rgb(8, 21, 16),
    },
    Theme {
        name: "sakura",
        bg: Color::Rgb(255, 245, 250),
        fg: Color::Rgb(58, 42, 64),
        primary: Color::Rgb(214, 94, 160),
        accent: Color::Rgb(164, 94, 200),
        panel: Color::Rgb(251, 239, 245),
        muted: Color::Rgb(154, 122, 144),
        border: Color::Rgb(216, 184, 200),
        user: Color::Rgb(201, 138, 58),
        ai: Color::Rgb(138, 74, 160),
        ok: Color::Rgb(60, 150, 110),
        warn: Color::Rgb(192, 57, 43),
        status_bg: Color::Rgb(248, 230, 240),
        status_fg: Color::Rgb(90, 58, 74),
        badge_bg: Color::Rgb(214, 94, 160),
        badge_fg: Color::Rgb(255, 245, 250),
    },
    Theme {
        name: "mono",
        bg: Color::Rgb(250, 250, 250),
        fg: Color::Rgb(26, 26, 26),
        primary: Color::Rgb(26, 26, 26),
        accent: Color::Rgb(90, 90, 90),
        panel: Color::Rgb(240, 240, 240),
        muted: Color::Rgb(138, 138, 138),
        border: Color::Rgb(192, 192, 192),
        user: Color::Rgb(58, 58, 58),
        ai: Color::Rgb(26, 26, 26),
        ok: Color::Rgb(40, 120, 70),
        warn: Color::Rgb(139, 0, 0),
        status_bg: Color::Rgb(232, 232, 232),
        status_fg: Color::Rgb(42, 42, 42),
        badge_bg: Color::Rgb(26, 26, 26),
        badge_fg: Color::Rgb(250, 250, 250),
    },
];

impl Theme {
    /// The palette at a wrapping index.
    #[must_use]
    pub fn at(index: usize) -> &'static Theme {
        &THEMES[index % THEMES.len()]
    }

    /// The next palette index.
    #[must_use]
    pub fn next(index: usize) -> usize {
        (index + 1) % THEMES.len()
    }

    /// Resolve a palette by name (case-insensitive).
    #[must_use]
    pub fn find(name: &str) -> Option<usize> {
        let name = name.trim().to_ascii_lowercase();
        THEMES
            .iter()
            .position(|theme| theme.name.eq_ignore_ascii_case(&name))
    }

    /// Palette names, in cycle order.
    #[must_use]
    pub fn names() -> Vec<&'static str> {
        THEMES.iter().map(|theme| theme.name).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_the_reference_palettes() {
        assert_eq!(Theme::at(0).name, "midnight");
        assert_eq!(Theme::find("FOREST"), Some(2));
        assert_eq!(Theme::find(" mono "), Some(4));
        assert_eq!(Theme::find("nope"), None);
        assert_eq!(Theme::names().len(), THEMES.len());
    }

    #[test]
    fn cycles_through_every_palette() {
        let mut index = 0;
        for _ in 0..THEMES.len() {
            index = Theme::next(index);
        }
        assert_eq!(index, 0);
    }
}
