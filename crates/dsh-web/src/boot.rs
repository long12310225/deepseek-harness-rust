//! Index injection: the boot rows the host renders into `index.html`.
//!
//! Ported from the oracle's `webserver` index-injection table and the client
//! module registry's `bootInjections`. A row is typed data, never a string
//! transform, and [`render_index_injections`] splices head rows after the
//! opening `<head>` tag and body rows after `<body>`, then appends the
//! boot-readiness tail the client entry awaits.
//!
//! [`owner_injections`] collects the boot protocol rows
//! ([`crate::client_modules::boot_injections`]: the registration facade, the
//! batch preloads and scripts, then the graph global) and the Remote access
//! baseline this host owner publishes.

use crate::client_modules::{WebBootGraph, boot_injections};
use serde_json::{Value, json};

/// Global property carrying the client module graph.
pub const BOOT_GLOBAL: &str = "__DSH_BOOT__";

/// Global property carrying the peer's Remote access baseline.
pub const REMOTE_ACCESS_GLOBAL: &str = "__DSH_REMOTE_ACCESS__";

/// Document region a rendered row lands in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexInjectionPlacement {
    /// Immediately after the opening `<head>` tag.
    Head,
    /// Immediately after the opening `<body>` tag.
    Body,
}

/// One structured index injection row.
#[derive(Clone, Debug, PartialEq)]
pub enum IndexInjection {
    /// Assign a JSON-serializable value to a `globalThis` property.
    Global {
        /// Property name.
        name: String,
        /// JSON value assigned to it.
        value: Value,
    },
    /// Inline classic script.
    Script {
        /// Placement region.
        placement: IndexInjectionPlacement,
        /// Script text; must not contain `</script`.
        text: String,
    },
    /// External classic script.
    ScriptSrc {
        /// Placement region.
        placement: IndexInjectionPlacement,
        /// Script URL.
        src: String,
    },
    /// Advisory preload for an external classic script.
    ScriptPreload {
        /// Script URL.
        src: String,
    },
    /// A `<style>` element in the head.
    Style {
        /// Stylesheet text; must not contain `</style`.
        text: String,
    },
    /// Raw markup fragment.
    Html {
        /// Placement region.
        placement: IndexInjectionPlacement,
        /// Markup text.
        html: String,
    },
}

/// Boot-readiness tail the client entry awaits before reading injected state.
pub const READY_MARKUP: &str =
    "<script>(globalThis.__DSH_BOOT_READY__ ??= Promise.withResolvers()).resolve()</script>";

/// Release identity published in every graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootRelease {
    /// Host release version.
    pub version: String,
    /// Source commit, when the build fixes one.
    pub commit: Option<String>,
}

/// The `__DSH_BOOT__` graph the shell reads.
///
/// The port's composed form lives in [`crate::client_modules::WebBootGraph`];
/// this module owns its rendering, and re-exports the release identity the
/// graph carries.
pub use crate::client_modules::WebBootGraph as BootGraph;

/// Build the injection rows for one owner peer.
///
/// The owner is the only principal this port admits, so the Remote access
/// baseline reports an owner with an unrestricted grant — the same value the
/// oracle renders for its owner peer.
#[must_use]
pub fn owner_injections(graph: &WebBootGraph) -> Vec<IndexInjection> {
    let mut rows = boot_injections(graph);
    rows.push(IndexInjection::Global {
        name: REMOTE_ACCESS_GLOBAL.to_owned(),
        value: json!({ "type": "baseline", "owner": true }),
    });
    rows
}

/// Render one row to markup with its placement.
#[must_use]
pub fn render_row(row: &IndexInjection) -> (IndexInjectionPlacement, String) {
    match row {
        IndexInjection::Global { name, value } => {
            let name = json!(name).to_string().replace('<', "\\u003c");
            let value = json!(value).to_string().replace('<', "\\u003c");
            (
                IndexInjectionPlacement::Head,
                format!("<script>globalThis[{name}] = {value}</script>"),
            )
        }
        IndexInjection::Script { placement, text } => {
            (*placement, format!("<script>{text}</script>"))
        }
        IndexInjection::ScriptSrc { placement, src } => (
            *placement,
            format!("<script src=\"{}\"></script>", escape_html_attribute(src)),
        ),
        IndexInjection::ScriptPreload { src } => (
            IndexInjectionPlacement::Head,
            format!(
                "<link rel=\"preload\" as=\"script\" href=\"{}\">",
                escape_html_attribute(src)
            ),
        ),
        IndexInjection::Style { text } => (
            IndexInjectionPlacement::Head,
            format!("<style>{text}</style>"),
        ),
        IndexInjection::Html { placement, html } => (*placement, html.clone()),
    }
}

/// Escape a row value before placing it in a quoted HTML attribute.
#[must_use]
pub fn escape_html_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Render rows into an `index.html` body.
#[must_use]
pub fn render_index_injections(html: &str, rows: &[IndexInjection]) -> String {
    let mut head = String::new();
    let mut body = String::new();
    for row in rows {
        let (placement, markup) = render_row(row);
        match placement {
            IndexInjectionPlacement::Head => head.push_str(&markup),
            IndexInjectionPlacement::Body => body.push_str(&markup),
        }
    }
    body.push_str(READY_MARKUP);
    let mut out = html.to_owned();
    if !head.is_empty() {
        match open_tag(&out, "head") {
            Some(at) => out.insert_str(at, &head),
            None => out.insert_str(0, &head),
        }
    }
    if let Some(at) = open_tag(&out, "body") {
        out.insert_str(at, &body);
    } else {
        out.push_str(&body);
    }
    out
}

/// Render one index document for the served client: `renderIndex` plus the
/// document-relative `<base href="./">` the static frontend inserts.
#[must_use]
pub fn render_index(html: &str, rows: &[IndexInjection]) -> String {
    let rendered = render_index_injections(html, rows);
    insert_base_href(&rendered)
}

/// Insert `<base href="./">` after the opening `<head>` tag.
#[must_use]
pub fn insert_base_href(html: &str) -> String {
    match open_tag(html, "head") {
        Some(at) => {
            let mut out = html.to_owned();
            out.insert_str(at, "<base href=\"./\">");
            out
        }
        None => html.to_owned(),
    }
}

/// Byte offset just past the opening tag `name`, matching the oracle's
/// case-insensitive `<name(?:\s[^>]*)?>` scan.
fn open_tag(html: &str, name: &str) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        let rest = &html[index + 1..];
        let matches_name = rest.len() >= name.len()
            && rest
                .get(..name.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name));
        if !matches_name {
            index += 1;
            continue;
        }
        let after = &rest[name.len()..];
        let is_tag_end = after.starts_with('>')
            || after
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_whitespace());
        if !is_tag_end {
            index += 1;
            continue;
        }
        let relative = after.find('>')?;
        return Some(index + 1 + name.len() + relative + 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_head_and_body_rows_in_table_order() {
        let html =
            "<html><head>\n<title>t</title></head><body><div id=\"root\"></div></body></html>";
        let rows = vec![
            IndexInjection::Global {
                name: "A".to_owned(),
                value: json!({ "x": 1 }),
            },
            IndexInjection::ScriptPreload {
                src: "batch.js".to_owned(),
            },
            IndexInjection::Script {
                placement: IndexInjectionPlacement::Body,
                text: "boot()".to_owned(),
            },
        ];
        let out = render_index_injections(html, &rows);
        assert!(out.contains("<head><script>globalThis[\"A\"] = {\"x\":1}</script>"));
        assert!(out.contains("<link rel=\"preload\" as=\"script\" href=\"batch.js\">"));
        assert!(out.contains("<body><script>boot()</script>"));
        assert!(out.contains(READY_MARKUP));
    }

    #[test]
    fn escapes_globals_so_a_value_cannot_close_the_script() {
        let rows = vec![IndexInjection::Global {
            name: "A".to_owned(),
            value: json!("</script><b>"),
        }];
        let out = render_index_injections("<head></head><body></body>", &rows);
        assert!(!out.contains("</script><b>"));
        assert!(out.contains("\\u003c/script>"));
    }

    #[test]
    fn base_href_lands_after_the_opening_head_tag() {
        assert_eq!(
            insert_base_href("<html><head><title>x</title></head></html>"),
            "<html><head><base href=\"./\"><title>x</title></head></html>"
        );
        assert_eq!(
            insert_base_href("<html><body>none</body></html>"),
            "<html><body>none</body></html>"
        );
    }

    #[test]
    fn owner_rows_carry_the_boot_graph_and_access_baseline() {
        let graph = WebBootGraph::compose(
            Some(BootRelease {
                version: "0.1.0".to_owned(),
                commit: None,
            }),
            Vec::new(),
            Vec::new(),
        );
        let rows = owner_injections(&graph);
        let rendered = render_index("<head></head><body></body>", &rows);
        assert!(rendered.contains("window.__ModuleLoader__"));
        assert!(rendered.contains("globalThis[\"__DSH_BOOT__\"] = "));
        assert!(rendered.contains("\"release\":{\"version\":\"0.1.0\"}"));
        assert!(rendered.contains(
            "globalThis[\"__DSH_REMOTE_ACCESS__\"] = {\"type\":\"baseline\",\"owner\":true}"
        ));
    }
}
