//! The model-facing result frames.
//!
//! Port of the pinned Playwright MCP server's `Response.serialize()` sections.
//! A successful call is one text block composed of the sections that apply, in
//! the server's order: `Result`, `Ran Playwright code`, `Open tabs`, `Page`,
//! `Modal state`, `Snapshot`, `Events`. A failed call is `### Error` plus the
//! failure text.
//!
//! All text here is byte-pinned against the pinned server's own output; the
//! crate's tests assert the frames verbatim.

use std::path::Path;

/// The `[image unavailable: …]` diagnostic that replaces an image block.
///
/// Exact text from the oracle's MCP client image projection.
#[must_use]
pub fn image_diagnostic(media_type: &str, reason: &str) -> String {
    format!(
        "[image unavailable: {media_type}; {reason}; raw image data remains available to programmatic callers]"
    )
}

/// One open tab, as `### Open tabs` renders it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabState {
    /// Tab title.
    pub title: String,
    /// Tab URL.
    pub url: String,
    /// Whether this is the tab actions address.
    pub current: bool,
    /// Whether the renderer crashed.
    pub crashed: bool,
}

/// The current page's state, as `### Page` renders it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageState {
    /// Page URL.
    pub url: String,
    /// Page title, when it has one.
    pub title: Option<String>,
    /// Main document status, when it is not 2xx/3xx.
    pub http_status: Option<(u16, Option<String>)>,
    /// Whether the page renderer crashed.
    pub crashed: bool,
    /// Console error count.
    pub console_errors: u32,
    /// Console warning count.
    pub console_warnings: u32,
}

impl PageState {
    /// The `### Page` body lines.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("- Page URL: {}", self.url)];
        if let Some(title) = &self.title
            && !title.is_empty()
        {
            lines.push(format!("- Page Title: {title}"));
        }
        if self.crashed {
            lines.push("- Page status: crashed".to_owned());
        }
        if let Some((status, text)) = &self.http_status {
            match text {
                Some(text) if !text.is_empty() => {
                    lines.push(format!("- HTTP status: {status} {text}"));
                }
                _ => lines.push(format!("- HTTP status: {status}")),
            }
        }
        if self.console_errors > 0 || self.console_warnings > 0 {
            lines.push(format!(
                "- Console: {} errors, {} warnings",
                self.console_errors, self.console_warnings
            ));
        }
        lines
    }
}

/// The `### Snapshot` section body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotSection {
    /// The YAML tree, inline.
    Inline(String),
    /// A printable link to a written snapshot file.
    File(String),
}

/// The sections of one tool result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sections {
    /// The failure frame's text; when present, no other section renders.
    pub error: Option<String>,
    /// `### Result` body lines.
    pub results: Vec<String>,
    /// `### Ran Playwright code` lines (unfenced).
    pub code: Vec<String>,
    /// `### Open tabs` entries.
    pub tabs: Vec<TabState>,
    /// `### Page` state.
    pub page: Option<PageState>,
    /// `### Modal state` lines.
    pub modal: Vec<String>,
    /// `### Snapshot` body.
    pub snapshot: Option<SnapshotSection>,
    /// `### Events` lines.
    pub events: Vec<String>,
}

impl Sections {
    /// An error result: `### Error` plus the failure text.
    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            error: Some(text.into()),
            ..Self::default()
        }
    }

    /// Whether this result is a failure frame.
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.error.is_some()
    }

    /// Render the complete model-facing text.
    #[must_use]
    pub fn render(&self) -> String {
        if let Some(error) = &self.error {
            return format!("### Error\n{error}");
        }
        let mut sections: Vec<String> = Vec::new();
        if !self.results.is_empty() {
            sections.push(format!("### Result\n{}", self.results.join("\n")));
        }
        if !self.code.is_empty() {
            sections.push(format!(
                "### Ran Playwright code\n```js\n{}\n```",
                self.code.join("\n")
            ));
        }
        if self.tabs.len() > 1 {
            sections.push(format!("### Open tabs\n{}", render_tabs(&self.tabs)));
        }
        if let Some(page) = &self.page {
            sections.push(format!("### Page\n{}", page.lines().join("\n")));
        }
        if !self.modal.is_empty() {
            sections.push(format!("### Modal state\n{}", self.modal.join("\n")));
        }
        if let Some(snapshot) = &self.snapshot {
            let body = match snapshot {
                SnapshotSection::Inline(yaml) => format!("```yaml\n{yaml}\n```"),
                SnapshotSection::File(link) => format!("- [Snapshot]({link})"),
            };
            sections.push(format!("### Snapshot\n{body}"));
        }
        if !self.events.is_empty() {
            sections.push(format!("### Events\n{}", self.events.join("\n")));
        }
        sections.join("\n")
    }
}

/// Render the `### Open tabs` body.
#[must_use]
pub fn render_tabs(tabs: &[TabState]) -> String {
    if tabs.is_empty() {
        return "No open tabs. Navigate to a URL to create one.".to_owned();
    }
    let mut lines = Vec::with_capacity(tabs.len());
    for (index, tab) in tabs.iter().enumerate() {
        let current = if tab.current { " (current)" } else { "" };
        let crashed = if tab.crashed { " [crashed]" } else { "" };
        lines.push(format!(
            "- {index}:{current} [{}]({}){crashed}",
            tab.title, tab.url
        ));
    }
    lines.join("\n")
}

/// The `### Result` body for `browser_take_screenshot`.
#[must_use]
pub fn screenshot_result_lines(link: &str, kind: ScreenshotKind) -> Vec<String> {
    vec![format!("- [{}]({link})", kind.label())]
}

/// What a screenshot covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenshotKind {
    /// The visible viewport.
    Viewport,
    /// The full scrollable page.
    FullPage,
    /// One element.
    Element,
}

impl ScreenshotKind {
    /// The label the pinned server prints.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Viewport => "Screenshot of viewport",
            Self::FullPage => "Screenshot of full page",
            Self::Element => "Screenshot of element",
        }
    }

    /// The phrase generated code uses.
    #[must_use]
    pub fn code_phrase(self) -> &'static str {
        match self {
            Self::Viewport => "Screenshot viewport",
            Self::FullPage => "Screenshot full page",
            Self::Element => "Screenshot element",
        }
    }
}

/// The `### Ran Playwright code` lines for a screenshot.
#[must_use]
pub fn screenshot_code(
    link: &str,
    kind: ScreenshotKind,
    scale: &str,
    image_type: &str,
) -> Vec<String> {
    let escaped = link.replace('\\', "\\\\");
    vec![
        format!("// {} and save it as {link}", kind.code_phrase()),
        "await page.screenshot({".to_owned(),
        format!("  path: '{escaped}',"),
        format!("  scale: '{scale}',"),
        format!("  type: '{image_type}'"),
        "});".to_owned(),
    ]
}

/// The `### Events` line for a new console log file.
#[must_use]
pub fn console_event(link: &str, from_line: usize, to_line: usize) -> String {
    if to_line > from_line {
        format!("- New console entries: {link}#L{from_line}-L{to_line}")
    } else {
        format!("- New console entries: {link}#L{from_line}")
    }
}

/// Print a filesystem path the way a link inside a tool result must read.
///
/// Paths inside `base` become relative; separators follow the host platform.
#[must_use]
pub fn printable_link(path: &Path, base: &Path) -> String {
    let relative = path.strip_prefix(base).unwrap_or(path);
    let rendered = relative.to_string_lossy().to_string();
    if cfg!(windows) {
        rendered.replace('/', "\\")
    } else {
        rendered.replace('\\', "/")
    }
}

/// Timestamped output file name: `<prefix>-<ISO-8601 UTC with milliseconds>.<ext>`.
///
/// The oracle's server stamps the raw ISO form. Windows forbids `:` in file
/// names, so this port writes `-` in its place (`2026-12-02T10-55-52-928Z`): the
/// name stays sortable and every host can create the file the result links to.
#[must_use]
pub fn timestamped_file_name(prefix: &str, extension: &str, millis: u128) -> String {
    let stamp = iso_timestamp_millis(millis).replace(':', "-");
    format!("{prefix}-{stamp}.{extension}")
}

/// Render an epoch-millisecond instant as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
#[must_use]
pub fn iso_timestamp_millis(millis: u128) -> String {
    let seconds = millis / 1000;
    let millis_part = millis % 1000;
    let days = (seconds / 86_400) as i64;
    let seconds_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis_part:03}Z")
}

/// Howard Hinnant's `civil_from_days`: days since the Unix epoch to a date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn page() -> PageState {
        PageState {
            url: "http://127.0.0.1:18991/".to_owned(),
            title: Some("DSH browser fixture".to_owned()),
            http_status: None,
            crashed: false,
            console_errors: 1,
            console_warnings: 0,
        }
    }

    #[test]
    fn navigate_frame_matches_the_pinned_server() {
        let sections = Sections {
            code: vec!["await page.goto('http://127.0.0.1:18991/');".to_owned()],
            page: Some(page()),
            snapshot: Some(SnapshotSection::File(
                ".playwright-mcp\\page-2026-12-02T10-55-52-928Z.yml".to_owned(),
            )),
            events: vec![console_event(
                ".playwright-mcp\\console-2026-12-02T10-55-52-794Z.log",
                1,
                1,
            )],
            ..Sections::default()
        };
        assert_eq!(
            sections.render(),
            "### Ran Playwright code\n\
```js\n\
await page.goto('http://127.0.0.1:18991/');\n\
```\n\
### Page\n\
- Page URL: http://127.0.0.1:18991/\n\
- Page Title: DSH browser fixture\n\
- Console: 1 errors, 0 warnings\n\
### Snapshot\n\
- [Snapshot](.playwright-mcp\\page-2026-12-02T10-55-52-928Z.yml)\n\
### Events\n\
- New console entries: .playwright-mcp\\console-2026-12-02T10-55-52-794Z.log#L1"
        );
    }

    #[test]
    fn page_lines_only_name_console_when_it_matters() {
        let mut state = PageState {
            url: "http://127.0.0.1:18991/x".to_owned(),
            ..PageState::default()
        };
        assert_eq!(state.lines(), vec!["- Page URL: http://127.0.0.1:18991/x"]);
        state.title = Some(String::new());
        assert_eq!(state.lines().len(), 1, "an empty title adds no line");
        state.http_status = Some((404, Some("Not Found".to_owned())));
        assert!(
            state
                .lines()
                .contains(&"- HTTP status: 404 Not Found".to_owned())
        );
        state.crashed = true;
        assert!(state.lines().contains(&"- Page status: crashed".to_owned()));
    }

    #[test]
    fn tab_section_uses_the_pinned_format() {
        let tabs = vec![TabState {
            title: "DSH browser fixture".to_owned(),
            url: "http://127.0.0.1:18991/".to_owned(),
            current: true,
            crashed: false,
        }];
        assert_eq!(
            render_tabs(&tabs),
            "- 0: (current) [DSH browser fixture](http://127.0.0.1:18991/)"
        );
        assert_eq!(
            render_tabs(&[]),
            "No open tabs. Navigate to a URL to create one."
        );
        let tabs = vec![
            TabState {
                title: "a".to_owned(),
                url: "http://a/".to_owned(),
                current: false,
                crashed: true,
            },
            TabState {
                title: "b".to_owned(),
                url: "http://b/".to_owned(),
                current: true,
                crashed: false,
            },
        ];
        let sections = Sections {
            tabs,
            ..Sections::default()
        };
        assert!(
            sections
                .render()
                .contains("- 0: [a](http://a/) [crashed]\n- 1: (current) [b](http://b/)")
        );
    }

    #[test]
    fn single_tab_is_not_rendered() {
        let sections = Sections {
            tabs: vec![TabState {
                title: "only".to_owned(),
                url: "http://only/".to_owned(),
                current: true,
                crashed: false,
            }],
            ..Sections::default()
        };
        assert_eq!(sections.render(), "");
    }

    #[test]
    fn screenshot_frame_matches_the_pinned_server() {
        let link = ".playwright-mcp\\page-2026-12-02T10-55-55-095Z.png";
        let sections = Sections {
            results: screenshot_result_lines(link, ScreenshotKind::Viewport),
            code: screenshot_code(link, ScreenshotKind::Viewport, "css", "png"),
            ..Sections::default()
        };
        let expected = concat!(
            "### Result\n",
            "- [Screenshot of viewport](.playwright-mcp\\page-2026-12-02T10-55-55-095Z.png)\n",
            "### Ran Playwright code\n",
            "```js\n",
            "// Screenshot viewport and save it as .playwright-mcp\\page-2026-12-02T10-55-55-095Z.png\n",
            "await page.screenshot({\n",
            "  path: '.playwright-mcp\\\\page-2026-12-02T10-55-55-095Z.png',\n",
            "  scale: 'css',\n",
            "  type: 'png'\n",
            "});\n",
            "```",
        );
        assert_eq!(sections.render(), expected);
    }

    #[test]
    fn error_frame_is_the_only_section() {
        let sections = Sections::error(
            "Error: Ref e999 not found in the current page snapshot. Try capturing new snapshot.",
        );
        assert!(sections.is_error());
        assert_eq!(
            sections.render(),
            "### Error\nError: Ref e999 not found in the current page snapshot. Try capturing new snapshot."
        );
    }

    #[test]
    fn timeout_error_frames_are_errors() {
        let sections = Sections::error("TimeoutError: Timeout 5000ms exceeded.");
        assert!(sections.is_error());
        assert!(sections.render().starts_with("### Error\nTimeoutError: "));
        assert!(!Sections::default().is_error());
    }

    #[test]
    fn image_diagnostic_text_is_exact() {
        assert_eq!(
            image_diagnostic(
                "image/png",
                "this result was not admitted to durable model context"
            ),
            "[image unavailable: image/png; this result was not admitted to durable model context; raw image data remains available to programmatic callers]"
        );
    }

    #[test]
    fn output_links_are_relative_and_platform_shaped() {
        let base = PathBuf::from("C:\\work");
        let path = PathBuf::from("C:\\work")
            .join(".playwright-mcp")
            .join("page-1.yml");
        let link = printable_link(&path, &base);
        if cfg!(windows) {
            assert_eq!(link, ".playwright-mcp\\page-1.yml");
        } else {
            assert_eq!(link, ".playwright-mcp/page-1.yml");
        }
    }

    #[test]
    fn timestamps_are_iso_utc_with_milliseconds() {
        assert_eq!(iso_timestamp_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso_timestamp_millis(1_767_272_246_623),
            "2026-01-01T12:57:26.623Z"
        );
        assert_eq!(
            timestamped_file_name("page", "yml", 0),
            "page-1970-01-01T00-00-00.000Z.yml"
        );
        assert_eq!(
            timestamped_file_name("page", "png", 1_767_272_246_623),
            "page-2026-01-01T12-57-26.623Z.png"
        );
    }
}
