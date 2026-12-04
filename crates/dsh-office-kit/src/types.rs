//! Office conversion vocabulary shared by the queue, engines, and tools.
//!
//! Ports the types of `packages/document/office-kit/src/{types,identity,queue}.ts`
//! needed by the host-independent queue.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::OfficeKitError;

/// Format-conversion output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OfficeConversionFormat {
    /// PDF.
    Pdf,
    /// Office Open XML word-processing document.
    Docx,
    /// OpenDocument text.
    Odt,
    /// Plain text.
    Txt,
    /// Office Open XML workbook.
    Xlsx,
    /// OpenDocument spreadsheet.
    Ods,
    /// Comma-separated values.
    Csv,
    /// Office Open XML presentation.
    Pptx,
    /// OpenDocument presentation.
    Odp,
}

impl OfficeConversionFormat {
    /// The lowercase wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Txt => "txt",
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
            Self::Csv => "csv",
            Self::Pptx => "pptx",
            Self::Odp => "odp",
        }
    }
}

/// Recalculated workbook output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OfficeRecalculationFormat {
    /// Office Open XML workbook.
    Xlsx,
    /// OpenDocument spreadsheet.
    Ods,
}

impl OfficeRecalculationFormat {
    /// The lowercase wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
        }
    }
}

/// Image-rendering backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentRenderer {
    /// The LibreOffice Kit converter.
    Libreoffice,
    /// Short-lived `pdfinfo`/`pdftoppm` subprocesses.
    Poppler,
}

impl DocumentRenderer {
    /// The lowercase wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Libreoffice => "libreoffice",
            Self::Poppler => "poppler",
        }
    }
}

/// Foreground previews and explicit QA precede speculative background work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeKitPriority {
    /// An explicit request or open preview.
    Foreground,
    /// Speculative prewarming.
    Background,
}

/// One provider lifetime, including its engine and font configuration.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OfficeKitGeneration(String);

impl OfficeKitGeneration {
    /// Label a provider lifetime.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The wire value.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OfficeKitGeneration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Provider generation and source-content digest.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OfficeKitKey(String);

impl OfficeKitKey {
    /// Label a converter-owned content identity.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The wire value.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OfficeKitKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Authorized source metadata and its deferred bounded read.
#[async_trait]
pub trait OfficeKitSource: Send + Sync {
    /// Unambiguous encoding of authorization scope and canonical path.
    fn key(&self) -> &str;
    /// Content version the caller authorized.
    fn version(&self) -> &str;
    /// Authorized stat size; omission reserves the provider's entire input limit.
    fn bytes(&self) -> Option<u64>;
    /// Read after admission, bounded by `max_bytes` plus one overflow sentinel.
    async fn read(
        &self,
        signal: &CancellationToken,
        max_bytes: u64,
    ) -> Result<SourceRead, OfficeKitError>;
}

/// Bytes and version returned by one deferred source read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRead {
    /// Owned source bytes.
    pub bytes: Vec<u8>,
    /// Actual read version; a change rejects conversion.
    pub version: String,
}

/// Engine operation applied to one admitted source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfficeOperation {
    /// Produce a complete PDF.
    Pdf,
    /// Render selected pages, slides, or worksheet areas.
    Images {
        /// Backend resolved before admission.
        renderer: DocumentRenderer,
        /// Distinct one-based pages or slides.
        pages: Option<Vec<u32>>,
        /// Exact worksheet name.
        sheet: Option<String>,
        /// A1 rectangle inside `sheet`.
        range: Option<String>,
        /// Raster resolution.
        dpi: Option<u32>,
        /// Inclusive count of returned images.
        max_images: u64,
        /// Inclusive pixel count of each image.
        max_pixels: u64,
        /// Inclusive width and height of each image.
        max_dimension: u64,
        /// Inclusive PNG bytes across all images.
        max_bytes: u64,
    },
    /// Convert to the named format.
    Convert {
        /// Output format.
        format: OfficeConversionFormat,
        /// Exact worksheet name, accepted only for CSV.
        sheet: Option<String>,
    },
    /// Recalculate a workbook.
    Recalculate {
        /// Output format.
        format: OfficeRecalculationFormat,
    },
}

impl OfficeOperation {
    /// A deterministic identity covering every operation parameter.
    #[must_use]
    pub fn identity(&self) -> String {
        match self {
            Self::Pdf => "pdf".to_owned(),
            Self::Images {
                renderer,
                pages,
                sheet,
                range,
                dpi,
                max_images,
                max_pixels,
                max_dimension,
                max_bytes,
            } => format!(
                "images|{}|{pages:?}|{sheet:?}|{range:?}|{dpi:?}|{max_images}|{max_pixels}|{max_dimension}|{max_bytes}",
                renderer.as_str()
            ),
            Self::Convert { format, sheet } => {
                format!("convert|{}|{sheet:?}", format.as_str())
            }
            Self::Recalculate { format } => {
                format!("recalculate|{}", format.as_str())
            }
        }
    }
}

/// One rendered PNG and the document location it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeImage {
    /// Caller-owned PNG bytes.
    pub png: Vec<u8>,
    /// Image width in pixels.
    pub width: u64,
    /// Image height in pixels.
    pub height: u64,
    /// One-based page or slide.
    pub page: Option<u64>,
    /// Worksheet name for worksheet areas.
    pub sheet: Option<String>,
    /// A1 rectangle for worksheet areas.
    pub range: Option<String>,
}

/// Complete engine output for one operation kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfficeOperationOutput {
    /// A complete PDF.
    Pdf {
        /// PDF bytes.
        pdf: Vec<u8>,
        /// Requested font families that were substituted.
        missing_fonts: Vec<String>,
    },
    /// Rendered images.
    Images {
        /// Images in document order.
        images: Vec<OfficeImage>,
        /// Pages, slides, or visible worksheets in the document.
        page_count: u64,
        /// Raster resolution used.
        dpi: u32,
        /// Requested font families that were substituted.
        missing_fonts: Vec<String>,
    },
    /// A converted or recalculated file.
    File {
        /// Complete output bytes.
        data: Vec<u8>,
        /// Page count the converter reports.
        page_count: Option<u64>,
        /// Requested font families that were substituted.
        missing_fonts: Vec<String>,
    },
}

impl OfficeOperationOutput {
    /// Bytes this output occupies in the completed-result cache.
    #[must_use]
    pub fn byte_len(&self) -> u64 {
        match self {
            Self::Pdf { pdf, .. } => pdf.len() as u64,
            Self::File { data, .. } => data.len() as u64,
            Self::Images { images, .. } => images.iter().map(|image| image.png.len() as u64).sum(),
        }
    }
}

/// One admitted operation on an authorized source.
pub struct QueueRequest {
    /// Input extension without its dot.
    pub extension: String,
    /// Admission priority.
    pub priority: OfficeKitPriority,
    /// Authorized source.
    pub source: Arc<dyn OfficeKitSource>,
    /// Operation to apply.
    pub operation: OfficeOperation,
}

/// Caller-owned output with its converter-owned identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueResult {
    /// Complete engine output.
    pub output: OfficeOperationOutput,
    /// Converter-owned content identity.
    pub cache_key: OfficeKitKey,
    /// Provider generation.
    pub generation: OfficeKitGeneration,
}

/// Engine callback that executes one admitted conversion.
#[async_trait]
pub trait OfficeConverter: Send + Sync {
    /// Convert the admitted bytes.
    async fn convert(
        &self,
        bytes: &[u8],
        request: &QueueRequest,
        signal: &CancellationToken,
    ) -> Result<OfficeOperationOutput, OfficeKitError>;
}

/// Validated queue, source, reader, and completed-result limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueConfig {
    /// Largest accepted source.
    pub max_input_bytes: u64,
    /// Queued jobs allowed at once.
    pub max_queued_jobs: usize,
    /// Concurrent readers allowed.
    pub max_readers: usize,
    /// Total reserved source bytes allowed at once.
    pub max_source_bytes: u64,
    /// Concurrent background conversions allowed.
    pub max_background_conversions: usize,
    /// Completed results retained.
    pub max_cached_entries: usize,
    /// Completed-result bytes retained.
    pub max_cached_bytes: u64,
    /// Source aliases retained.
    pub max_source_entries: usize,
    /// Conversions allowed to run at once.
    pub max_concurrent_conversions: usize,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            max_input_bytes: 50 * 1024 * 1024,
            max_queued_jobs: 8,
            max_readers: 32,
            max_source_bytes: 100 * 1024 * 1024,
            max_background_conversions: 1,
            max_cached_entries: 8,
            max_cached_bytes: 128 * 1024 * 1024,
            max_source_entries: 64,
            max_concurrent_conversions: 2,
        }
    }
}

impl QueueConfig {
    /// Validate the cross-field rule the oracle checks at construction.
    ///
    /// # Errors
    ///
    /// `maxSourceBytes` below `maxInputBytes`.
    pub fn validate(&self) -> Result<(), OfficeKitError> {
        if self.max_source_bytes < self.max_input_bytes {
            return Err(OfficeKitError::new(
                "invalid-request",
                "maxSourceBytes must be at least maxInputBytes.",
            ));
        }
        Ok(())
    }
}
