//! Office provider composition over fake engines, Poppler, and output storage.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use dsh_office_kit::{
    DocumentEngine, DocumentRenderer, EngineConvertRequest, EngineFileResult, EngineImage,
    EngineImagesRequest, EngineImagesResult, EngineRecalculateRequest, EngineRenderRequest,
    EngineRenderResult, OfficeConversionRequest, OfficeImagesRequest, OfficeKit, OfficeKitConfig,
    OfficeKitError, OfficeKitPriority, OfficeKitSource, OfficeOutputTarget, OfficePdfRequest,
    OfficeRecalculationRequest, PopplerExecutables, Renderers, SourceRead,
};
use tokio_util::sync::CancellationToken;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];
const PDF: &[u8] = b"%PDF-1.7\nbody\n%%EOF\n";

struct TestSource {
    data: Vec<u8>,
}

#[async_trait]
impl OfficeKitSource for TestSource {
    fn key(&self) -> &str {
        "source"
    }

    fn version(&self) -> &str {
        "v1"
    }

    fn bytes(&self) -> Option<u64> {
        Some(self.data.len() as u64)
    }

    async fn read(
        &self,
        signal: &CancellationToken,
        _max_bytes: u64,
    ) -> Result<SourceRead, OfficeKitError> {
        if signal.is_cancelled() {
            return Err(OfficeKitError::cancelled());
        }
        Ok(SourceRead {
            bytes: self.data.clone(),
            version: "v1".to_owned(),
        })
    }
}

fn source() -> Arc<dyn OfficeKitSource> {
    Arc::new(TestSource {
        data: b"source bytes".to_vec(),
    })
}

struct FakeEngine {
    available: bool,
    calls: AtomicUsize,
    disposed: AtomicBool,
    escape: Option<PathBuf>,
    image_bytes: u64,
}

impl FakeEngine {
    fn new(available: bool) -> Self {
        Self {
            available,
            calls: AtomicUsize::new(0),
            disposed: AtomicBool::new(false),
            escape: None,
            image_bytes: PNG.len() as u64,
        }
    }
}

#[async_trait]
impl DocumentEngine for FakeEngine {
    async fn ensure_available(&self, _signal: &CancellationToken) -> Result<(), OfficeKitError> {
        if self.available {
            Ok(())
        } else {
            Err(OfficeKitError::unavailable(
                "LibreOffice Kit is not available.",
            ))
        }
    }

    async fn render(
        &self,
        request: &EngineRenderRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineRenderResult, OfficeKitError> {
        if !self.available {
            return Err(OfficeKitError::unavailable(
                "LibreOffice Kit is not available.",
            ));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::fs::write(&request.output_path, PDF).expect("pdf");
        Ok(EngineRenderResult {
            missing_fonts: vec!["Aptos".to_owned()],
        })
    }

    async fn convert(
        &self,
        request: &EngineConvertRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineFileResult, OfficeKitError> {
        if !self.available {
            return Err(OfficeKitError::unavailable(
                "LibreOffice Kit is not available.",
            ));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::fs::write(&request.output_path, b"converted").expect("file");
        Ok(EngineFileResult {
            page_count: Some(1),
            missing_fonts: vec!["Aptos".to_owned()],
        })
    }

    async fn recalculate(
        &self,
        request: &EngineRecalculateRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineFileResult, OfficeKitError> {
        if !self.available {
            return Err(OfficeKitError::unavailable(
                "LibreOffice Kit is not available.",
            ));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::fs::write(&request.output_path, b"recalculated").expect("file");
        Ok(EngineFileResult {
            page_count: None,
            missing_fonts: Vec::new(),
        })
    }

    async fn render_images(
        &self,
        request: &EngineImagesRequest,
        _signal: &CancellationToken,
    ) -> Result<EngineImagesResult, OfficeKitError> {
        if !self.available {
            return Err(OfficeKitError::unavailable(
                "LibreOffice Kit is not available.",
            ));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::fs::create_dir_all(&request.output_dir).expect("images");
        let path = request.output_dir.join("page-1.png");
        std::fs::write(&path, PNG).expect("png");
        let mut images = vec![EngineImage {
            path,
            index: 0,
            width: 1,
            height: 1,
            byte_length: self.image_bytes,
            page: Some(1),
            sheet: None,
            range: None,
        }];
        if let Some(escape) = &self.escape {
            std::fs::write(escape, PNG).expect("escape");
            images.push(EngineImage {
                path: escape.clone(),
                index: 1,
                width: 1,
                height: 1,
                byte_length: PNG.len() as u64,
                page: Some(2),
                sheet: None,
                range: None,
            });
        }
        Ok(EngineImagesResult {
            images,
            page_count: 1,
            dpi: 144,
            missing_fonts: vec!["Aptos".to_owned()],
        })
    }

    async fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
    }
}

fn config(directory: &Path) -> OfficeKitConfig {
    OfficeKitConfig {
        output_directory: directory.join("outputs"),
        renderers: Renderers {
            office: vec![DocumentRenderer::Libreoffice],
            pdf: vec![DocumentRenderer::Libreoffice],
        },
        ..OfficeKitConfig::default()
    }
}

async fn open_kit(directory: &Path, engine: Arc<FakeEngine>) -> OfficeKit {
    OfficeKit::new(config(directory), engine, |_message| {})
        .await
        .expect("provider")
}

fn pdf_request(extension: &str) -> OfficePdfRequest {
    OfficePdfRequest {
        extension: extension.to_owned(),
        priority: OfficeKitPriority::Foreground,
        source: source(),
    }
}

fn images_request(extension: &str, renderer: Option<DocumentRenderer>) -> OfficeImagesRequest {
    OfficeImagesRequest {
        extension: extension.to_owned(),
        source: source(),
        pages: Some(vec![1]),
        sheet: None,
        range: None,
        dpi: None,
        max_images: 4,
        max_pixels: 100,
        max_dimension: 10,
        max_bytes: 10_000,
        renderer,
    }
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).expect("script");
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("mode");
}

fn poppler(directory: &Path) -> PopplerExecutables {
    let png = directory.join("one.png");
    std::fs::write(&png, PNG).expect("png");
    let pdfinfo = directory.join("pdfinfo");
    executable(&pdfinfo, "#!/bin/sh\necho 'Pages: 1'\n");
    let pdftoppm = directory.join("pdftoppm");
    executable(&pdftoppm, &format!("#!/bin/sh\ncat '{}'\n", png.display()));
    PopplerExecutables {
        pdftoppm: pdftoppm.to_string_lossy().into_owned(),
        pdfinfo: pdfinfo.to_string_lossy().into_owned(),
    }
}

#[test]
fn validates_the_oracle_configuration_rules() {
    OfficeKitConfig::default().validate().expect("defaults");

    let value = OfficeKitConfig {
        output_directory: PathBuf::from("relative"),
        ..OfficeKitConfig::default()
    };
    assert!(
        value
            .validate()
            .expect_err("relative")
            .message
            .contains("absolute")
    );

    let value = OfficeKitConfig {
        font_directories: Some(vec![PathBuf::from("relative")]),
        ..OfficeKitConfig::default()
    };
    assert!(
        value
            .validate()
            .expect_err("font")
            .message
            .contains("absolute")
    );

    let mut value = OfficeKitConfig::default();
    value.max_source_bytes = value.max_input_bytes - 1;
    assert!(
        value
            .validate()
            .expect_err("source")
            .message
            .contains("maxSourceBytes")
    );

    let mut value = OfficeKitConfig::default();
    value.renderers.office = vec![DocumentRenderer::Poppler];
    assert!(
        value
            .validate()
            .expect_err("poppler office")
            .message
            .contains("poppler")
    );

    let mut value = OfficeKitConfig::default();
    value.renderers.pdf = vec![DocumentRenderer::Libreoffice, DocumentRenderer::Libreoffice];
    assert!(
        value
            .validate()
            .expect_err("duplicate")
            .message
            .contains("must not repeat")
    );

    let mut value = OfficeKitConfig::default();
    value.renderers.office = Vec::new();
    assert!(
        value
            .validate()
            .expect_err("empty")
            .message
            .contains("at least one")
    );

    let value = OfficeKitConfig {
        max_concurrent_conversions: 0,
        ..OfficeKitConfig::default()
    };
    assert!(
        value
            .validate()
            .expect_err("positive")
            .message
            .contains("positive")
    );
}

#[tokio::test]
async fn converts_to_pdf_and_renders_through_the_engine() {
    let directory = tempfile::tempdir().expect("temp");
    let engine = Arc::new(FakeEngine::new(true));
    let kit = open_kit(directory.path(), Arc::clone(&engine)).await;
    let converted = kit
        .convert_pdf(pdf_request("docx"), None)
        .await
        .expect("pdf");
    assert_eq!(converted.pdf, PDF);
    assert_eq!(converted.missing_fonts, vec!["Aptos"]);
    assert_eq!(converted.generation, *kit.generation());

    let rendered = kit
        .render_images(images_request("docx", None), None)
        .await
        .expect("images");
    assert_eq!(rendered.renderer, DocumentRenderer::Libreoffice);
    assert_eq!(rendered.page_count, 1);
    assert_eq!(rendered.dpi, 144);
    assert_eq!(rendered.images.len(), 1);
    assert_eq!(rendered.images[0].png, PNG);
    assert_eq!(engine.calls.load(Ordering::SeqCst), 2);
    kit.dispose().await;
    assert!(engine.disposed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn converts_and_recalculates_into_the_output_store() {
    let directory = tempfile::tempdir().expect("temp");
    let engine = Arc::new(FakeEngine::new(true));
    let kit = open_kit(directory.path(), engine).await;
    let converted = kit
        .convert_to(
            OfficeConversionRequest {
                extension: "xlsx".to_owned(),
                source: source(),
                format: dsh_office_kit::OfficeConversionFormat::Csv,
                sheet: Some("Data".to_owned()),
                output: OfficeOutputTarget {
                    owner: "session-a".to_owned(),
                    name: "report.csv".to_owned(),
                },
            },
            None,
        )
        .await
        .expect("convert");
    assert_eq!(converted.bytes, 9);
    assert_eq!(converted.page_count, Some(1));
    assert_eq!(converted.missing_fonts, vec!["Aptos"]);
    assert!(converted.path.ends_with("report.csv"));
    assert_eq!(std::fs::read(&converted.path).expect("file"), b"converted");

    let recalculated = kit
        .recalculate(
            OfficeRecalculationRequest {
                extension: "xlsx".to_owned(),
                source: source(),
                format: dsh_office_kit::OfficeRecalculationFormat::Ods,
                output: OfficeOutputTarget {
                    owner: "session-b".to_owned(),
                    name: "book.ods".to_owned(),
                },
            },
            None,
        )
        .await
        .expect("recalculate");
    assert_eq!(recalculated.bytes, 12);
    assert_eq!(recalculated.page_count, None);
    assert!(recalculated.path.exists());

    kit.release_owner("session-a").await.expect("release");
    assert!(!converted.path.exists());
    assert!(recalculated.path.exists());
    kit.dispose().await;
    assert!(!recalculated.path.exists());
}

#[tokio::test]
async fn resolves_requested_and_configured_renderers() {
    let directory = tempfile::tempdir().expect("temp");
    let engine = Arc::new(FakeEngine::new(true));
    let mut value = config(directory.path());
    value.renderers.pdf = vec![DocumentRenderer::Poppler, DocumentRenderer::Libreoffice];
    value.poppler = poppler(directory.path());
    let kit = OfficeKit::new(value, engine.clone(), |_| {})
        .await
        .expect("provider");
    let rendered = kit
        .render_images(images_request("pdf", None), None)
        .await
        .expect("poppler render");
    assert_eq!(rendered.renderer, DocumentRenderer::Poppler);
    assert_eq!(rendered.images.len(), 1);

    let error = kit
        .render_images(
            images_request("docx", Some(DocumentRenderer::Poppler)),
            None,
        )
        .await
        .expect_err("poppler non-pdf");
    assert_eq!(error.code, "unsupported-format");
    kit.dispose().await;

    let directory = tempfile::tempdir().expect("temp");
    let unavailable = Arc::new(FakeEngine::new(false));
    let kit = open_kit(directory.path(), Arc::clone(&unavailable)).await;
    let error = kit
        .render_images(images_request("docx", None), None)
        .await
        .expect_err("unavailable engine");
    assert_eq!(error.code, "unavailable");
    kit.dispose().await;

    let directory = tempfile::tempdir().expect("temp");
    let engine = Arc::new(FakeEngine::new(true));
    let mut value = config(directory.path());
    value.renderers.pdf = vec![DocumentRenderer::Poppler, DocumentRenderer::Libreoffice];
    value.poppler = PopplerExecutables {
        pdftoppm: directory
            .path()
            .join("missing-pdftoppm")
            .to_string_lossy()
            .into_owned(),
        pdfinfo: directory
            .path()
            .join("missing-pdfinfo")
            .to_string_lossy()
            .into_owned(),
    };
    let kit = OfficeKit::new(value, engine, |_| {})
        .await
        .expect("provider");
    let rendered = kit
        .render_images(images_request("pdf", None), None)
        .await
        .expect("fallback renderer");
    assert_eq!(rendered.renderer, DocumentRenderer::Libreoffice);
    kit.dispose().await;
}

#[tokio::test]
async fn rejects_images_outside_the_output_directory_and_over_the_limit() {
    let directory = tempfile::tempdir().expect("temp");
    let escape = directory.path().join("escape.png");
    let engine = Arc::new(FakeEngine {
        escape: Some(escape),
        ..FakeEngine::new(true)
    });
    let kit = open_kit(directory.path(), engine).await;
    let error = kit
        .render_images(images_request("docx", None), None)
        .await
        .expect_err("escape");
    assert_eq!(error.code, "invalid-output");
    assert!(error.message.contains("outside its output directory"));
    kit.dispose().await;

    let directory = tempfile::tempdir().expect("temp");
    let engine = Arc::new(FakeEngine {
        image_bytes: 20_000,
        ..FakeEngine::new(true)
    });
    let kit = open_kit(directory.path(), engine).await;
    let error = kit
        .render_images(images_request("docx", None), None)
        .await
        .expect_err("bytes");
    assert_eq!(error.code, "output-too-large");
    assert!(error.message.contains("above the 10000-byte limit"));
    kit.dispose().await;
}

#[tokio::test]
async fn disposal_refuses_later_work() {
    let directory = tempfile::tempdir().expect("temp");
    let engine = Arc::new(FakeEngine::new(true));
    let kit = open_kit(directory.path(), engine).await;
    kit.dispose().await;
    let error = kit
        .convert_pdf(pdf_request("docx"), None)
        .await
        .expect_err("disposed");
    assert_eq!(error.code, "unavailable");
}
