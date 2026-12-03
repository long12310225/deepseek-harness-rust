//! The LSP seam vocabulary: normalized operations, positions, ranges, locations,
//! hover content, and the closed result union.
//!
//! Ports the types of `packages/lsp/lsp/src/types.ts`. Positions and ranges are
//! zero-based UTF-16, matching the protocol.

/// The four semantic queries the seam exposes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LspOperation {
    /// `textDocument/definition`.
    GoToDefinition,
    /// `textDocument/references`.
    FindReferences,
    /// `textDocument/implementation`.
    GoToImplementation,
    /// `textDocument/hover`.
    Hover,
}

impl LspOperation {
    /// The camelCase operation name used in diagnostics.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GoToDefinition => "goToDefinition",
            Self::FindReferences => "findReferences",
            Self::GoToImplementation => "goToImplementation",
            Self::Hover => "hover",
        }
    }
}

/// A zero-based UTF-16 cursor position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LspPosition {
    /// Zero-based line.
    pub line: i64,
    /// Zero-based UTF-16 code-unit offset within the line.
    pub character: i64,
}

/// A zero-based UTF-16 half-open range `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LspRange {
    /// Inclusive start.
    pub start: LspPosition,
    /// Exclusive end.
    pub end: LspPosition,
}

/// One resolved location: a document URI and the range within it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspLocation {
    /// The target document URI, verbatim from the server.
    pub uri: String,
    /// The range within the target document.
    pub range: LspRange,
}

/// Normalized hover content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspHover {
    /// Markdown or plaintext body.
    pub contents: String,
    /// The range the hover applies to, when the server supplied one.
    pub range: Option<LspRange>,
}

/// A caller's normalized query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspQueryRequest {
    /// Which semantic query to run.
    pub operation: LspOperation,
    /// Source file (relative to `workspace_root` or absolute).
    pub file_path: String,
    /// Zero-based UTF-16 cursor position.
    pub position: LspPosition,
    /// Workspace root the provider resolves against and indexes.
    pub workspace_root: String,
}

/// A request as a provider receives it: the caller request plus the derived
/// language id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspProviderQuery {
    /// Which semantic query to run.
    pub operation: LspOperation,
    /// Source file (relative to `workspace_root` or absolute).
    pub file_path: String,
    /// Zero-based UTF-16 cursor position.
    pub position: LspPosition,
    /// Workspace root the provider resolves against and indexes.
    pub workspace_root: String,
    /// LSP language id for the file's extension.
    pub language_id: String,
}

/// The closed result union.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspQueryResult {
    /// Navigation result.
    Locations {
        /// Normalized locations.
        locations: Vec<LspLocation>,
        /// The provider's canonical `file:` URI for the workspace root.
        resolved_workspace_uri: String,
    },
    /// Hover result, or `None` when there is no content.
    Hover {
        /// Normalized hover.
        hover: Option<LspHover>,
    },
}
