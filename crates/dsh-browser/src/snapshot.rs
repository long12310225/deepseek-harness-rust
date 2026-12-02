//! The accessibility projection the model receives.
//!
//! Port of the pinned Playwright MCP server's `browser_snapshot` text: an
//! ARIA-shaped tree rendered as YAML lines, where every node that carries
//! content has a stable `[ref=eN]` reference the action tools accept as their
//! `target`.
//!
//! The tree is produced by the Node helper (`tools/browser-host/host.mjs`) from
//! the live document; this module owns the rendering, the reference lookup, the
//! snapshot cut (`depth`), and the `browser_find` snippet projection.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One node of the projected accessibility tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SnapshotNode {
    /// An element node: role, optional accessible name, properties, children.
    Element(ElementNode),
    /// A text run (`- text: …`).
    Text {
        /// The text content.
        text: String,
    },
}

/// One element in the projected tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ElementNode {
    /// ARIA role (`generic`, `heading`, `button`, …).
    pub role: String,
    /// Accessible name, when the element has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Reference this snapshot assigns; actions use it as their `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Extra properties rendered as `[prop]` (`active`, `level=1`, `cursor=pointer`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<String>,
    /// `- /url: …` child line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// `- /placeholder: …` child line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Viewport-relative bounding box, in CSS pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#box: Option<[f64; 4]>,
    /// Nested nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SnapshotNode>,
}

impl ElementNode {
    /// The node's own YAML line without indentation.
    ///
    /// Property order is the pinned server's: ARIA properties first, then the
    /// reference, then the pointer cursor hint.
    #[must_use]
    pub fn line(&self) -> String {
        let mut line = format!("- {}", self.role);
        if let Some(name) = &self.name {
            line.push(' ');
            line.push('"');
            line.push_str(&escape_name(name));
            line.push('"');
        }
        for property in &self.props {
            if property == "cursor=pointer" {
                continue;
            }
            line.push_str(&format!(" [{property}]"));
        }
        if let Some(reference) = &self.reference {
            line.push_str(&format!(" [ref={reference}]"));
        }
        if self
            .props
            .iter()
            .any(|property| property == "cursor=pointer")
        {
            line.push_str(" [cursor=pointer]");
        }
        if let Some(box_) = self.r#box {
            line.push_str(&format!(
                " [box={},{},{},{}]",
                trim_number(box_[0]),
                trim_number(box_[1]),
                trim_number(box_[2]),
                trim_number(box_[3])
            ));
        }
        line
    }

    /// Whether this node has child lines (`:` suffix).
    fn has_children(&self) -> bool {
        !self.children.is_empty() || self.url.is_some() || self.placeholder.is_some()
    }

    /// The inline text of a node whose only child is a single text run.
    fn inline_text(&self) -> Option<&str> {
        match self.children.as_slice() {
            [SnapshotNode::Text { text }] if !text.contains('\n') && text.len() <= 200 => {
                Some(text)
            }
            _ => None,
        }
    }
}

/// Render one node and its subtree as snapshot lines.
#[must_use]
pub fn render_yaml(node: &SnapshotNode) -> String {
    let mut lines = Vec::new();
    render_node(node, 0, &mut lines);
    lines.join("\n")
}

/// Render a whole projected tree (one root) as snapshot text.
#[must_use]
pub fn render_tree(root: &SnapshotNode) -> String {
    render_yaml(root)
}

fn render_node(node: &SnapshotNode, depth: usize, lines: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    match node {
        SnapshotNode::Text { text } => {
            for (index, line) in text.split('\n').enumerate() {
                if index == 0 {
                    lines.push(format!("{indent}- text: {}", escape_text(line)));
                } else {
                    lines.push(format!("{indent}  {}", escape_text(line)));
                }
            }
        }
        SnapshotNode::Element(element) => {
            let inline = element.inline_text();
            let mut line = format!("{indent}{}", element.line());
            if let Some(text) = inline {
                line.push_str(&format!(": {}", escape_text(text)));
            } else if element.has_children() {
                line.push(':');
            }
            lines.push(line);
            if let Some(url) = &element.url {
                lines.push(format!("{indent}  - /url: {url}"));
            }
            if let Some(placeholder) = &element.placeholder {
                lines.push(format!("{indent}  - /placeholder: {placeholder}"));
            }
            let skip_text_child = inline.is_some();
            for child in &element.children {
                if skip_text_child && matches!(child, SnapshotNode::Text { .. }) {
                    continue;
                }
                render_node(child, depth + 1, lines);
            }
        }
    }
}

/// Escape a name so it stays inside its double quotes.
fn escape_name(name: &str) -> String {
    name.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

/// Escape a text run: newlines are already split, so only control spacing.
fn escape_text(text: &str) -> String {
    text.replace('\u{0}', "")
}

/// Trim a coordinate the way the pinned server prints boxes.
fn trim_number(value: f64) -> String {
    if (value.fract()).abs() < f64::EPSILON {
        format!("{}", value as i64)
    } else {
        format!("{value:.2}")
    }
}

/// Every reference in the tree, with the role and name it addresses.
#[must_use]
pub fn references(root: &SnapshotNode) -> BTreeMap<String, (String, Option<String>)> {
    let mut map = BTreeMap::new();
    collect_references(root, &mut map);
    map
}

fn collect_references(node: &SnapshotNode, map: &mut BTreeMap<String, (String, Option<String>)>) {
    if let SnapshotNode::Element(element) = node {
        if let Some(reference) = &element.reference {
            map.insert(
                reference.clone(),
                (element.role.clone(), element.name.clone()),
            );
        }
        for child in &element.children {
            collect_references(child, map);
        }
    }
}

/// The node whose reference matches, if any.
#[must_use]
pub fn node_by_reference<'a>(root: &'a SnapshotNode, reference: &str) -> Option<&'a ElementNode> {
    match root {
        SnapshotNode::Text { .. } => None,
        SnapshotNode::Element(element) => {
            if element.reference.as_deref() == Some(reference) {
                return Some(element);
            }
            element
                .children
                .iter()
                .find_map(|child| node_by_reference(child, reference))
        }
    }
}

/// Cut the tree at `depth` levels below the root (0 keeps the root alone).
#[must_use]
pub fn limit_depth(node: &SnapshotNode, depth: u32) -> SnapshotNode {
    match node {
        SnapshotNode::Text { text } => SnapshotNode::Text { text: text.clone() },
        SnapshotNode::Element(element) => {
            let children = if depth == 0 {
                Vec::new()
            } else {
                element
                    .children
                    .iter()
                    .map(|child| limit_depth(child, depth - 1))
                    .collect()
            };
            SnapshotNode::Element(ElementNode {
                children,
                ..element.clone()
            })
        }
    }
}

/// How one `browser_find` match renders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindMatch {
    /// The lines of the snippet, path from the root first.
    pub lines: Vec<String>,
}

/// A matcher for `browser_find`.
#[derive(Clone, Debug)]
pub enum Matcher {
    /// Case-insensitive plain-text substring; the original text is kept for the
    /// result header.
    Text {
        /// The search text as the caller wrote it.
        text: String,
    },
    /// A regular expression with the caller's original pattern for the header.
    Regex {
        /// The compiled expression.
        compiled: regex::Regex,
        /// The pattern as written, including delimiters and flags.
        pattern: String,
    },
}

impl Matcher {
    /// Compile a matcher from the tool arguments, rejecting the ambiguous pair.
    pub fn build(text: Option<&str>, pattern: Option<&str>) -> Result<Self, String> {
        match (text, pattern) {
            (Some(_), Some(_)) => Err("provide either text or regex, not both".to_owned()),
            (Some(text), None) => Ok(Self::Text {
                text: text.to_owned(),
            }),
            (None, Some(pattern)) => {
                let compiled = compile_regex(pattern)
                    .map_err(|error| format!("invalid regular expression: {error}"))?;
                Ok(Self::Regex {
                    compiled,
                    pattern: pattern.to_owned(),
                })
            }
            (None, None) => Err("provide either text or regex".to_owned()),
        }
    }

    /// Whether the node's role, name, or text matches.
    #[must_use]
    pub fn matches(&self, node: &SnapshotNode) -> bool {
        match self {
            Self::Text { text } => {
                let needle = text.to_lowercase();
                match node {
                    SnapshotNode::Text { text } => text.to_lowercase().contains(&needle),
                    SnapshotNode::Element(element) => {
                        element
                            .name
                            .as_deref()
                            .is_some_and(|name| name.to_lowercase().contains(&needle))
                            || element.role.to_lowercase().contains(&needle)
                    }
                }
            }
            Self::Regex { compiled, .. } => match node {
                SnapshotNode::Text { text } => compiled.is_match(text),
                SnapshotNode::Element(element) => {
                    element
                        .name
                        .as_deref()
                        .is_some_and(|name| compiled.is_match(name))
                        || compiled.is_match(&element.role)
                }
            },
        }
    }

    /// The pattern as the result header prints it.
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Text { text } => format!("\"{text}\""),
            Self::Regex { pattern, .. } => pattern.clone(),
        }
    }
}

/// Compile a `browser_find` pattern, accepting the `/pattern/flags` form.
fn compile_regex(pattern: &str) -> Result<regex::Regex, regex::Error> {
    if let Some(rest) = pattern.strip_prefix('/')
        && let Some(end) = rest.rfind('/')
    {
        let (body, flags) = rest.split_at(end);
        let flags = &flags[1..];
        let mut builder = regex::RegexBuilder::new(body);
        builder.case_insensitive(flags.contains('i'));
        builder.multi_line(flags.contains('m'));
        builder.dot_matches_new_line(flags.contains('s'));
        return builder.build();
    }
    regex::Regex::new(pattern)
}

/// Collect the `browser_find` snippets: the matching nodes under their path.
///
/// Each snippet is the ancestor chain plus a few sibling lines around the match,
/// mirroring the pinned server's "snippet" output.
#[must_use]
pub fn find(root: &SnapshotNode, matcher: &Matcher, context: usize) -> Vec<FindMatch> {
    let mut matches = Vec::new();
    let mut ancestors: Vec<ElementNode> = Vec::new();
    walk_find(root, matcher, context, &mut ancestors, &mut matches);
    matches
}

fn walk_find(
    node: &SnapshotNode,
    matcher: &Matcher,
    context: usize,
    ancestors: &mut Vec<ElementNode>,
    matches: &mut Vec<FindMatch>,
) {
    let SnapshotNode::Element(element) = node else {
        return;
    };
    ancestors.push(element.clone());
    for (index, child) in element.children.iter().enumerate() {
        if matcher.matches(child) {
            let mut lines: Vec<String> = ancestors
                .iter()
                .map(|ancestor| format!("{}:", ancestor.line()))
                .collect();
            let depth = ancestors.len();
            let start = index.saturating_sub(context);
            for sibling in &element.children[start..=index] {
                render_node(sibling, depth, &mut lines);
            }
            matches.push(FindMatch { lines });
        }
        walk_find(child, matcher, context, ancestors, matches);
    }
    ancestors.pop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> SnapshotNode {
        serde_json::from_value(json!({
            "kind": "element",
            "role": "generic",
            "reference": "e1",
            "props": ["active"],
            "children": [
                {"kind": "element", "role": "heading", "name": "Browser integration works", "reference": "e2", "props": ["level=1"]},
                {"kind": "element", "role": "paragraph", "reference": "e3", "children": [{"kind": "text", "text": "idle"}]},
                {"kind": "element", "role": "button", "name": "Click me", "reference": "e4"},
                {"kind": "element", "role": "generic", "reference": "e5", "children": [
                    {"kind": "text", "text": "Name"},
                    {"kind": "element", "role": "textbox", "name": "Name", "reference": "e6", "placeholder": "Your name", "children": [
                        {"kind": "text", "text": "Ada"}
                    ]}
                ]},
                {"kind": "element", "role": "paragraph"},
                {"kind": "element", "role": "link", "name": "Second page", "reference": "e8", "props": ["cursor=pointer"], "url": "/second.html"}
            ]
        }))
        .expect("fixture")
    }

    #[test]
    fn renders_the_pinned_snapshot_format() {
        let expected = concat!(
            "- generic [active] [ref=e1]:\n",
            "  - heading \"Browser integration works\" [level=1] [ref=e2]\n",
            "  - paragraph [ref=e3]: idle\n",
            "  - button \"Click me\" [ref=e4]\n",
            "  - generic [ref=e5]:\n",
            "    - text: Name\n",
            "    - textbox \"Name\" [ref=e6]: Ada\n",
            "      - /placeholder: Your name\n",
            "  - paragraph\n",
            "  - link \"Second page\" [ref=e8] [cursor=pointer]:\n",
            "    - /url: /second.html",
        );
        assert_eq!(render_yaml(&fixture()), expected);
    }

    #[test]
    fn renders_boxes_and_escaping() {
        let node = SnapshotNode::Element(ElementNode {
            role: "link".to_owned(),
            name: Some("say \"hi\"".to_owned()),
            reference: Some("e2".to_owned()),
            r#box: Some([1.0, 2.5, 30.0, 4.0]),
            ..ElementNode::default()
        });
        assert_eq!(
            render_yaml(&node),
            "- link \"say \\\"hi\\\"\" [ref=e2] [box=1,2.50,30,4]"
        );
    }

    #[test]
    fn maps_references_to_roles_and_names() {
        let references = references(&fixture());
        assert_eq!(
            references.get("e4"),
            Some(&("button".to_owned(), Some("Click me".to_owned())))
        );
        assert_eq!(
            node_by_reference(&fixture(), "e3").map(|n| n.role.as_str()),
            Some("paragraph")
        );
        assert_eq!(node_by_reference(&fixture(), "e999"), None);
    }

    #[test]
    fn limits_the_tree_depth() {
        let root_only = limit_depth(&fixture(), 0);
        let rendered = render_yaml(&root_only);
        assert_eq!(rendered, "- generic [active] [ref=e1]");
        assert!(!rendered.contains("paragraph"));

        let one_level = render_yaml(&limit_depth(&fixture(), 1));
        assert!(one_level.contains("paragraph"));
        assert!(
            !one_level.contains("textbox"),
            "children of children are cut"
        );
        assert!(
            one_level.contains("/url"),
            "a kept child keeps its own child lines"
        );
    }

    #[test]
    fn find_matches_text_and_regex() {
        let matcher = Matcher::build(Some("submit"), None).expect("text");
        assert!(matches!(matcher, Matcher::Text { .. }));
        let nothing = find(&fixture(), &matcher, 2);
        assert!(nothing.is_empty());

        let matcher = Matcher::build(None, Some("/click/i")).expect("regex");
        let matches = find(&fixture(), &matcher, 2);
        assert_eq!(matches.len(), 1);
        let joined = matches[0].lines.join("\n");
        assert!(joined.contains("- generic [active] [ref=e1]:"));
        assert!(joined.contains("- button \"Click me\" [ref=e4]"));

        let matcher = Matcher::build(Some("name"), None).expect("text");
        let matches = find(&fixture(), &matcher, 2);
        assert!(!matches.is_empty());
        assert!(
            matches
                .iter()
                .any(|entry| entry.lines.join("\n").contains("textbox \"Name\"")),
            "a named textbox is reachable from the snippet"
        );

        assert_eq!(
            Matcher::build(Some("a"), Some("b")).expect_err("both"),
            "provide either text or regex, not both"
        );
        assert_eq!(
            Matcher::build(None, None).expect_err("neither"),
            "provide either text or regex"
        );
        assert!(Matcher::build(None, Some("/(/")).is_err());
    }

    #[test]
    fn matcher_display_round_trips() {
        assert_eq!(
            Matcher::build(Some("Submit"), None)
                .expect("text")
                .display(),
            "\"Submit\""
        );
        assert_eq!(
            Matcher::build(None, Some("/x/i")).expect("regex").display(),
            "/x/i"
        );
    }
}
