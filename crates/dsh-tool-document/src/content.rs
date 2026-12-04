//! Canonical Office tool results and their model-facing content.
//!
//! Ports `packages/document/tool-document/src/content.ts`.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::formats::DocumentRenderer;

/// Stored dimensions before attachment normalization reduced an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OriginalDimensions {
    /// Source width in pixels.
    pub width: u64,
    /// Source height in pixels.
    pub height: u64,
}

/// One rendered image and the document location it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficeRenderedImage {
    /// Stored media type.
    pub media_type: String,
    /// Stored byte length.
    pub bytes: u64,
    /// Stored width in pixels.
    pub width: u64,
    /// Stored height in pixels.
    pub height: u64,
    /// Source dimensions when normalization reduced the image.
    pub original_dimensions: Option<OriginalDimensions>,
    /// One-based page or slide.
    pub page: Option<u64>,
    /// Worksheet of a worksheet area.
    pub sheet: Option<String>,
    /// A1 rectangle of a worksheet area.
    pub range: Option<String>,
    /// Durable attachment identity.
    pub attachment_id: String,
    /// Host path of the stored image, when the port's attachment sink wrote one.
    pub path: Option<PathBuf>,
}

/// Canonical result of `document_render`.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficeRenderValue {
    /// Canonical absolute input path.
    pub path: String,
    /// Pages, slides, or visible worksheets in the document.
    pub page_count: u64,
    /// Raster resolution used.
    pub dpi: u32,
    /// Rendered images in document order.
    pub images: Vec<OfficeRenderedImage>,
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
    /// Backend that rendered the images.
    pub renderer: DocumentRenderer,
}

/// Which file-producing operation produced a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeFileOperation {
    /// `document_convert`.
    Convert,
    /// `document_recalculate`.
    Recalculate,
}

/// Canonical result of `document_convert` and `document_recalculate`.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficeFileValue {
    /// The producing operation.
    pub operation: OfficeFileOperation,
    /// Canonical absolute input path.
    pub path: String,
    /// Absolute path of the temporary output file.
    pub file: String,
    /// Output format wire name.
    pub format: String,
    /// Output byte length.
    pub bytes: u64,
    /// Page count the converter reports.
    pub page_count: Option<u64>,
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
}

fn fonts_line(missing_fonts: &[String]) -> String {
    if missing_fonts.is_empty() {
        String::new()
    } else {
        format!(
            "\nFonts not installed and substituted: {}.",
            missing_fonts.join(", ")
        )
    }
}

fn location(image: &OfficeRenderedImage) -> String {
    if let Some(page) = image.page {
        return format!("Page {page}");
    }
    match (&image.sheet, &image.range) {
        (Some(sheet), Some(range)) => format!("Sheet \"{sheet}\" {range}"),
        (Some(sheet), None) => format!("Sheet \"{sheet}\""),
        (None, _) => "Image".to_owned(),
    }
}

/// Project a render into a summary, then one label and image per page or area.
#[must_use]
pub fn render_images_content(value: &OfficeRenderValue) -> Vec<Value> {
    let count = value.images.len();
    let plural = if count == 1 { "" } else { "s" };
    let mut blocks = vec![json!({
        "type": "text",
        "text": format!(
            "Rendered {count} image{plural} of {} ({} in the document) at {} DPI with {}.{}",
            value.path,
            value.page_count,
            value.dpi,
            value.renderer.as_str(),
            fonts_line(&value.missing_fonts)
        ),
    })];
    for image in &value.images {
        blocks.push(json!({
            "type": "text",
            "text": format!("{}: {}x{} px", location(image), image.width, image.height),
        }));
        let mut attachment = json!({
            "attachmentId": image.attachment_id,
            "mediaType": image.media_type,
            "bytes": image.bytes,
            "width": image.width,
            "height": image.height,
        });
        if let Some(path) = &image.path {
            attachment["path"] = json!(path.to_string_lossy());
        }
        if let Some(original) = image.original_dimensions {
            attachment["originalDimensions"] =
                json!({"width": original.width, "height": original.height});
        }
        blocks.push(json!({"type": "image", "attachment": attachment}));
    }
    blocks
}

/// Project a conversion or recalculation into its temporary file and copy
/// instruction.
#[must_use]
pub fn render_file_content(value: &OfficeFileValue) -> Vec<Value> {
    let verb = match value.operation {
        OfficeFileOperation::Convert => "Converted",
        OfficeFileOperation::Recalculate => "Recalculated",
    };
    let pages = value.page_count.map_or_else(String::new, |count| {
        let plural = if count == 1 { "" } else { "s" };
        format!(", {count} page{plural}")
    });
    vec![json!({
        "type": "text",
        "text": format!(
            "{verb} {} to {} ({} bytes{pages}): {}\nCopy this temporary file to its destination with the shell now; it may be deleted after a retention period or to free space, and is deleted when this conversation ends.{}",
            value.path,
            value.format,
            value.bytes,
            value.file,
            fonts_line(&value.missing_fonts)
        ),
    })]
}
