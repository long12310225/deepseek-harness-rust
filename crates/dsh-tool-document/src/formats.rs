//! Office document families, accepted formats, and input-dependent argument
//! rules.
//!
//! Ports `packages/document/tool-document/src/formats.ts`.

use std::collections::HashSet;

pub use dsh_office_kit::{DocumentRenderer, OfficeConversionFormat, OfficeRecalculationFormat};
use dsh_tools::ToolError;
use serde_json::Value;

/// Operation requested by one Office tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeOperation {
    /// Render document pages or worksheet areas as images.
    Render,
    /// Convert one document to another format.
    Convert,
    /// Recalculate one workbook.
    Recalculate,
}

impl OfficeOperation {
    /// The lowercase operation name used in refusals.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Render => "render",
            Self::Convert => "convert",
            Self::Recalculate => "recalculate",
        }
    }
}

/// Document family selected by an input extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeFamily {
    /// Word-processing document.
    Text,
    /// Workbook.
    Spreadsheet,
    /// Presentation deck.
    Presentation,
    /// PDF.
    Pdf,
}

/// Model-facing Office tool name.
#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeToolName {
    /// `document_render`.
    DocumentRender,
    /// `document_convert`.
    DocumentConvert,
    /// `document_recalculate`.
    DocumentRecalculate,
}

impl OfficeToolName {
    /// The snake-case tool name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DocumentRender => "document_render",
            Self::DocumentConvert => "document_convert",
            Self::DocumentRecalculate => "document_recalculate",
        }
    }
}

/// Every conversion output format.
pub const OUTPUT_FORMATS: [OfficeConversionFormat; 9] = [
    OfficeConversionFormat::Pdf,
    OfficeConversionFormat::Docx,
    OfficeConversionFormat::Odt,
    OfficeConversionFormat::Txt,
    OfficeConversionFormat::Xlsx,
    OfficeConversionFormat::Ods,
    OfficeConversionFormat::Csv,
    OfficeConversionFormat::Pptx,
    OfficeConversionFormat::Odp,
];

/// Every recalculation output format.
pub const RECALCULATION_FORMATS: [OfficeRecalculationFormat; 2] = [
    OfficeRecalculationFormat::Xlsx,
    OfficeRecalculationFormat::Ods,
];

const TEXT_OUTPUTS: [OfficeConversionFormat; 4] = [
    OfficeConversionFormat::Pdf,
    OfficeConversionFormat::Docx,
    OfficeConversionFormat::Odt,
    OfficeConversionFormat::Txt,
];
const SPREADSHEET_OUTPUTS: [OfficeConversionFormat; 4] = [
    OfficeConversionFormat::Pdf,
    OfficeConversionFormat::Xlsx,
    OfficeConversionFormat::Ods,
    OfficeConversionFormat::Csv,
];
const PRESENTATION_OUTPUTS: [OfficeConversionFormat; 3] = [
    OfficeConversionFormat::Pdf,
    OfficeConversionFormat::Pptx,
    OfficeConversionFormat::Odp,
];

/// Conversion outputs per input family; PDF has none.
#[must_use]
pub fn conversion_outputs(family: OfficeFamily) -> &'static [OfficeConversionFormat] {
    match family {
        OfficeFamily::Text => &TEXT_OUTPUTS,
        OfficeFamily::Spreadsheet => &SPREADSHEET_OUTPUTS,
        OfficeFamily::Presentation => &PRESENTATION_OUTPUTS,
        OfficeFamily::Pdf => &[],
    }
}

/// Argument keys each Office tool declares, in tool order.
pub const DECLARED_PARAMETERS: &[(OfficeToolName, &[&str])] = &[
    (
        OfficeToolName::DocumentRender,
        &["input", "pages", "sheet", "range", "dpi", "renderer"],
    ),
    (
        OfficeToolName::DocumentConvert,
        &["input", "format", "sheet"],
    ),
    (OfficeToolName::DocumentRecalculate, &["input", "format"]),
];

/// Arguments for rendering document pages or worksheet areas.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficeRenderArgs {
    /// Input path.
    pub input: String,
    /// Distinct one-based pages or slides.
    pub pages: Option<Vec<f64>>,
    /// Exact worksheet name.
    pub sheet: Option<String>,
    /// A1 rectangle inside `sheet`.
    pub range: Option<String>,
    /// Raster resolution.
    pub dpi: Option<f64>,
    /// Exclusive rendering backend.
    pub renderer: Option<DocumentRenderer>,
}

/// Arguments for converting a document.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficeConvertArgs {
    /// Input path.
    pub input: String,
    /// Output format.
    pub format: OfficeConversionFormat,
    /// Exact worksheet name, accepted only for CSV.
    pub sheet: Option<String>,
}

/// Arguments for recalculating a workbook.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficeRecalculateArgs {
    /// Input path.
    pub input: String,
    /// Output format.
    pub format: OfficeRecalculationFormat,
}

/// Build the oracle's `ToolArgsError`-equivalent failure.
#[must_use]
pub fn args_error(violations: &[String]) -> ToolError {
    ToolError::new(
        "INVALID_ARGS",
        format!("invalid arguments: {}", violations.join("; ")),
    )
}

/// Refuse argument keys the called tool does not declare.
///
/// # Errors
///
/// The first undeclared key, naming the Office tools that accept it, or the
/// called tool when none does.
pub fn check_parameter_names(
    tool: OfficeToolName,
    args: &serde_json::Map<String, Value>,
) -> Result<(), ToolError> {
    let declared = DECLARED_PARAMETERS
        .iter()
        .find(|(name, _)| *name == tool)
        .map_or(&[][..], |(_, names)| *names);
    for key in args.keys() {
        if declared.contains(&key.as_str()) {
            continue;
        }
        let owners: Vec<&str> = DECLARED_PARAMETERS
            .iter()
            .filter(|(_, names)| names.contains(&key.as_str()))
            .map(|(name, _)| name.as_str())
            .collect();
        let violation = if owners.is_empty() {
            format!("{} does not accept {key}", tool.as_str())
        } else {
            format!("{key} applies only to {}", owners.join(" or "))
        };
        return Err(args_error(&[violation]));
    }
    Ok(())
}

/// Lowercase file extension of a path without its dot.
#[must_use]
pub fn extension_of(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    }
}

fn family_of(extension: &str) -> Option<OfficeFamily> {
    Some(match extension {
        "doc" | "docx" | "odt" => OfficeFamily::Text,
        "xls" | "xlsx" | "ods" => OfficeFamily::Spreadsheet,
        "ppt" | "pptx" | "odp" => OfficeFamily::Presentation,
        "pdf" => OfficeFamily::Pdf,
        _ => return None,
    })
}

/// Select the document family of an input for one operation.
///
/// # Errors
///
/// The oracle's argument refusal naming the formats the operation accepts.
pub fn input_family(operation: OfficeOperation, path: &str) -> Result<OfficeFamily, ToolError> {
    let family = family_of(&extension_of(path));
    if operation == OfficeOperation::Recalculate {
        return if family == Some(OfficeFamily::Spreadsheet) {
            Ok(OfficeFamily::Spreadsheet)
        } else {
            Err(args_error(&[format!(
                "cannot recalculate \"{path}\": recalculate accepts xls, xlsx, or ods workbooks"
            )]))
        };
    }
    if let Some(family) = family
        && !(family == OfficeFamily::Pdf && operation == OfficeOperation::Convert)
    {
        return Ok(family);
    }
    let accepted = if operation == OfficeOperation::Render {
        "doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf"
    } else {
        "doc, docx, odt, xls, xlsx, ods, ppt, pptx, or odp"
    };
    Err(args_error(&[format!(
        "cannot {} \"{}\": {} accepts {} files",
        operation.as_str(),
        path,
        operation.as_str(),
        accepted
    )]))
}

fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// Check render selections that the tool schema subset cannot express.
///
/// # Errors
///
/// The oracle's argument refusal naming the misplaced or malformed selection.
pub fn check_render_arguments(
    args: &OfficeRenderArgs,
    family: OfficeFamily,
) -> Result<(), ToolError> {
    if let Some(pages) = &args.pages {
        if family == OfficeFamily::Spreadsheet {
            return Err(args_error(&[
                "pages does not apply to spreadsheets; select sheet and range instead".to_owned(),
            ]));
        }
        let mut seen = HashSet::new();
        let valid = !pages.is_empty()
            && pages
                .iter()
                .all(|page| is_safe_integer(*page) && *page >= 1.0)
            && pages.iter().all(|page| seen.insert(*page as i64));
        if !valid {
            return Err(args_error(&[
                "pages must list distinct one-based page numbers".to_owned(),
            ]));
        }
    }
    if family != OfficeFamily::Spreadsheet && args.sheet.is_some() {
        return Err(args_error(&[
            "sheet applies only to spreadsheets".to_owned()
        ]));
    }
    if args.range.is_some() && args.sheet.is_none() {
        return Err(args_error(&["range requires sheet".to_owned()]));
    }
    if args
        .sheet
        .as_ref()
        .is_some_and(|sheet| sheet.trim().is_empty())
    {
        return Err(args_error(&[
            "sheet must be an exact worksheet name".to_owned()
        ]));
    }
    if let Some(dpi) = args.dpi
        && (!is_safe_integer(dpi) || !(24.0..=600.0).contains(&dpi))
    {
        return Err(args_error(&[
            "dpi must be an integer from 24 to 600".to_owned()
        ]));
    }
    if args.renderer == Some(DocumentRenderer::Poppler) && family != OfficeFamily::Pdf {
        return Err(args_error(&[
            "renderer poppler renders only pdf; omit renderer or choose libreoffice".to_owned(),
        ]));
    }
    Ok(())
}

/// Check conversion formats and worksheet selection against the input family.
///
/// # Errors
///
/// The oracle's argument refusal naming the formats available for this input,
/// or a misplaced worksheet selection.
pub fn check_conversion_arguments(
    args: &OfficeConvertArgs,
    family: OfficeFamily,
) -> Result<(), ToolError> {
    let accepted = conversion_outputs(family);
    if !accepted.contains(&args.format) {
        let formats: Vec<&str> = accepted.iter().map(|format| format.as_str()).collect();
        return Err(args_error(&[format!(
            "cannot convert \"{}\" to {}: this file converts to {}",
            args.input,
            args.format.as_str(),
            formats.join(", ")
        )]));
    }
    if args.sheet.is_some() && args.format != OfficeConversionFormat::Csv {
        return Err(args_error(&[
            "sheet applies only to CSV conversion".to_owned()
        ]));
    }
    if args
        .sheet
        .as_ref()
        .is_some_and(|sheet| sheet.trim().is_empty())
    {
        return Err(args_error(&[
            "sheet must be an exact worksheet name".to_owned()
        ]));
    }
    Ok(())
}
