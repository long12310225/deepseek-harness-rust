//! The document tools over a fake Office engine.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use dsh_office_kit::{
    DocumentEngine, DocumentRenderer, EngineConvertRequest, EngineFileResult, EngineImage,
    EngineImagesRequest, EngineImagesResult, EngineRecalculateRequest, EngineRenderRequest,
    EngineRenderResult, OfficeKit, OfficeKitConfig, OfficeKitError, Renderers,
};
use dsh_tool_document::{DocumentImageMode, DocumentToolConfig, DocumentTools};
use dsh_tools::{Tool, ToolContext, assert_supported_json_schema, validate_json_schema_value};
use serde_json::json;
use tokio_util::sync::CancellationToken;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];
const PDF: &[u8] = b"%PDF-1.7\nbody\n%%EOF\n";

struct FakeEngine {
    available: bool,
    calls: AtomicUsize,
    disposed: AtomicBool,
}

impl FakeEngine {
    fn new(available: bool) -> Self {
        Self {
            available,
            calls: AtomicUsize::new(0),
            disposed: AtomicBool::new(false),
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
        Ok(EngineImagesResult {
            images: vec![EngineImage {
                path,
                index: 0,
                width: 1,
                height: 1,
                byte_length: PNG.len() as u64,
                page: Some(1),
                sheet: None,
                range: None,
            }],
            page_count: 1,
            dpi: 144,
            missing_fonts: vec!["Aptos".to_owned()],
        })
    }

    async fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
    }
}

async fn tools(
    directory: &Path,
    available: bool,
    image_mode: DocumentImageMode,
) -> (Arc<DocumentTools>, Arc<FakeEngine>) {
    let engine = Arc::new(FakeEngine::new(available));
    let config = OfficeKitConfig {
        output_directory: directory.join("outputs"),
        renderers: Renderers {
            office: vec![DocumentRenderer::Libreoffice],
            pdf: vec![DocumentRenderer::Libreoffice],
        },
        ..OfficeKitConfig::default()
    };
    let kit = OfficeKit::new(config, engine.clone(), |_| {})
        .await
        .expect("provider");
    let tools = Arc::new(DocumentTools::new(
        Arc::new(kit),
        DocumentToolConfig {
            image_mode,
            ..DocumentToolConfig::default()
        },
    ));
    (tools, engine)
}

fn context(directory: &Path) -> ToolContext {
    let mut context = ToolContext::new("call", directory);
    context.session_id = Some("session-a".to_owned());
    context
}

fn input(directory: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(directory.join(name), bytes).expect("input");
}

fn tool(tools: &Arc<DocumentTools>, name: &str) -> Arc<dyn Tool> {
    tools
        .tools()
        .into_iter()
        .find(|tool| tool.name() == name)
        .expect("tool")
}

#[tokio::test]
async fn renders_images_and_returns_attachment_content() {
    let directory = tempfile::tempdir().expect("temp");
    input(directory.path(), "doc.docx", b"document");
    let attachments = directory.path().join("attachments");
    let (tools, engine) = tools(
        directory.path(),
        true,
        DocumentImageMode::Files {
            directory: attachments.clone(),
        },
    )
    .await;
    let render = tool(&tools, "document_render");
    let output = render
        .execute(
            &json!({"input": "doc.docx", "pages": [1]}),
            &context(directory.path()),
        )
        .await
        .expect("render");
    assert_eq!(output.value["operation"], "render");
    assert_eq!(output.value["pageCount"], 1);
    assert_eq!(output.value["dpi"], 144);
    assert_eq!(output.value["renderer"], "libreoffice");
    assert_eq!(output.value["missingFonts"], json!(["Aptos"]));
    let image = &output.value["images"][0];
    assert_eq!(image["page"], 1);
    assert_eq!(image["mediaType"], "image/png");
    assert_eq!(image["bytes"], PNG.len());
    assert_eq!(image["width"], 1);
    let attachment_id = image["attachmentId"].as_str().expect("id");
    assert_eq!(attachment_id.len(), 64);
    assert!(output.content.iter().any(|block| {
        block["type"] == "image"
            && block["attachment"]["attachmentId"] == attachment_id
            && PathBuf::from(
                block["attachment"]["path"]
                    .as_str()
                    .expect("attachment path"),
            )
            .exists()
    }));
    assert!(attachments.join("doc-1.png").exists());
    assert_eq!(
        validate_json_schema_value(&render.output_schema(), &output.value),
        Ok(())
    );
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
    tools.kit().dispose().await;
}

#[tokio::test]
async fn omitting_images_fails_before_rendering() {
    let directory = tempfile::tempdir().expect("temp");
    input(directory.path(), "doc.docx", b"document");
    let (tools, engine) = tools(directory.path(), true, DocumentImageMode::Omit).await;
    let render = tool(&tools, "document_render");
    let error = render
        .execute(
            &json!({"input": "doc.docx", "pages": [1]}),
            &context(directory.path()),
        )
        .await
        .expect_err("image unsupported");
    assert_eq!(error.code, "MODEL_DOES_NOT_SUPPORT_IMAGES");
    assert_eq!(engine.calls.load(Ordering::SeqCst), 0);
    tools.kit().dispose().await;
}

#[tokio::test]
async fn converts_and_recalculates_into_saved_files() {
    let directory = tempfile::tempdir().expect("temp");
    input(directory.path(), "book.xlsx", b"workbook");
    let (tools, _) = tools(directory.path(), true, DocumentImageMode::Omit).await;

    let convert = tool(&tools, "document_convert");
    let output = convert
        .execute(
            &json!({"input": "book.xlsx", "format": "csv", "sheet": "Data"}),
            &context(directory.path()),
        )
        .await
        .expect("convert");
    assert_eq!(output.value["operation"], "convert");
    assert_eq!(output.value["format"], "csv");
    assert_eq!(output.value["bytes"], 9);
    assert_eq!(output.value["pageCount"], 1);
    assert_eq!(output.value["missingFonts"], json!(["Aptos"]));
    let file = PathBuf::from(output.value["file"].as_str().expect("file"));
    assert!(file.ends_with("book.csv"));
    assert_eq!(std::fs::read(&file).expect("saved"), b"converted");
    assert!(
        output.content[0]["text"]
            .as_str()
            .expect("text")
            .starts_with("Converted ")
    );
    assert_eq!(
        validate_json_schema_value(&convert.output_schema(), &output.value),
        Ok(())
    );

    let recalculate = tool(&tools, "document_recalculate");
    let output = recalculate
        .execute(
            &json!({"input": "book.xlsx", "format": "ods"}),
            &context(directory.path()),
        )
        .await
        .expect("recalculate");
    assert_eq!(output.value["operation"], "recalculate");
    assert!(output.value.get("pageCount").is_none());
    assert_eq!(output.value["bytes"], 12);
    assert!(
        output.content[0]["text"]
            .as_str()
            .expect("text")
            .starts_with("Recalculated ")
    );
    assert_eq!(
        validate_json_schema_value(&recalculate.output_schema(), &output.value),
        Ok(())
    );
    tools.kit().dispose().await;
}

#[tokio::test]
async fn refuses_bad_arguments_and_unreadable_inputs() {
    let directory = tempfile::tempdir().expect("temp");
    input(directory.path(), "doc.docx", b"document");
    input(directory.path(), "notes.txt", b"notes");
    let (tools, _) = tools(directory.path(), true, DocumentImageMode::Omit).await;
    let render = tool(&tools, "document_render");
    let context = context(directory.path());

    let error = render
        .execute(&json!({"input": "notes.txt"}), &context)
        .await
        .expect_err("unsupported extension");
    assert_eq!(error.code, "INVALID_ARGS");

    let error = render
        .execute(
            &json!({"input": "doc.docx", "renderer": "poppler"}),
            &context,
        )
        .await
        .expect_err("poppler non-pdf");
    assert_eq!(error.code, "INVALID_ARGS");

    let error = render
        .execute(&json!({"input": "doc.docx", "output": "x"}), &context)
        .await
        .expect_err("unknown key");
    assert_eq!(error.code, "INVALID_ARGS");

    let error = render
        .execute(&json!({"input": "missing.docx"}), &context)
        .await
        .expect_err("missing");
    assert_eq!(error.code, "FS_NOT_FOUND");

    let error = render
        .execute(&json!({"input": "."}), &context)
        .await
        .expect_err("directory");
    assert_eq!(error.code, "INVALID_ARGS");
    tools.kit().dispose().await;
}

#[tokio::test]
async fn engine_unavailability_is_wrapped_with_the_oracle_hint() {
    let directory = tempfile::tempdir().expect("temp");
    input(directory.path(), "doc.docx", b"document");
    let attachments = directory.path().join("attachments");
    let (tools, _) = tools(
        directory.path(),
        false,
        DocumentImageMode::Files {
            directory: attachments,
        },
    )
    .await;
    let render = tool(&tools, "document_render");
    let error = render
        .execute(
            &json!({"input": "doc.docx", "pages": [1]}),
            &context(directory.path()),
        )
        .await
        .expect_err("unavailable");
    assert_eq!(error.code, "OFFICE_UNAVAILABLE");
    assert!(error.message.contains("do not substitute system soffice"));
    tools.kit().dispose().await;
}

#[test]
fn tool_schemas_are_in_the_enforced_subset() {
    let directory = tempfile::tempdir().expect("temp");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let (tools, engine) = runtime.block_on(tools(directory.path(), true, DocumentImageMode::Omit));
    for tool in tools.tools() {
        assert_supported_json_schema(&tool.parameters()).expect("parameters");
        assert_supported_json_schema(&tool.output_schema()).expect("output schema");
    }
    assert!(!engine.disposed.load(Ordering::SeqCst));
    runtime.block_on(tools.kit().dispose());
}
