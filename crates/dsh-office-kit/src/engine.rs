//! The LibreOffice engine seam used by the Office provider.
//!
//! The oracle loads `@deepseek-ai/libreoffice-kit` at run time and drives its
//! `Converter`. This port defines the same operations as an async trait so the
//! provider, queue, and tools are testable without the native binding; the
//! native adapter is not ported and [`UnavailableEngine`] reports the oracle's
//! install hint.

use std::path::PathBuf;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::error::OfficeKitError;

/// Advice attached to every unavailable LibreOffice failure.
pub const KIT_INSTALL_HINT: &str = "This deployment does not provide LibreOffice Kit; install or enable it as this deployment requires, then retry.";

/// One Scratch input/output pair for a PDF render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineRenderRequest {
    /// Absolute input path in the private scratch directory.
    pub input_path: PathBuf,
    /// Absolute output PDF path in the same directory.
    pub output_path: PathBuf,
}

/// One conversion request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineConvertRequest {
    /// Absolute input path.
    pub input_path: PathBuf,
    /// Absolute output path.
    pub output_path: PathBuf,
    /// Exact worksheet name for CSV outputs.
    pub sheet: Option<String>,
}

/// One recalculation request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineRecalculateRequest {
    /// Absolute input path.
    pub input_path: PathBuf,
    /// Absolute output path.
    pub output_path: PathBuf,
}

/// One image-render request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineImagesRequest {
    /// Absolute input path.
    pub input_path: PathBuf,
    /// Directory receiving the rendered images.
    pub output_dir: PathBuf,
    /// Deterministic one-based pages or slides.
    pub pages: Option<Vec<u32>>,
    /// Exact worksheet name.
    pub sheet: Option<String>,
    /// A1 rectangle inside `sheet`.
    pub range: Option<String>,
    /// Raster resolution.
    pub dpi: Option<u32>,
    /// Inclusive image count.
    pub max_pages: u64,
    /// Inclusive pixels per image.
    pub max_pixels: u64,
    /// Inclusive width and height per image.
    pub max_dimension: u64,
}

/// Missing font families reported by a render.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineRenderResult {
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
}

/// Missing fonts and page count reported by a conversion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineFileResult {
    /// Page count the converter reports.
    pub page_count: Option<u64>,
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
}

/// One image path and its location produced by the engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineImage {
    /// Absolute or engine-relative image path under `output_dir`.
    pub path: PathBuf,
    /// Stable ordering index.
    pub index: i64,
    /// Image width in pixels.
    pub width: u64,
    /// Image height in pixels.
    pub height: u64,
    /// Declared PNG byte length.
    pub byte_length: u64,
    /// One-based page or slide.
    pub page: Option<u64>,
    /// Worksheet name for worksheet areas.
    pub sheet: Option<String>,
    /// A1 rectangle for worksheet areas.
    pub range: Option<String>,
}

/// Complete image render reported by the engine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineImagesResult {
    /// Images in any order; the provider sorts by `index`.
    pub images: Vec<EngineImage>,
    /// Pages, slides, or visible worksheets in the document.
    pub page_count: u64,
    /// Raster resolution used.
    pub dpi: u32,
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
}

/// The native LibreOffice Kit converter seam.
#[async_trait]
pub trait DocumentEngine: Send + Sync {
    /// Prove the engine can start, or explain why it cannot.
    async fn ensure_available(&self, signal: &CancellationToken) -> Result<(), OfficeKitError>;

    /// Render a document to PDF.
    async fn render(
        &self,
        request: &EngineRenderRequest,
        signal: &CancellationToken,
    ) -> Result<EngineRenderResult, OfficeKitError>;

    /// Convert to another format.
    async fn convert(
        &self,
        request: &EngineConvertRequest,
        signal: &CancellationToken,
    ) -> Result<EngineFileResult, OfficeKitError>;

    /// Recalculate a workbook.
    async fn recalculate(
        &self,
        request: &EngineRecalculateRequest,
        signal: &CancellationToken,
    ) -> Result<EngineFileResult, OfficeKitError>;

    /// Render selected pages, slides, or worksheet areas.
    async fn render_images(
        &self,
        request: &EngineImagesRequest,
        signal: &CancellationToken,
    ) -> Result<EngineImagesResult, OfficeKitError>;

    /// Release engine resources.
    async fn dispose(&self);
}

/// Engine used when the native binding is absent.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnavailableEngine;

impl UnavailableEngine {
    fn unavailable() -> OfficeKitError {
        OfficeKitError::unavailable(format!(
            "LibreOffice Kit is not available. {KIT_INSTALL_HINT}"
        ))
    }
}

#[async_trait]
impl DocumentEngine for UnavailableEngine {
    async fn ensure_available(&self, _signal: &CancellationToken) -> Result<(), OfficeKitError> {
        Err(Self::unavailable())
    }

    async fn render(
        &self,
        _request: &EngineRenderRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineRenderResult, OfficeKitError> {
        Err(Self::unavailable())
    }

    async fn convert(
        &self,
        _request: &EngineConvertRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineFileResult, OfficeKitError> {
        Err(Self::unavailable())
    }

    async fn recalculate(
        &self,
        _request: &EngineRecalculateRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineFileResult, OfficeKitError> {
        Err(Self::unavailable())
    }

    async fn render_images(
        &self,
        _request: &EngineImagesRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineImagesResult, OfficeKitError> {
        Err(Self::unavailable())
    }

    async fn dispose(&self) {}
}
