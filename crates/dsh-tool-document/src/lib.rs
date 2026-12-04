//! Office document tool core: document families, input-dependent argument
//! rules, typed failures, and canonical content projections.
//!
//! Ports the pure modules of `packages/document/tool-document` (`formats.ts`,
//! `error.ts`, and `content.ts`). The tool registrations, skill activation,
//! filesystem reads, attachment store, and Office kit execution live in the
//! host.

#![forbid(unsafe_code)]

mod content;
mod error;
mod formats;
mod tools;

pub use content::{
    OfficeFileOperation, OfficeFileValue, OfficeRenderValue, OfficeRenderedImage,
    OriginalDimensions, render_file_content, render_images_content,
};
pub use error::{
    OFFICE_TOOL_ERROR_CODES, OfficeToolError, OfficeToolErrorCode, tool_error_code_for_kit_code,
};
pub use formats::{
    DECLARED_PARAMETERS, DocumentRenderer, OUTPUT_FORMATS, OfficeConversionFormat,
    OfficeConvertArgs, OfficeFamily, OfficeOperation, OfficeRecalculateArgs,
    OfficeRecalculationFormat, OfficeRenderArgs, OfficeToolName, RECALCULATION_FORMATS, args_error,
    check_conversion_arguments, check_parameter_names, check_render_arguments, conversion_outputs,
    extension_of, input_family,
};
pub use tools::{DocumentImageMode, DocumentToolConfig, DocumentTools};

#[cfg(test)]
mod tests;
