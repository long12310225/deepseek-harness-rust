//! Typed Office tool failures shared by argument checks and content.
//!
//! Ports the codes and OfficeKit-code mapping of
//! `packages/document/tool-document/src/error.ts`.

use std::fmt;

/// Every Office tool failure code this package classifies itself.
pub const OFFICE_TOOL_ERROR_CODES: [&str; 13] = [
    "OFFICE_UNAVAILABLE",
    "OFFICE_BUSY",
    "OFFICE_INPUT_TOO_LARGE",
    "OFFICE_OUTPUT_TOO_LARGE",
    "OFFICE_INVALID_DOCUMENT",
    "OFFICE_UNSUPPORTED_FORMAT",
    "OFFICE_INVALID_REQUEST",
    "OFFICE_INVALID_OUTPUT",
    "OFFICE_TIMEOUT",
    "OFFICE_SOURCE_CHANGED",
    "OFFICE_CONVERSION_FAILED",
    "OFFICE_UNSUPPORTED_REMOTE_WORKSPACE",
    "MODEL_DOES_NOT_SUPPORT_IMAGES",
];

/// One Office tool failure code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeToolErrorCode {
    /// The Office service is missing, not installed, or disposed.
    Unavailable,
    /// The Office service reached its admission limit.
    Busy,
    /// The source exceeds the input byte limit.
    InputTooLarge,
    /// The output or one image exceeds a byte, count, or pixel limit.
    OutputTooLarge,
    /// The source cannot be opened as the declared document type.
    InvalidDocument,
    /// The engine cannot read the source or write the requested format.
    UnsupportedFormat,
    /// The engine rejected a page, sheet, range, resolution, or format.
    InvalidRequest,
    /// The engine produced an unreadable or incomplete output.
    InvalidOutput,
    /// The conversion exceeded its deadline.
    Timeout,
    /// The source changed after its read was authorized.
    SourceChanged,
    /// The engine failed without a more specific class.
    ConversionFailed,
    /// The execution world cannot read the conversion output.
    UnsupportedRemoteWorkspace,
    /// The model route does not declare image input.
    ModelDoesNotSupportImages,
}

impl OfficeToolErrorCode {
    /// The stable wire code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "OFFICE_UNAVAILABLE",
            Self::Busy => "OFFICE_BUSY",
            Self::InputTooLarge => "OFFICE_INPUT_TOO_LARGE",
            Self::OutputTooLarge => "OFFICE_OUTPUT_TOO_LARGE",
            Self::InvalidDocument => "OFFICE_INVALID_DOCUMENT",
            Self::UnsupportedFormat => "OFFICE_UNSUPPORTED_FORMAT",
            Self::InvalidRequest => "OFFICE_INVALID_REQUEST",
            Self::InvalidOutput => "OFFICE_INVALID_OUTPUT",
            Self::Timeout => "OFFICE_TIMEOUT",
            Self::SourceChanged => "OFFICE_SOURCE_CHANGED",
            Self::ConversionFailed => "OFFICE_CONVERSION_FAILED",
            Self::UnsupportedRemoteWorkspace => "OFFICE_UNSUPPORTED_REMOTE_WORKSPACE",
            Self::ModelDoesNotSupportImages => "MODEL_DOES_NOT_SUPPORT_IMAGES",
        }
    }
}

/// Tool failure code for each Office service failure code.
///
/// The OfficeKit code is a wire value from the service; an unknown value maps
/// to `None` rather than being guessed.
#[must_use]
pub fn tool_error_code_for_kit_code(code: &str) -> Option<OfficeToolErrorCode> {
    Some(match code {
        "unavailable" => OfficeToolErrorCode::Unavailable,
        "busy" => OfficeToolErrorCode::Busy,
        "input-too-large" => OfficeToolErrorCode::InputTooLarge,
        "output-too-large" => OfficeToolErrorCode::OutputTooLarge,
        "invalid-document" => OfficeToolErrorCode::InvalidDocument,
        "unsupported-format" => OfficeToolErrorCode::UnsupportedFormat,
        "invalid-request" => OfficeToolErrorCode::InvalidRequest,
        "invalid-output" => OfficeToolErrorCode::InvalidOutput,
        "timeout" => OfficeToolErrorCode::Timeout,
        "source-changed" => OfficeToolErrorCode::SourceChanged,
        "failed" => OfficeToolErrorCode::ConversionFailed,
        _ => return None,
    })
}

/// Typed Office tool failure with a stable code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeToolError {
    /// Stable failure code.
    pub code: OfficeToolErrorCode,
    /// Model-facing refusal.
    pub message: String,
}

impl OfficeToolError {
    /// Build a coded failure.
    #[must_use]
    pub fn new(code: OfficeToolErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for OfficeToolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for OfficeToolError {}
