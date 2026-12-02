//! HTML-to-markdown rendering for the `web_fetch` result.
//!
//! The oracle converts with turndown + its domino DOM and GFM tables. This port
//! keeps the same observable structure (ATX headings, `-` bullets, GFM tables,
//! `_`/`**` emphasis, stripped non-content markup) on top of the HTML5 parser
//! `dom_query` already ships, and keeps the oracle's conversion-depth guard so
//! pathological nesting is omitted instead of walking millions of nodes.

use crate::text::{collapse_whitespace, truncate_utf16};
use crate::web::WebFetchBody;
use dom_query::{Document, NodeRef};

/// Marker returned when HTML cannot be converted safely.
pub(crate) const OMITTED_HTML: &str = "[HTML content omitted: unable to convert safely.]";

/// Nesting-depth ceiling above which HTML skips conversion and passes through
/// raw. The oracle's measured bound; a robustness invariant, not a tunable.
const MAX_CONVERSION_DEPTH: usize = 512;

/// Elements that never take a closing tag, so they do not grow the stack.
const VOID_ELEMENTS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements whose contents HTML parses as text until their matching end tag.
const RAW_TEXT_ELEMENTS: [&str; 3] = ["script", "style", "noscript"];

/// Elements dropped wholesale, with their contents.
const REMOVED_ELEMENTS: [&str; 7] = [
    "script", "style", "noscript", "template", "iframe", "object", "embed",
];

/// A rendered body plus whether the source was cut before conversion.
pub(crate) struct RenderedBody {
    /// Converted text, or a fixed omission marker when conversion is unsafe.
    pub text: String,
    /// Whether the source was cut before conversion to bound synchronous work.
    pub source_truncated: bool,
}

/// Render a fetched body to model-facing markdown text.
pub(crate) fn render_body(body: &WebFetchBody, max_input_chars: usize) -> RenderedBody {
    let full = body.content();
    let content = truncate_utf16(full, max_input_chars);
    let source_truncated = content != full;
    let text = match body {
        WebFetchBody::Html(html) => {
            let bounded = truncate_utf16(html, max_input_chars);
            if exceeds_conversion_depth(&bounded) {
                OMITTED_HTML.to_owned()
            } else {
                convert_html(&bounded)
            }
        }
        WebFetchBody::Text(text) => truncate_utf16(text, max_input_chars),
    };
    RenderedBody {
        text,
        source_truncated,
    }
}

/// Convert one HTML fragment to markdown.
fn convert_html(html: &str) -> String {
    let document = Document::fragment(html);
    let root = document.root();
    let mut renderer = Renderer::default();
    let rendered = renderer.children(&root);
    finalize(&rendered)
}

/// Collapse whitespace that block assembly leaves around blank lines.
fn finalize(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| line.trim_end().to_owned())
        .collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n ") {
        joined = joined.replace("\n\n ", "\n\n");
    }
    while joined.contains(" \n\n") {
        joined = joined.replace(" \n\n", "\n\n");
    }
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined.trim().to_owned()
}

/// Whether a character can occur after a raw-text end-tag name.
fn is_tag_boundary(character: Option<char>) -> bool {
    match character {
        None => true,
        Some(character) => character == '>' || character == '/' || character.is_whitespace(),
    }
}

/// Find the matching raw-text end tag without interpreting markup-like text.
fn find_raw_text_end(lower_html: &[char], name: &str, from: usize) -> Option<usize> {
    let prefix: Vec<char> = format!("</{name}").chars().collect();
    let mut candidate = from;
    while candidate + prefix.len() <= lower_html.len() {
        if lower_html[candidate..candidate + prefix.len()] == prefix[..]
            && is_tag_boundary(lower_html.get(candidate + prefix.len()).copied())
        {
            return Some(candidate);
        }
        candidate += 1;
    }
    None
}

/// Conservatively reject HTML whose lexical element stack crosses the
/// conversion-depth ceiling. The single pass ignores closing tags inside
/// comments, skips raw-text bodies, respects quoted `>` characters, and only
/// accepts a closing tag for the current element; malformed input therefore
/// over-counts rather than hiding nesting.
fn exceeds_conversion_depth(html: &str) -> bool {
    let characters: Vec<char> = html.chars().collect();
    let mut open_elements: Vec<String> = Vec::new();
    let mut offset = 0usize;
    let mut in_comment = false;

    while offset < characters.len() {
        let Some(start) = find_char(&characters, '<', offset) else {
            break;
        };
        if in_comment
            && let Some(end) = find_sequence(&characters, "-->", offset)
            && end < start
        {
            in_comment = false;
            offset = end + 3;
            continue;
        }
        if !in_comment && starts_with_at(&characters, start, "<!--") {
            in_comment = true;
            offset = start + 4;
            continue;
        }

        let mut cursor = start + 1;
        let closing = characters
            .get(cursor)
            .is_some_and(|character| *character == '/');
        if closing {
            cursor += 1;
        }
        let name_start = cursor;
        while characters
            .get(cursor)
            .is_some_and(|character| character.is_ascii_alphanumeric() || *character == '-')
        {
            cursor += 1;
        }
        if cursor == name_start
            || !characters
                .get(name_start)
                .is_some_and(|character| character.is_ascii_alphabetic())
        {
            offset = start + 1;
            continue;
        }

        let name: String = characters[name_start..cursor]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        let mut quote: Option<char> = None;
        while cursor < characters.len() {
            let character = characters[cursor];
            cursor += 1;
            if let Some(open_quote) = quote {
                if character == open_quote {
                    quote = None;
                }
            } else if character == '"' || character == '\'' {
                quote = Some(character);
            } else if character == '>' {
                break;
            }
        }
        if characters.get(cursor.wrapping_sub(1)) != Some(&'>') {
            break;
        }

        if closing {
            if !in_comment && open_elements.last().is_some_and(|open| *open == name) {
                open_elements.pop();
            }
        } else {
            let mut last = cursor.saturating_sub(2);
            while characters.get(last).is_some_and(|c| c.is_whitespace()) {
                if last == 0 {
                    break;
                }
                last -= 1;
            }
            let self_closing = characters.get(last) == Some(&'/');
            if !VOID_ELEMENTS.contains(&name.as_str()) && !self_closing {
                open_elements.push(name.clone());
                if open_elements.len() > MAX_CONVERSION_DEPTH {
                    return true;
                }
                if !in_comment && RAW_TEXT_ELEMENTS.contains(&name.as_str()) {
                    let lower: Vec<char> = characters
                        .iter()
                        .map(|character| character.to_ascii_lowercase())
                        .collect();
                    let Some(end) = find_raw_text_end(&lower, &name, cursor) else {
                        break;
                    };
                    offset = end;
                    continue;
                }
            }
        }
        offset = cursor;
    }
    false
}

fn find_char(characters: &[char], needle: char, from: usize) -> Option<usize> {
    characters
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, character)| **character == needle)
        .map(|(index, _)| index)
}

fn find_sequence(characters: &[char], needle: &str, from: usize) -> Option<usize> {
    let needle: Vec<char> = needle.chars().collect();
    let mut index = from;
    while index + needle.len() <= characters.len() {
        if characters[index..index + needle.len()] == needle[..] {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn starts_with_at(characters: &[char], at: usize, prefix: &str) -> bool {
    let prefix: Vec<char> = prefix.chars().collect();
    at + prefix.len() <= characters.len() && characters[at..at + prefix.len()] == prefix[..]
}

/// Whether an element and its subtree are dropped from the rendered text.
fn is_removed(node: &NodeRef<'_>) -> bool {
    let Some(name) = node.node_name() else {
        return false;
    };
    let name = name.as_ref();
    if REMOVED_ELEMENTS.contains(&name) {
        return true;
    }
    if node.has_attr("hidden") {
        return true;
    }
    if node
        .attr("aria-hidden")
        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if name == "input"
        && node
            .attr("type")
            .is_some_and(|value| value.eq_ignore_ascii_case("hidden"))
    {
        return true;
    }
    node.attr("style").is_some_and(|style| style_hides(&style))
}

/// Whether a `style` attribute declares the element invisible.
fn style_hides(style: &str) -> bool {
    for declaration in style.split(';') {
        let Some(separator) = declaration.find(':') else {
            continue;
        };
        let property = declaration[..separator].trim().to_ascii_lowercase();
        let mut value = declaration[separator + 1..].trim().to_ascii_lowercase();
        if let Some(stripped) = value.strip_suffix("!important") {
            value = stripped.trim_end().to_owned();
        }
        if (property == "display" && value == "none")
            || (property == "visibility" && (value == "hidden" || value == "collapse"))
        {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct Renderer {
    list_depth: usize,
}

impl Renderer {
    fn children(&mut self, node: &NodeRef<'_>) -> String {
        let renderer = self;
        node.children()
            .iter()
            .map(|child| renderer.node(child))
            .collect()
    }

    fn node(&mut self, node: &NodeRef<'_>) -> String {
        if node.is_text() {
            let text = node.text();
            return escape_markdown(&collapse_whitespace(text.as_ref()));
        }
        if !node.is_element() {
            return String::new();
        }
        if is_removed(node) {
            return String::new();
        }
        let Some(name) = node.node_name() else {
            return String::new();
        };
        let name = name.as_ref();
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name[1..].parse::<usize>().unwrap_or(1);
                let content = self.children(node);
                format!("{} {}\n\n", "#".repeat(level), content.trim())
            }
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "aside"
            | "figure" | "figcaption" | "address" | "fieldset" | "form" | "nav" | "dl" | "dt"
            | "dd" => {
                let content = self.children(node);
                format!("{}\n\n", content.trim())
            }
            "ul" => self.list(node, false),
            "ol" => self.list(node, true),
            "li" => self.children(node),
            "blockquote" => {
                let content = self.children(node);
                let quoted = content
                    .trim()
                    .split('\n')
                    .map(|line| format!("> {line}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("{quoted}\n\n")
            }
            "pre" => {
                let content = node.text();
                format!("```\n{}\n```\n\n", content.trim_end())
            }
            "code" => {
                if node.ancestors(None).iter().any(|ancestor| {
                    ancestor
                        .node_name()
                        .is_some_and(|name| name.as_ref() == "pre")
                }) {
                    return self.children(node);
                }
                format!("`{}`", node.text().trim())
            }
            "table" => self.table(node),
            "tr" | "td" | "th" | "thead" | "tbody" | "tfoot" => self.children(node),
            "hr" => "\n\n* * *\n\n".to_owned(),
            "br" => "  \n".to_owned(),
            "a" => self.link(node),
            "img" => {
                let source = node.attr("src").unwrap_or_default();
                if source.is_empty() {
                    String::new()
                } else {
                    let alt = node.attr("alt").unwrap_or_default();
                    format!("![{alt}]({source})")
                }
            }
            "strong" | "b" => {
                let content = self.children(node);
                format!("**{}**", content.trim())
            }
            "em" | "i" => {
                let content = self.children(node);
                format!("_{}_", content.trim())
            }
            "del" | "s" | "strike" => {
                let content = self.children(node);
                format!("~~{}~~", content.trim())
            }
            _ => self.children(node),
        }
    }

    fn list(&mut self, node: &NodeRef<'_>, ordered: bool) -> String {
        self.list_depth += 1;
        let indent = "    ".repeat(self.list_depth.saturating_sub(1));
        let mut items: Vec<String> = Vec::new();
        let mut index = 1usize;
        for child in node.children() {
            let Some(child_name) = child.node_name() else {
                continue;
            };
            if child_name.as_ref() != "li" {
                if child.is_element() {
                    let rendered = self.node(&child);
                    if !rendered.trim().is_empty() {
                        items.push(rendered.trim().to_owned());
                    }
                }
                continue;
            }
            let marker = if ordered {
                format!("{index}.  ")
            } else {
                "-   ".to_owned()
            };
            let content = self.children(&child);
            let content = content.trim().replace("\n\n", "\n");
            items.push(format!("{indent}{marker}{content}"));
            index += 1;
        }
        self.list_depth -= 1;
        format!("{}\n\n", items.join("\n"))
    }

    fn link(&mut self, node: &NodeRef<'_>) -> String {
        let content = self.children(node);
        let label = content.trim();
        let Some(href) = node.attr("href") else {
            return content;
        };
        if href.is_empty() {
            return content;
        }
        format!("[{label}]({href})")
    }

    fn table(&mut self, node: &NodeRef<'_>) -> String {
        let rows = descendant_rows(node);
        if rows.is_empty() {
            return self.children(node);
        }
        let mut lines: Vec<String> = Vec::new();
        for (row_index, row) in rows.iter().enumerate() {
            let cells = row_cells(row);
            if cells.is_empty() {
                continue;
            }
            lines.push(render_row(&cells));
            if is_heading_row(row, &cells, row_index) {
                lines.push(render_border_row(&cells));
            }
        }
        if lines.is_empty() {
            return self.children(node);
        }
        format!("{}\n\n", lines.join("\n"))
    }
}

/// Collect `tr` descendants in document order without entering nested tables.
fn descendant_rows<'a>(table: &NodeRef<'a>) -> Vec<NodeRef<'a>> {
    let mut rows = Vec::new();
    collect_rows(table, &mut rows);
    rows
}

fn collect_rows<'a>(node: &NodeRef<'a>, rows: &mut Vec<NodeRef<'a>>) {
    for child in node.children() {
        if child.node_name().is_some_and(|name| name.as_ref() == "tr") {
            rows.push(child);
        } else if child
            .node_name()
            .is_some_and(|name| name.as_ref() == "table")
        {
            continue;
        } else {
            collect_rows(&child, rows);
        }
    }
}

fn row_cells<'a>(row: &NodeRef<'a>) -> Vec<NodeRef<'a>> {
    row.children()
        .into_iter()
        .filter(|cell| {
            cell.node_name()
                .is_some_and(|name| matches!(name.as_ref(), "td" | "th"))
        })
        .collect()
}

/// Whether this row is the table's Markdown heading row.
fn is_heading_row(row: &NodeRef<'_>, cells: &[NodeRef<'_>], row_index: usize) -> bool {
    let in_thead = row
        .parent()
        .and_then(|parent| parent.node_name())
        .is_some_and(|name| name.as_ref() == "thead");
    let all_headers = cells
        .iter()
        .all(|cell| cell.node_name().is_some_and(|name| name.as_ref() == "th"));
    (in_thead || row_index == 0) && all_headers
}

/// Render one GFM table cell without interpreting HTML span counts.
fn render_cell(content: &str, index: usize) -> String {
    let prefix = if index == 0 { "| " } else { " " };
    let mut escaped = String::new();
    let mut previous_pipe = false;
    for character in content.trim().chars() {
        match character {
            '\n' | '\r' => escaped.push_str("<br>"),
            '|' => {
                if !previous_pipe {
                    escaped.push_str("\\|");
                }
                previous_pipe = true;
                continue;
            }
            other => escaped.push(other),
        }
        previous_pipe = false;
    }
    let width = escaped.encode_utf16().count();
    if width < 3 {
        escaped.push_str(&" ".repeat(3 - width));
    }
    format!("{prefix}{escaped} |")
}

fn render_row(cells: &[NodeRef<'_>]) -> String {
    cells
        .iter()
        .enumerate()
        .map(|(index, cell)| render_cell(&cell.text(), index))
        .collect::<Vec<_>>()
        .join("")
}

/// Map a table-cell alignment to the GFM separator marker.
fn cell_border(cell: &NodeRef<'_>) -> &'static str {
    let alignment = cell
        .attr("align")
        .map(|value| value.to_ascii_lowercase())
        .or_else(|| {
            cell.attr("style").and_then(|style| {
                style.split(';').find_map(|declaration| {
                    let (property, value) = declaration.split_once(':')?;
                    if property.trim().eq_ignore_ascii_case("text-align") {
                        Some(value.trim().to_ascii_lowercase())
                    } else {
                        None
                    }
                })
            })
        })
        .unwrap_or_default();
    match alignment.as_str() {
        "left" => ":---",
        "right" => "---:",
        "center" => ":---:",
        _ => "---",
    }
}

fn render_border_row(cells: &[NodeRef<'_>]) -> String {
    cells
        .iter()
        .enumerate()
        .map(|(index, cell)| render_cell(cell_border(cell), index))
        .collect::<Vec<_>>()
        .join("")
}

/// Escape text with turndown's default markdown rules.
fn escape_markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut at_line_start = true;
    for character in text.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '*' => escaped.push_str("\\*"),
            '`' => escaped.push_str("\\`"),
            '[' => escaped.push_str("\\["),
            ']' => escaped.push_str("\\]"),
            '_' => escaped.push_str("\\_"),
            '-' if at_line_start => escaped.push_str("\\-"),
            '+' if at_line_start => escaped.push_str("\\+"),
            '#' if at_line_start => escaped.push_str("\\#"),
            '>' if at_line_start => escaped.push_str("\\>"),
            other => escaped.push(other),
        }
        at_line_start = character == '\n';
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(content: &str) -> RenderedBody {
        render_body(&WebFetchBody::Html(content.to_owned()), 1_000_000)
    }

    fn render(content: &str) -> String {
        html(content).text
    }

    #[test]
    fn renders_headings_paragraphs_and_links() {
        assert_eq!(
            render("<h1>Title</h1><p>Body text</p>"),
            "# Title\n\nBody text"
        );
        assert_eq!(
            render("<p><a href=\"https://a.test\">link</a></p>"),
            "[link](https://a.test)"
        );
        assert_eq!(
            render("<p><strong>bold <em>italic</em></strong></p>"),
            "**bold _italic_**"
        );
        assert_eq!(render("<blockquote><p>quoted</p></blockquote>"), "> quoted");
    }

    #[test]
    fn renders_gfm_tables_with_alignment() {
        assert_eq!(
            render("<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>"),
            "| A   | B   |\n| --- | --- |\n| 1   | 2   |"
        );
        assert_eq!(
            render(
                "<table><thead><tr><th align=\"left\">L</th><th align=\"right\">R</th><th style=\"text-align:center\">C</th></tr></thead><tbody><tr><td>1</td><td>2</td><td>3</td></tr></tbody></table>"
            ),
            "| L   | R   | C   |\n| :--- | ---: | :---: |\n| 1   | 2   | 3   |"
        );
    }

    #[test]
    fn renders_lists_and_drops_non_content_markup() {
        assert_eq!(
            render("<ul><li>one</li><li>two</li></ul>"),
            "-   one\n-   two"
        );
        assert_eq!(
            render(
                "<style>.x{}</style><script>bad()</script><noscript>ns</noscript><template>template</template><iframe>frame</iframe><object>object</object><embed src=\"hidden\"><p hidden>hidden</p><p aria-hidden=\"true\">aria</p><p style=\"display: none !important\">display</p><p style=\"visibility:collapse\">visibility</p><input type=\"hidden\" value=\"secret\"><p style=\"color red\">Tom &amp; Jerry &copy; R&eacute;sum&eacute;</p><a href=\"https://a.test\">link</a>"
            ),
            "Tom & Jerry © Résumé\n\n[link](https://a.test)"
        );
    }

    #[test]
    fn escapes_underscores_like_turndown() {
        assert_eq!(render("<p>a_b</p>"), "a\\_b");
    }

    #[test]
    fn omits_pathologically_nested_html() {
        let depth = 20_000;
        let pathological = format!("{}x{}", "<div>".repeat(depth), "</div>".repeat(depth));
        assert_eq!(html(&pathological).text, OMITTED_HTML);

        let comments = format!("{}x", "<div><!-- </div> --></span>".repeat(600));
        assert_eq!(html(&comments).text, OMITTED_HTML);
        let abruptly = format!("{}x", "<div><!-->".repeat(600));
        assert_eq!(html(&abruptly).text, OMITTED_HTML);
    }

    #[test]
    fn depth_preflight_accepts_ordinary_markup() {
        let paragraphs = "<p title='>' >x<br   ><img src=\"x\"><input/></p>".repeat(600);
        assert!(!render(&paragraphs).contains("<p"));
        assert_eq!(render("plain text"), "plain text");
        assert_eq!(render("<p>x</p><!-- unfinished"), "x");
        assert_eq!(render("<script>unclosed"), "");
        assert_eq!(render("<script>closed by slash</script/>"), "");
        assert_eq!(render("<script>closed at end</script"), "");
    }

    #[test]
    fn truncates_the_source_before_conversion() {
        let body = render_body(&WebFetchBody::Html("<p>abcdef</p>".to_owned()), 6);
        assert!(body.source_truncated);
        assert_eq!(body.text, "abc");
    }

    #[test]
    fn does_not_expand_spanning_cells() {
        let table = "<table><thead><tr><th colspan=\"1000000\">A</th></tr></thead><tbody><tr><td>B</td></tr></tbody></table>";
        assert_eq!(render(table), "| A   |\n| --- |\n| B   |");
    }
}
