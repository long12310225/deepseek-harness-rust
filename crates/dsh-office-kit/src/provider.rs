//! Host Office provider: shared admission, renderer selection, Poppler or
//! LibreOffice execution, and private output storage.
//!
//! Ports the provider half of `packages/document/office-kit/src/index.ts` with
//! the native LibreOffice binding behind the [`DocumentEngine`] seam. The
//! browser-facing `Remote` preview and the interactive editor are not part of
//! this unit.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::engine::{
    DocumentEngine, EngineConvertRequest, EngineImage, EngineImagesRequest, EngineImagesResult,
    EngineRecalculateRequest, EngineRenderRequest,
};
use crate::error::OfficeKitError;
use crate::output::{read_output, read_pdf, read_png};
use crate::outputs::{OutputStore, OutputStoreOptions};
use crate::poppler::{PopplerExecutables, PopplerImagesRequest, locate_poppler, render_pdf};
use crate::queue::ConversionQueue;
use crate::types::{
    DocumentRenderer, OfficeConversionFormat, OfficeConverter, OfficeImage, OfficeKitGeneration,
    OfficeKitPriority, OfficeKitSource, OfficeOperation, OfficeOperationOutput,
    OfficeRecalculationFormat, QueueConfig, QueueRequest,
};

/// Rendering backends tried in order per input type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Renderers {
    /// Order for every input except PDF; poppler is not allowed.
    pub office: Vec<DocumentRenderer>,
    /// Order for PDF input.
    pub pdf: Vec<DocumentRenderer>,
}

impl Default for Renderers {
    fn default() -> Self {
        Self {
            office: vec![DocumentRenderer::Libreoffice],
            pdf: vec![DocumentRenderer::Poppler, DocumentRenderer::Libreoffice],
        }
    }
}

/// Provider concurrency, rendering, font, and output configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeKitConfig {
    /// Simultaneous conversions.
    pub max_concurrent_conversions: usize,
    /// Metadata-only jobs awaiting source admission.
    pub max_queued_jobs: usize,
    /// Outstanding conversion readers.
    pub max_readers: usize,
    /// Reserved bytes across admitted reads and conversions.
    pub max_source_bytes: u64,
    /// Concurrent background jobs; zero refuses speculative work.
    pub max_background_conversions: usize,
    /// Retained content-addressed results.
    pub max_cached_entries: usize,
    /// Retained result bytes.
    pub max_cached_bytes: u64,
    /// Retained source-version aliases.
    pub max_source_entries: usize,
    /// Absolute directory for converted and recalculated files.
    pub output_directory: PathBuf,
    /// Milliseconds a saved file is kept.
    pub output_retention_ms: u64,
    /// Bytes across retained saved files.
    pub max_output_store_bytes: u64,
    /// Deadline of one conversion or Poppler render.
    pub timeout_ms: u64,
    /// Largest authorized source.
    pub max_input_bytes: u64,
    /// Largest complete PDF, converted, or recalculated file.
    pub max_output_bytes: u64,
    /// PDF export image resolution.
    pub max_image_resolution: u32,
    /// OOXML ZIP entries.
    pub max_archive_entries: u64,
    /// Declared uncompressed OOXML bytes.
    pub max_uncompressed_bytes: u64,
    /// Absolute font roots.
    pub font_directories: Option<Vec<PathBuf>>,
    /// Ordered font-family preference groups.
    pub font_fallbacks: Option<Vec<Vec<String>>>,
    /// Physical font files indexed per converter.
    pub max_font_files: u64,
    /// Individual font-file bytes.
    pub max_font_file_bytes: u64,
    /// Original font bytes loaded for a conversion.
    pub max_loaded_font_bytes: u64,
    /// Backend order per input type.
    pub renderers: Renderers,
    /// Poppler executables.
    pub poppler: PopplerExecutables,
}

impl Default for OfficeKitConfig {
    fn default() -> Self {
        Self {
            max_concurrent_conversions: 2,
            max_queued_jobs: 8,
            max_readers: 32,
            max_source_bytes: 100 * 1024 * 1024,
            max_background_conversions: 1,
            max_cached_entries: 8,
            max_cached_bytes: 128 * 1024 * 1024,
            max_source_entries: 64,
            output_directory: std::env::temp_dir().join("dsh-office-kit").join("outputs"),
            output_retention_ms: 24 * 60 * 60 * 1000,
            max_output_store_bytes: 512 * 1024 * 1024,
            timeout_ms: 60_000,
            max_input_bytes: 50 * 1024 * 1024,
            max_output_bytes: 100 * 1024 * 1024,
            max_image_resolution: 192,
            max_archive_entries: 10_000,
            max_uncompressed_bytes: 250 * 1024 * 1024,
            font_directories: None,
            font_fallbacks: None,
            max_font_files: 20_000,
            max_font_file_bytes: 256 * 1024 * 1024,
            max_loaded_font_bytes: 512 * 1024 * 1024,
            renderers: Renderers::default(),
            poppler: PopplerExecutables::default(),
        }
    }
}

impl OfficeKitConfig {
    /// Validate the construction-time rules the oracle enforces.
    ///
    /// # Errors
    ///
    /// A relative font root or output directory, `maxSourceBytes` below
    /// `maxInputBytes`, a repeated renderer, poppler in the office order, or an
    /// empty renderer list.
    pub fn validate(&self) -> Result<(), OfficeKitError> {
        if self
            .font_directories
            .as_ref()
            .is_some_and(|directories| directories.iter().any(|path| !path.is_absolute()))
        {
            return Err(invalid("fontDirectories must contain absolute paths."));
        }
        if self.max_source_bytes < self.max_input_bytes {
            return Err(invalid("maxSourceBytes must be at least maxInputBytes."));
        }
        if !self.output_directory.is_absolute() {
            return Err(invalid("outputDirectory must be an absolute path."));
        }
        validate_renderers("office", &self.renderers.office, false)?;
        validate_renderers("pdf", &self.renderers.pdf, true)?;
        if self.renderers.office.contains(&DocumentRenderer::Poppler) {
            return Err(invalid(
                "renderers.office must not include poppler, which renders only pdf.",
            ));
        }
        if self.max_concurrent_conversions == 0
            || self.max_queued_jobs == 0
            || self.max_readers == 0
            || self.max_cached_entries == 0
            || self.max_source_entries == 0
            || self.output_retention_ms == 0
            || self.max_output_store_bytes == 0
            || self.timeout_ms == 0
            || self.max_input_bytes == 0
            || self.max_output_bytes == 0
            || self.max_image_resolution == 0
            || self.max_archive_entries == 0
            || self.max_uncompressed_bytes == 0
            || self.max_font_files == 0
            || self.max_font_file_bytes == 0
            || self.max_loaded_font_bytes == 0
        {
            return Err(invalid("Office kit configuration values must be positive."));
        }
        Ok(())
    }

    fn queue_config(&self) -> QueueConfig {
        QueueConfig {
            max_input_bytes: self.max_input_bytes,
            max_queued_jobs: self.max_queued_jobs,
            max_readers: self.max_readers,
            max_source_bytes: self.max_source_bytes,
            max_background_conversions: self.max_background_conversions,
            max_cached_entries: self.max_cached_entries,
            max_cached_bytes: self.max_cached_bytes,
            max_source_entries: self.max_source_entries,
            max_concurrent_conversions: self.max_concurrent_conversions,
        }
    }
}

fn validate_renderers(
    name: &str,
    renderers: &[DocumentRenderer],
    allow_poppler: bool,
) -> Result<(), OfficeKitError> {
    if renderers.is_empty() {
        return Err(invalid(format!(
            "renderers.{name} must contain at least one renderer."
        )));
    }
    let mut seen = Vec::new();
    for renderer in renderers {
        if seen.contains(renderer) {
            return Err(invalid(format!(
                "renderers.{name} must not repeat a renderer."
            )));
        }
        seen.push(*renderer);
    }
    if !allow_poppler && renderers.contains(&DocumentRenderer::Poppler) {
        return Err(invalid(
            "renderers.office must not include poppler, which renders only pdf.",
        ));
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> OfficeKitError {
    OfficeKitError::new("invalid-request", message)
}

/// Where a converted or recalculated file is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeOutputTarget {
    /// Session whose disposal releases the file.
    pub owner: String,
    /// Name shown to the consumer; only the final path component is used.
    pub name: String,
}

/// Authorized metadata for one PDF render.
pub struct OfficePdfRequest {
    /// Input extension without its dot.
    pub extension: String,
    /// Admission priority.
    pub priority: OfficeKitPriority,
    /// Authorized source.
    pub source: Arc<dyn OfficeKitSource>,
}

/// Authorized metadata for one image render.
pub struct OfficeImagesRequest {
    /// Input extension without its dot.
    pub extension: String,
    /// Authorized source.
    pub source: Arc<dyn OfficeKitSource>,
    /// Distinct one-based pages or slides.
    pub pages: Option<Vec<u32>>,
    /// Exact worksheet name.
    pub sheet: Option<String>,
    /// A1 rectangle inside `sheet`.
    pub range: Option<String>,
    /// Raster resolution.
    pub dpi: Option<u32>,
    /// Inclusive image count.
    pub max_images: u64,
    /// Inclusive pixels per image.
    pub max_pixels: u64,
    /// Inclusive width and height per image.
    pub max_dimension: u64,
    /// Inclusive PNG bytes across all images.
    pub max_bytes: u64,
    /// Exclusive backend; omission uses the configured order.
    pub renderer: Option<DocumentRenderer>,
}

/// Authorized metadata for one conversion.
pub struct OfficeConversionRequest {
    /// Input extension without its dot.
    pub extension: String,
    /// Authorized source.
    pub source: Arc<dyn OfficeKitSource>,
    /// Target format.
    pub format: OfficeConversionFormat,
    /// Exact worksheet name for CSV.
    pub sheet: Option<String>,
    /// Saved-file owner and name.
    pub output: OfficeOutputTarget,
}

/// Authorized metadata for one recalculation.
pub struct OfficeRecalculationRequest {
    /// Input extension without its dot.
    pub extension: String,
    /// Authorized source.
    pub source: Arc<dyn OfficeKitSource>,
    /// Target format.
    pub format: OfficeRecalculationFormat,
    /// Saved-file owner and name.
    pub output: OfficeOutputTarget,
}

/// A complete PDF and its provider generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeKitResult {
    /// PDF bytes.
    pub pdf: Vec<u8>,
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
    /// Provider generation.
    pub generation: OfficeKitGeneration,
}

/// Rendered images and the backend that produced them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeImagesResult {
    /// Images in document order.
    pub images: Vec<OfficeImage>,
    /// Pages, slides, or visible worksheets in the document.
    pub page_count: u64,
    /// Raster resolution used.
    pub dpi: u32,
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
    /// Backend that rendered the images.
    pub renderer: DocumentRenderer,
}

/// A saved conversion or recalculation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeFileResult {
    /// Absolute path of the saved file.
    pub path: PathBuf,
    /// Saved byte length.
    pub bytes: u64,
    /// Page count the converter reports.
    pub page_count: Option<u64>,
    /// Requested font families that were substituted.
    pub missing_fonts: Vec<String>,
}

/// The provider lifetime: queue, engine, Poppler, and output store.
#[derive(Clone)]
pub struct OfficeKit {
    inner: Arc<OfficeKitInner>,
}

struct OfficeKitInner {
    config: OfficeKitConfig,
    engine: Arc<dyn DocumentEngine>,
    queue: ConversionQueue,
    outputs: OutputStore,
    generation: OfficeKitGeneration,
    disposed: AtomicBool,
}

impl OfficeKit {
    /// Build a provider over one engine and output store.
    ///
    /// # Errors
    ///
    /// Configuration validation or output-store construction.
    pub async fn new(
        config: OfficeKitConfig,
        engine: Arc<dyn DocumentEngine>,
        warn: impl Fn(String) + Send + Sync + 'static,
    ) -> Result<Self, OfficeKitError> {
        config.validate()?;
        let generation = OfficeKitGeneration::new(Uuid::new_v4().to_string());
        let runner = Arc::new(OperationRunner {
            engine: Arc::clone(&engine),
            poppler: config.poppler.clone(),
            timeout_ms: config.timeout_ms,
            max_output_bytes: config.max_output_bytes,
        });
        let queue = ConversionQueue::new(config.queue_config(), generation.clone(), runner);
        let outputs = OutputStore::new(
            OutputStoreOptions {
                root: config.output_directory.clone(),
                retention_ms: config.output_retention_ms,
                max_bytes: config.max_output_store_bytes,
            },
            warn,
        )
        .await;
        Ok(Self {
            inner: Arc::new(OfficeKitInner {
                config,
                engine,
                queue,
                outputs,
                generation,
                disposed: AtomicBool::new(false),
            }),
        })
    }

    /// The provider configuration.
    #[must_use]
    pub fn config(&self) -> &OfficeKitConfig {
        &self.inner.config
    }

    /// The provider generation.
    #[must_use]
    pub fn generation(&self) -> &OfficeKitGeneration {
        &self.inner.generation
    }

    /// Convert an authorized Office source to PDF.
    ///
    /// # Errors
    ///
    /// A queue, engine, Poppler, or source failure.
    pub async fn convert_pdf(
        &self,
        request: OfficePdfRequest,
        signal: Option<CancellationToken>,
    ) -> Result<OfficeKitResult, OfficeKitError> {
        let result = self
            .inner
            .queue
            .read(
                QueueRequest {
                    extension: request.extension,
                    priority: request.priority,
                    source: request.source,
                    operation: OfficeOperation::Pdf,
                },
                signal,
            )
            .await?;
        match result.output {
            OfficeOperationOutput::Pdf { pdf, missing_fonts } => Ok(OfficeKitResult {
                pdf,
                missing_fonts,
                generation: result.generation,
            }),
            _ => Err(invalid("the converter returned the wrong output kind.")),
        }
    }

    /// Render selected pages, slides, or worksheet areas.
    ///
    /// # Errors
    ///
    /// `unsupported-format` for poppler with non-PDF input, `unavailable` when
    /// the requested or last configured backend cannot run, and the queue or
    /// engine failures.
    pub async fn render_images(
        &self,
        request: OfficeImagesRequest,
        signal: Option<CancellationToken>,
    ) -> Result<OfficeImagesResult, OfficeKitError> {
        let token = signal.clone().unwrap_or_default();
        let renderer = self
            .resolve_renderer(&request.extension, request.renderer, &token)
            .await?;
        let result = self
            .inner
            .queue
            .read(
                QueueRequest {
                    extension: request.extension,
                    priority: OfficeKitPriority::Foreground,
                    source: request.source,
                    operation: OfficeOperation::Images {
                        renderer,
                        pages: request.pages,
                        sheet: request.sheet,
                        range: request.range,
                        dpi: request.dpi,
                        max_images: request.max_images,
                        max_pixels: request.max_pixels,
                        max_dimension: request.max_dimension,
                        max_bytes: request.max_bytes,
                    },
                },
                signal,
            )
            .await?;
        match result.output {
            OfficeOperationOutput::Images {
                images,
                page_count,
                dpi,
                missing_fonts,
            } => Ok(OfficeImagesResult {
                images,
                page_count,
                dpi,
                missing_fonts,
                renderer,
            }),
            _ => Err(invalid("the converter returned the wrong output kind.")),
        }
    }

    /// Convert an authorized source and save the result.
    ///
    /// # Errors
    ///
    /// A queue, engine, or output-store failure.
    pub async fn convert_to(
        &self,
        request: OfficeConversionRequest,
        signal: Option<CancellationToken>,
    ) -> Result<OfficeFileResult, OfficeKitError> {
        let result = self
            .inner
            .queue
            .read(
                QueueRequest {
                    extension: request.extension,
                    priority: OfficeKitPriority::Foreground,
                    source: request.source,
                    operation: OfficeOperation::Convert {
                        format: request.format,
                        sheet: request.sheet,
                    },
                },
                signal.clone(),
            )
            .await?;
        self.save_file(request.output, result.output, signal).await
    }

    /// Recalculate a workbook and save the result.
    ///
    /// # Errors
    ///
    /// A queue, engine, or output-store failure.
    pub async fn recalculate(
        &self,
        request: OfficeRecalculationRequest,
        signal: Option<CancellationToken>,
    ) -> Result<OfficeFileResult, OfficeKitError> {
        let result = self
            .inner
            .queue
            .read(
                QueueRequest {
                    extension: request.extension,
                    priority: OfficeKitPriority::Foreground,
                    source: request.source,
                    operation: OfficeOperation::Recalculate {
                        format: request.format,
                    },
                },
                signal.clone(),
            )
            .await?;
        self.save_file(request.output, result.output, signal).await
    }

    /// Delete every saved file for one owner.
    pub async fn release_owner(&self, owner: &str) -> Result<(), OfficeKitError> {
        self.inner.outputs.release(owner).await
    }

    /// Stop the queue and engine and delete every saved file.
    pub async fn dispose(&self) {
        if self.inner.disposed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.inner.queue.dispose().await;
        self.inner.outputs.dispose().await;
        self.inner.engine.dispose().await;
    }

    async fn save_file(
        &self,
        output: OfficeOutputTarget,
        result: OfficeOperationOutput,
        signal: Option<CancellationToken>,
    ) -> Result<OfficeFileResult, OfficeKitError> {
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(OfficeKitError::cancelled());
        }
        let OfficeOperationOutput::File {
            data,
            page_count,
            missing_fonts,
        } = result
        else {
            return Err(invalid("the converter returned the wrong output kind."));
        };
        let path = self
            .inner
            .outputs
            .save(&output.owner, &output.name, &data)
            .await?;
        Ok(OfficeFileResult {
            path,
            bytes: data.len() as u64,
            page_count,
            missing_fonts,
        })
    }

    async fn resolve_renderer(
        &self,
        extension: &str,
        requested: Option<DocumentRenderer>,
        signal: &CancellationToken,
    ) -> Result<DocumentRenderer, OfficeKitError> {
        if signal.is_cancelled() {
            return Err(OfficeKitError::cancelled());
        }
        if let Some(requested) = requested {
            if requested == DocumentRenderer::Poppler && extension != "pdf" {
                return Err(OfficeKitError::new(
                    "unsupported-format",
                    "The poppler renderer accepts only pdf input.",
                ));
            }
            if let Some(error) = self.unavailable_renderer(requested, signal).await {
                return Err(error);
            }
            return Ok(requested);
        }
        let candidates = if extension == "pdf" {
            &self.inner.config.renderers.pdf
        } else {
            &self.inner.config.renderers.office
        };
        for candidate in &candidates[..candidates.len() - 1] {
            if self
                .unavailable_renderer(*candidate, signal)
                .await
                .is_none()
            {
                return Ok(*candidate);
            }
        }
        candidates
            .last()
            .copied()
            .ok_or_else(|| invalid("renderers must contain at least one backend."))
    }

    async fn unavailable_renderer(
        &self,
        renderer: DocumentRenderer,
        signal: &CancellationToken,
    ) -> Option<OfficeKitError> {
        match renderer {
            DocumentRenderer::Libreoffice => self.inner.engine.ensure_available(signal).await.err(),
            DocumentRenderer::Poppler => {
                if signal.is_cancelled() {
                    return Some(OfficeKitError::cancelled());
                }
                locate_poppler(&self.inner.config.poppler).err()
            }
        }
    }
}

struct OperationRunner {
    engine: Arc<dyn DocumentEngine>,
    poppler: PopplerExecutables,
    timeout_ms: u64,
    max_output_bytes: u64,
}

#[async_trait]
impl OfficeConverter for OperationRunner {
    async fn convert(
        &self,
        bytes: &[u8],
        request: &QueueRequest,
        signal: &CancellationToken,
    ) -> Result<OfficeOperationOutput, OfficeKitError> {
        if let OfficeOperation::Images {
            renderer: DocumentRenderer::Poppler,
            pages,
            dpi,
            max_images,
            max_pixels,
            max_dimension,
            max_bytes,
            ..
        } = &request.operation
        {
            let tools = locate_poppler(&self.poppler)?;
            return render_pdf(
                &tools,
                bytes,
                &PopplerImagesRequest {
                    pages: pages.clone(),
                    dpi: *dpi,
                    max_images: *max_images,
                    max_pixels: *max_pixels,
                    max_dimension: *max_dimension,
                    max_bytes: *max_bytes,
                },
                self.timeout_ms,
                signal,
            )
            .await;
        }
        self.run_engine(bytes, request, signal).await
    }
}

impl OperationRunner {
    async fn run_engine(
        &self,
        bytes: &[u8],
        request: &QueueRequest,
        signal: &CancellationToken,
    ) -> Result<OfficeOperationOutput, OfficeKitError> {
        let scratch = tempfile::Builder::new()
            .prefix("dsh-office-kit-")
            .tempdir()
            .map_err(OfficeKitError::io)?;
        let extension = Path::new(&request.extension)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("bin");
        let input_path = scratch.path().join(format!("source.{extension}"));
        write_private(&input_path, bytes).await?;
        let operation = request.operation.clone();
        let result = match operation {
            OfficeOperation::Pdf => {
                let output_path = scratch.path().join("converted.pdf");
                let rendered = self
                    .timed(self.engine.render(
                        &EngineRenderRequest {
                            input_path: input_path.clone(),
                            output_path: output_path.clone(),
                        },
                        signal,
                    ))
                    .await?;
                let pdf = read_pdf(&output_path, self.max_output_bytes, signal).await?;
                OfficeOperationOutput::Pdf {
                    pdf,
                    missing_fonts: rendered.missing_fonts,
                }
            }
            OfficeOperation::Convert { format, sheet } => {
                let output_path = scratch.path().join(format!("output.{}", format.as_str()));
                let converted = self
                    .timed(self.engine.convert(
                        &EngineConvertRequest {
                            input_path: input_path.clone(),
                            output_path: output_path.clone(),
                            sheet,
                        },
                        signal,
                    ))
                    .await?;
                let data = read_output(&output_path, self.max_output_bytes, signal).await?;
                OfficeOperationOutput::File {
                    data,
                    page_count: converted.page_count,
                    missing_fonts: converted.missing_fonts,
                }
            }
            OfficeOperation::Recalculate { format } => {
                let output_path = scratch.path().join(format!("output.{}", format.as_str()));
                let recalculated = self
                    .timed(self.engine.recalculate(
                        &EngineRecalculateRequest {
                            input_path: input_path.clone(),
                            output_path: output_path.clone(),
                        },
                        signal,
                    ))
                    .await?;
                let data = read_output(&output_path, self.max_output_bytes, signal).await?;
                OfficeOperationOutput::File {
                    data,
                    page_count: recalculated.page_count,
                    missing_fonts: recalculated.missing_fonts,
                }
            }
            OfficeOperation::Images {
                renderer: DocumentRenderer::Libreoffice,
                pages,
                sheet,
                range,
                dpi,
                max_images,
                max_pixels,
                max_dimension,
                max_bytes,
            } => {
                let output_dir = scratch.path().join("images");
                let rendered = self
                    .timed(self.engine.render_images(
                        &EngineImagesRequest {
                            input_path: input_path.clone(),
                            output_dir: output_dir.clone(),
                            pages,
                            sheet,
                            range,
                            dpi,
                            max_pages: max_images,
                            max_pixels,
                            max_dimension,
                        },
                        signal,
                    ))
                    .await?;
                read_engine_images(rendered, &output_dir, max_bytes, signal).await?
            }
            OfficeOperation::Images {
                renderer: DocumentRenderer::Poppler,
                ..
            } => return Err(invalid("poppler images must not reach the engine.")),
        };
        drop(scratch);
        Ok(result)
    }

    async fn timed<T>(
        &self,
        future: impl std::future::Future<Output = Result<T, OfficeKitError>>,
    ) -> Result<T, OfficeKitError> {
        match tokio::time::timeout(Duration::from_millis(self.timeout_ms), future).await {
            Ok(result) => result,
            Err(_) => Err(OfficeKitError::new(
                "timeout",
                format!("LibreOffice conversion exceeded {} ms.", self.timeout_ms),
            )),
        }
    }
}

async fn read_engine_images(
    rendered: EngineImagesResult,
    output_dir: &Path,
    max_bytes: u64,
    signal: &CancellationToken,
) -> Result<OfficeOperationOutput, OfficeKitError> {
    let declared: u64 = rendered
        .images
        .iter()
        .map(|image| image.byte_length)
        .fold(0_u64, u64::saturating_add);
    if declared > max_bytes {
        return Err(OfficeKitError::output_too_large(format!(
            "The rendered images total {declared} bytes, above the {max_bytes}-byte limit."
        )));
    }
    let mut images = Vec::with_capacity(rendered.images.len());
    let mut remaining = max_bytes;
    let mut sorted: Vec<EngineImage> = rendered.images;
    sorted.sort_by_key(|image| image.index);
    for image in sorted {
        let path = if image.path.is_absolute() {
            image.path.clone()
        } else {
            output_dir.join(&image.path)
        };
        if !within(output_dir, &path) {
            return Err(OfficeKitError::invalid_output(
                "The converter reported an image outside its output directory.",
            ));
        }
        let png = read_png(&path, remaining, signal).await?;
        remaining = remaining.saturating_sub(png.len() as u64);
        images.push(OfficeImage {
            png,
            width: image.width,
            height: image.height,
            page: image.page,
            sheet: image.sheet,
            range: image.range,
        });
    }
    Ok(OfficeOperationOutput::Images {
        images,
        page_count: rendered.page_count,
        dpi: rendered.dpi,
        missing_fonts: rendered.missing_fonts,
    })
}

fn within(base: &Path, path: &Path) -> bool {
    let Ok(base) = std::fs::canonicalize(base) else {
        return false;
    };
    let Ok(path) = std::fs::canonicalize(path) else {
        return false;
    };
    path.starts_with(&base) && path != base
}

async fn write_private(path: &Path, bytes: &[u8]) -> Result<(), OfficeKitError> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await.map_err(OfficeKitError::io)?;
    file.write_all(bytes).await.map_err(OfficeKitError::io)?;
    file.flush().await.map_err(OfficeKitError::io)?;
    Ok(())
}
