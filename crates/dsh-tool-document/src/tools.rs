//! The `document_render`, `document_convert`, and `document_recalculate` tools.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use dsh_office_kit::{
    DocumentRenderer, OfficeConversionFormat, OfficeConversionRequest, OfficeImage,
    OfficeImagesRequest, OfficeKit, OfficeKitError, OfficeKitSource, OfficeOutputTarget,
    OfficeRecalculationFormat, OfficeRecalculationRequest, SourceRead,
};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput, object_schema};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::content::{
    OfficeFileOperation, OfficeFileValue, OfficeRenderValue, OfficeRenderedImage,
    render_file_content, render_images_content,
};
use crate::error::tool_error_code_for_kit_code;
use crate::formats::{
    OfficeConvertArgs, OfficeOperation, OfficeRenderArgs, OfficeToolName,
    check_conversion_arguments, check_parameter_names, check_render_arguments, extension_of,
    input_family,
};

/// How the render tool exposes produced images.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentImageMode {
    /// The active model route cannot accept images; render fails explicitly.
    Omit,
    /// Write each PNG under `directory` and return attachment blocks with its path.
    Files {
        /// Absolute directory receiving rendered PNGs.
        directory: PathBuf,
    },
}

/// Activation and render bounds for the three document tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentToolConfig {
    /// Skill names whose successful load admits the tools in the oracle.
    pub activation_skills: Vec<String>,
    /// Maximum images one render returns.
    pub max_images: u64,
    /// Maximum pixels of each image.
    pub max_image_pixels: u64,
    /// Maximum width and height of each image.
    pub max_image_dimension: u64,
    /// Maximum PNG bytes across all images.
    pub max_image_bytes: u64,
    /// How produced images are exposed.
    pub image_mode: DocumentImageMode,
    /// Output-store owner; omission uses the calling Session.
    pub output_owner: Option<String>,
}

impl Default for DocumentToolConfig {
    fn default() -> Self {
        Self {
            activation_skills: vec!["office".to_owned()],
            max_images: 20,
            max_image_pixels: 8_388_608,
            max_image_dimension: 8192,
            max_image_bytes: 32 * 1024 * 1024,
            image_mode: DocumentImageMode::Omit,
            output_owner: None,
        }
    }
}

/// Shared dependencies of the three tools.
pub struct DocumentTools {
    kit: Arc<OfficeKit>,
    config: Arc<DocumentToolConfig>,
}

impl DocumentTools {
    /// Build the tools over one Office provider.
    #[must_use]
    pub fn new(kit: Arc<OfficeKit>, config: DocumentToolConfig) -> Self {
        Self {
            kit,
            config: Arc::new(config),
        }
    }

    /// The render, convert, and recalculate tools.
    #[must_use]
    pub fn tools(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(DocumentRenderTool {
                inner: Arc::clone(self),
            }),
            Arc::new(DocumentConvertTool {
                inner: Arc::clone(self),
            }),
            Arc::new(DocumentRecalculateTool {
                inner: Arc::clone(self),
            }),
        ]
    }

    /// Activation skills from the configuration.
    #[must_use]
    pub fn activation_skills(&self) -> &[String] {
        &self.config.activation_skills
    }

    /// The Office provider behind these tools.
    #[must_use]
    pub fn kit(&self) -> &Arc<OfficeKit> {
        &self.kit
    }

    async fn render(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let map = object(arguments)?;
        check_parameter_names(OfficeToolName::DocumentRender, map)?;
        let input = required_string(arguments, "input")?;
        let args = OfficeRenderArgs {
            input: input.clone(),
            pages: optional_pages(arguments)?,
            sheet: optional_string(arguments, "sheet")?,
            range: optional_string(arguments, "range")?,
            dpi: optional_number(arguments, "dpi")?,
            renderer: optional_renderer(arguments)?,
        };
        let family = input_family(OfficeOperation::Render, &input)?;
        check_render_arguments(&args, family)?;
        let prepared = prepare_input(context, "render", &input).await?;
        let DocumentImageMode::Files { directory } = &self.config.image_mode else {
            return Err(ToolError::new(
                "MODEL_DOES_NOT_SUPPORT_IMAGES",
                format!("cannot render \"{input}\": the current model does not accept images"),
            ));
        };
        let result = self
            .kit
            .render_images(
                OfficeImagesRequest {
                    extension: extension_of(&input),
                    source: prepared.source,
                    pages: args
                        .pages
                        .map(|pages| pages.into_iter().map(|page| page as u32).collect()),
                    sheet: args.sheet,
                    range: args.range,
                    dpi: args.dpi.map(|dpi| dpi as u32),
                    max_images: self.config.max_images,
                    max_pixels: self.config.max_image_pixels,
                    max_dimension: self.config.max_image_dimension,
                    max_bytes: self.config.max_image_bytes,
                    renderer: args.renderer,
                },
                Some(context.signal.clone()),
            )
            .await
            .map_err(|error| office_failure("render", &prepared.display, error, args.renderer))?;
        let stored = store_images(directory, &file_stem(&input), &result.images).await?;
        let images = result
            .images
            .iter()
            .zip(stored.iter())
            .map(|(image, stored)| OfficeRenderedImage {
                media_type: "image/png".to_owned(),
                bytes: stored.bytes,
                width: stored.width,
                height: stored.height,
                original_dimensions: None,
                page: image.page,
                sheet: image.sheet.clone(),
                range: image.range.clone(),
                attachment_id: stored.attachment_id.clone(),
                path: Some(stored.path.clone()),
            })
            .collect();
        let value = OfficeRenderValue {
            path: prepared.abs.to_string_lossy().into_owned(),
            page_count: result.page_count,
            dpi: result.dpi,
            images,
            missing_fonts: result.missing_fonts,
            renderer: result.renderer,
        };
        Ok(ToolOutput::new(
            render_value_json(&value),
            render_images_content(&value),
        ))
    }

    async fn convert(
        &self,
        arguments: &Value,
        context: &ToolContext,
        operation: OfficeFileOperation,
    ) -> Result<ToolOutput, ToolError> {
        let map = object(arguments)?;
        let name = match operation {
            OfficeFileOperation::Convert => OfficeToolName::DocumentConvert,
            OfficeFileOperation::Recalculate => OfficeToolName::DocumentRecalculate,
        };
        check_parameter_names(name, map)?;
        let input = required_string(arguments, "input")?;
        let format = required_string(arguments, "format")?;
        let sheet = optional_string(arguments, "sheet")?;
        let extension = extension_of(&input);
        let (extension, prepared, converted) = match operation {
            OfficeFileOperation::Convert => {
                let format = conversion_format(&format)?;
                let family = input_family(OfficeOperation::Convert, &input)?;
                check_conversion_arguments(
                    &OfficeConvertArgs {
                        input: input.clone(),
                        format,
                        sheet: sheet.clone(),
                    },
                    family,
                )?;
                let prepared = prepare_input(context, "convert", &input).await?;
                let owner = self.owner(context);
                let result = self
                    .kit
                    .convert_to(
                        OfficeConversionRequest {
                            extension,
                            source: prepared.source.clone(),
                            format,
                            sheet,
                            output: OfficeOutputTarget {
                                owner,
                                name: format!("{}.{}", file_stem(&input), format.as_str()),
                            },
                        },
                        Some(context.signal.clone()),
                    )
                    .await
                    .map_err(|error| office_failure("convert", &prepared.display, error, None))?;
                (format.as_str().to_owned(), prepared, result)
            }
            OfficeFileOperation::Recalculate => {
                let format = recalculation_format(&format)?;
                input_family(OfficeOperation::Recalculate, &input)?;
                let prepared = prepare_input(context, "recalculate", &input).await?;
                let owner = self.owner(context);
                let result = self
                    .kit
                    .recalculate(
                        OfficeRecalculationRequest {
                            extension,
                            source: prepared.source.clone(),
                            format,
                            output: OfficeOutputTarget {
                                owner,
                                name: format!("{}.{}", file_stem(&input), format.as_str()),
                            },
                        },
                        Some(context.signal.clone()),
                    )
                    .await
                    .map_err(|error| {
                        office_failure("recalculate", &prepared.display, error, None)
                    })?;
                (format.as_str().to_owned(), prepared, result)
            }
        };
        let value = OfficeFileValue {
            operation,
            path: prepared.abs.to_string_lossy().into_owned(),
            file: converted.path.to_string_lossy().into_owned(),
            format: extension,
            bytes: converted.bytes,
            page_count: converted.page_count,
            missing_fonts: converted.missing_fonts,
        };
        Ok(ToolOutput::new(
            file_value_json(&value),
            render_file_content(&value),
        ))
    }

    fn owner(&self, context: &ToolContext) -> String {
        self.config
            .output_owner
            .clone()
            .or_else(|| context.session_id.clone())
            .unwrap_or_else(|| "session".to_owned())
    }
}

struct DocumentRenderTool {
    inner: Arc<DocumentTools>,
}

#[async_trait]
impl Tool for DocumentRenderTool {
    fn name(&self) -> &str {
        "document_render"
    }

    fn description(&self) -> &str {
        "Render document pages, slides, or worksheet areas as images you can view."
    }

    fn parameters(&self) -> Value {
        render_parameters()
    }

    fn output_schema(&self) -> Value {
        render_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.inner.render(arguments, context).await
    }
}

struct DocumentConvertTool {
    inner: Arc<DocumentTools>,
}

#[async_trait]
impl Tool for DocumentConvertTool {
    fn name(&self) -> &str {
        "document_convert"
    }

    fn description(&self) -> &str {
        "Convert a document to another format. Return a temporary file to copy to its destination with the shell."
    }

    fn parameters(&self) -> Value {
        convert_parameters()
    }

    fn output_schema(&self) -> Value {
        file_output_schema("convert", &CONVERSION_FORMATS)
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.inner
            .convert(arguments, context, OfficeFileOperation::Convert)
            .await
    }
}

struct DocumentRecalculateTool {
    inner: Arc<DocumentTools>,
}

#[async_trait]
impl Tool for DocumentRecalculateTool {
    fn name(&self) -> &str {
        "document_recalculate"
    }

    fn description(&self) -> &str {
        "Recalculate spreadsheet formulas. Return a temporary workbook to copy to its destination with the shell."
    }

    fn parameters(&self) -> Value {
        recalculate_parameters()
    }

    fn output_schema(&self) -> Value {
        file_output_schema("recalculate", &RECALCULATION_FORMATS)
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.inner
            .convert(arguments, context, OfficeFileOperation::Recalculate)
            .await
    }
}

const CONVERSION_FORMATS: [&str; 9] = [
    "pdf", "docx", "odt", "txt", "xlsx", "ods", "csv", "pptx", "odp",
];
const RECALCULATION_FORMATS: [&str; 2] = ["xlsx", "ods"];

fn render_parameters() -> Value {
    object_schema(
        &[
            (
                "input",
                json!({"type": "string", "description": "Path to doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf; not modified."}),
            ),
            (
                "pages",
                json!({"type": "array", "items": {"type": "integer"}, "description": "Distinct one-based pages or slides; omit for all. Spreadsheets use sheet and range instead."}),
            ),
            (
                "sheet",
                json!({"type": "string", "description": "Exact worksheet name; omit to render every visible sheet."}),
            ),
            (
                "range",
                json!({"type": "string", "description": "A1 range, such as A1:H40; requires sheet. Omit for the used area."}),
            ),
            (
                "dpi",
                json!({"type": "integer", "description": "Resolution from 24 to 600; default 144."}),
            ),
            (
                "renderer",
                json!({"type": "string", "enum": ["libreoffice", "poppler"], "description": "Rendering backend; poppler renders pdf only."}),
            ),
        ],
        &["input"],
    )
}

fn convert_parameters() -> Value {
    object_schema(
        &[
            (
                "input",
                json!({"type": "string", "description": "Path to doc, docx, odt, xls, xlsx, ods, ppt, pptx, or odp; not modified."}),
            ),
            (
                "format",
                json!({"type": "string", "enum": CONVERSION_FORMATS, "description": "Word: pdf, docx, odt, txt. Excel: pdf, xlsx, ods, csv. PowerPoint: pdf, pptx, odp."}),
            ),
            (
                "sheet",
                json!({"type": "string", "description": "Exact worksheet name for CSV only."}),
            ),
        ],
        &["input", "format"],
    )
}

fn recalculate_parameters() -> Value {
    object_schema(
        &[
            (
                "input",
                json!({"type": "string", "description": "Path to an xls, xlsx, or ods workbook; not modified."}),
            ),
            (
                "format",
                json!({"type": "string", "enum": RECALCULATION_FORMATS, "description": "Output workbook format."}),
            ),
        ],
        &["input", "format"],
    )
}

fn image_schema() -> Value {
    object_schema(
        &[
            ("page", json!({"type": "integer"})),
            ("sheet", json!({"type": "string"})),
            ("range", json!({"type": "string"})),
            ("attachmentId", json!({"type": "string"})),
            ("mediaType", json!({"type": "string"})),
            ("bytes", json!({"type": "integer"})),
            ("width", json!({"type": "integer"})),
            ("height", json!({"type": "integer"})),
            (
                "originalDimensions",
                object_schema(
                    &[
                        ("width", json!({"type": "integer"})),
                        ("height", json!({"type": "integer"})),
                    ],
                    &["width", "height"],
                ),
            ),
        ],
        &["attachmentId", "mediaType", "bytes", "width", "height"],
    )
}

fn render_output_schema() -> Value {
    object_schema(
        &[
            ("operation", json!({"type": "string", "const": "render"})),
            ("path", json!({"type": "string"})),
            ("pageCount", json!({"type": "integer"})),
            ("dpi", json!({"type": "integer"})),
            ("images", json!({"type": "array", "items": image_schema()})),
            (
                "missingFonts",
                json!({"type": "array", "items": {"type": "string"}}),
            ),
            (
                "renderer",
                json!({"type": "string", "enum": ["libreoffice", "poppler"]}),
            ),
        ],
        &[
            "operation",
            "path",
            "pageCount",
            "dpi",
            "images",
            "missingFonts",
            "renderer",
        ],
    )
}

fn file_output_schema(operation: &str, formats: &[&str]) -> Value {
    object_schema(
        &[
            ("operation", json!({"type": "string", "const": operation})),
            ("path", json!({"type": "string"})),
            ("file", json!({"type": "string"})),
            ("format", json!({"type": "string", "enum": formats})),
            ("bytes", json!({"type": "integer"})),
            ("pageCount", json!({"type": "integer"})),
            (
                "missingFonts",
                json!({"type": "array", "items": {"type": "string"}}),
            ),
        ],
        &[
            "operation",
            "path",
            "file",
            "format",
            "bytes",
            "missingFonts",
        ],
    )
}

fn render_value_json(value: &OfficeRenderValue) -> Value {
    let images: Vec<Value> = value
        .images
        .iter()
        .map(|image| {
            let mut object = Map::new();
            if let Some(page) = image.page {
                object.insert("page".to_owned(), json!(page));
            }
            if let Some(sheet) = &image.sheet {
                object.insert("sheet".to_owned(), json!(sheet));
            }
            if let Some(range) = &image.range {
                object.insert("range".to_owned(), json!(range));
            }
            object.insert("attachmentId".to_owned(), json!(image.attachment_id));
            object.insert("mediaType".to_owned(), json!(image.media_type));
            object.insert("bytes".to_owned(), json!(image.bytes));
            object.insert("width".to_owned(), json!(image.width));
            object.insert("height".to_owned(), json!(image.height));
            if let Some(original) = image.original_dimensions {
                object.insert(
                    "originalDimensions".to_owned(),
                    json!({"width": original.width, "height": original.height}),
                );
            }
            Value::Object(object)
        })
        .collect();
    json!({
        "operation": "render",
        "path": value.path,
        "pageCount": value.page_count,
        "dpi": value.dpi,
        "images": images,
        "missingFonts": value.missing_fonts,
        "renderer": value.renderer.as_str(),
    })
}

fn file_value_json(value: &OfficeFileValue) -> Value {
    let operation = match value.operation {
        OfficeFileOperation::Convert => "convert",
        OfficeFileOperation::Recalculate => "recalculate",
    };
    let mut object = json!({
        "operation": operation,
        "path": value.path,
        "file": value.file,
        "format": value.format,
        "bytes": value.bytes,
        "missingFonts": value.missing_fonts,
    });
    if let Some(page_count) = value.page_count {
        object["pageCount"] = json!(page_count);
    }
    object
}

fn object(arguments: &Value) -> Result<&Map<String, Value>, ToolError> {
    arguments
        .as_object()
        .ok_or_else(|| args_error(&["arguments must be an object".to_owned()]))
}

fn required_string(arguments: &Value, key: &str) -> Result<String, ToolError> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| args_error(&[format!("{key} must be a string")]))
}

fn optional_string(arguments: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(args_error(&[format!("{key} must be a string")])),
    }
}

fn optional_number(arguments: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_f64()
            .map(Some)
            .ok_or_else(|| args_error(&[format!("{key} must be a number")])),
        Some(_) => Err(args_error(&[format!("{key} must be a number")])),
    }
}

fn optional_pages(arguments: &Value) -> Result<Option<Vec<f64>>, ToolError> {
    let Some(value) = arguments.get("pages") else {
        return Ok(None);
    };
    let Some(values) = value.as_array() else {
        return Err(args_error(
            &["pages must be an array of numbers".to_owned()],
        ));
    };
    let mut pages = Vec::with_capacity(values.len());
    for value in values {
        let Some(page) = value.as_f64() else {
            return Err(args_error(
                &["pages must be an array of numbers".to_owned()],
            ));
        };
        pages.push(page);
    }
    Ok(Some(pages))
}

fn optional_renderer(arguments: &Value) -> Result<Option<DocumentRenderer>, ToolError> {
    match optional_string(arguments, "renderer")? {
        None => Ok(None),
        Some(value) => Ok(Some(match value.as_str() {
            "libreoffice" => DocumentRenderer::Libreoffice,
            "poppler" => DocumentRenderer::Poppler,
            _ => {
                return Err(args_error(&[
                    "renderer must be libreoffice or poppler".to_owned()
                ]));
            }
        })),
    }
}

fn conversion_format(value: &str) -> Result<OfficeConversionFormat, ToolError> {
    Ok(match value {
        "pdf" => OfficeConversionFormat::Pdf,
        "docx" => OfficeConversionFormat::Docx,
        "odt" => OfficeConversionFormat::Odt,
        "txt" => OfficeConversionFormat::Txt,
        "xlsx" => OfficeConversionFormat::Xlsx,
        "ods" => OfficeConversionFormat::Ods,
        "csv" => OfficeConversionFormat::Csv,
        "pptx" => OfficeConversionFormat::Pptx,
        "odp" => OfficeConversionFormat::Odp,
        _ => return Err(args_error(&[format!("unknown conversion format {value}")])),
    })
}

fn recalculation_format(value: &str) -> Result<OfficeRecalculationFormat, ToolError> {
    Ok(match value {
        "xlsx" => OfficeRecalculationFormat::Xlsx,
        "ods" => OfficeRecalculationFormat::Ods,
        _ => {
            return Err(args_error(&[format!(
                "unknown recalculation format {value}"
            )]));
        }
    })
}

fn args_error(violations: &[String]) -> ToolError {
    ToolError::new(
        "INVALID_ARGS",
        format!("invalid arguments: {}", violations.join("; ")),
    )
}

fn file_stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("document")
        .to_owned()
}

fn version_of(metadata: &std::fs::Metadata) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos());
    format!("{}:{modified}", metadata.len())
}

struct PreparedInput {
    display: String,
    abs: PathBuf,
    source: Arc<dyn OfficeKitSource>,
}

async fn prepare_input(
    context: &ToolContext,
    verb: &str,
    input: &str,
) -> Result<PreparedInput, ToolError> {
    let candidate = if Path::new(input).is_absolute() {
        PathBuf::from(input)
    } else {
        context.working_dir.join(input)
    };
    let abs = tokio::fs::canonicalize(&candidate)
        .await
        .map_err(|_| not_found(verb, input))?;
    let metadata = tokio::fs::metadata(&abs)
        .await
        .map_err(|_| not_found(verb, input))?;
    if !metadata.is_file() {
        return Err(ToolError::new(
            "FS_NOT_REGULAR_FILE",
            format!("cannot {verb} \"{input}\": not a regular file"),
        ));
    }
    let version = version_of(&metadata);
    if metadata.len() > 0 {
        let mut file = tokio::fs::File::open(&abs).await.map_err(|error| {
            ToolError::new(
                "FS_NOT_FOUND",
                format!("cannot {verb} \"{input}\": {error}"),
            )
        })?;
        let mut byte = [0_u8; 1];
        file.read_exact(&mut byte).await.map_err(|error| {
            ToolError::new(
                "FS_NOT_FOUND",
                format!("cannot {verb} \"{input}\": {error}"),
            )
        })?;
    }
    let after = tokio::fs::metadata(&abs)
        .await
        .map_err(|_| not_found(verb, input))?;
    if version_of(&after) != version {
        return Err(ToolError::new(
            "OFFICE_SOURCE_CHANGED",
            format!("cannot {verb} \"{input}\": The source changed."),
        ));
    }
    let key = serde_json::to_string(&(context.session_id.as_deref(), abs.to_string_lossy()))
        .unwrap_or_default();
    Ok(PreparedInput {
        display: input.to_owned(),
        abs: abs.clone(),
        source: Arc::new(LocalDocumentSource {
            key,
            version,
            bytes: Some(metadata.len()),
            path: abs,
        }),
    })
}

fn not_found(verb: &str, input: &str) -> ToolError {
    ToolError::new(
        "FS_NOT_FOUND",
        format!("cannot {verb} \"{input}\": not found"),
    )
}

struct LocalDocumentSource {
    key: String,
    version: String,
    bytes: Option<u64>,
    path: PathBuf,
}

#[async_trait]
impl OfficeKitSource for LocalDocumentSource {
    fn key(&self) -> &str {
        &self.key
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn bytes(&self) -> Option<u64> {
        self.bytes
    }

    async fn read(
        &self,
        signal: &CancellationToken,
        max_bytes: u64,
    ) -> Result<SourceRead, OfficeKitError> {
        if signal.is_cancelled() {
            return Err(OfficeKitError::cancelled());
        }
        let before = tokio::fs::metadata(&self.path)
            .await
            .map_err(|_| source_changed())?;
        if !before.is_file() || version_of(&before) != self.version {
            return Err(source_changed());
        }
        if before.len() > max_bytes {
            return Err(OfficeKitError::new(
                "input-too-large",
                "The source exceeds the reserved byte capacity.",
            ));
        }
        let bytes = tokio::fs::read(&self.path)
            .await
            .map_err(OfficeKitError::io)?;
        if bytes.len() as u64 > max_bytes {
            return Err(OfficeKitError::new(
                "input-too-large",
                "The source exceeds the reserved byte capacity.",
            ));
        }
        let after = tokio::fs::metadata(&self.path)
            .await
            .map_err(|_| source_changed())?;
        if version_of(&after) != self.version {
            return Err(source_changed());
        }
        Ok(SourceRead {
            bytes,
            version: self.version.clone(),
        })
    }
}

fn source_changed() -> OfficeKitError {
    OfficeKitError::new("source-changed", "The source changed.")
}

struct StoredImage {
    attachment_id: String,
    path: PathBuf,
    bytes: u64,
    width: u64,
    height: u64,
}

async fn store_images(
    directory: &Path,
    stem: &str,
    images: &[OfficeImage],
) -> Result<Vec<StoredImage>, ToolError> {
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|error| {
            ToolError::new(
                "OFFICE_INVALID_OUTPUT",
                format!("could not store rendered images: {error}"),
            )
        })?;
    let mut stored = Vec::with_capacity(images.len());
    for (index, image) in images.iter().enumerate() {
        let attachment_id = sha256_hex(&image.png);
        let path = directory.join(format!("{stem}-{}.png", index + 1));
        tokio::fs::write(&path, &image.png).await.map_err(|error| {
            ToolError::new(
                "OFFICE_INVALID_OUTPUT",
                format!("could not store a rendered image: {error}"),
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        stored.push(StoredImage {
            attachment_id,
            path,
            bytes: image.png.len() as u64,
            width: image.width,
            height: image.height,
        });
    }
    Ok(stored)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn office_failure(
    verb: &str,
    path: &str,
    error: OfficeKitError,
    renderer: Option<DocumentRenderer>,
) -> ToolError {
    let hint = match error.code {
        "unavailable" if renderer == Some(DocumentRenderer::Poppler) => {
            " Omit renderer, or choose libreoffice."
        }
        "unavailable" => {
            " Tell the user this operation is unavailable, or retry later if the cause may be temporary; do not substitute system soffice, npx, or another converter."
        }
        "busy" => " Retry after other document operations finish.",
        "output-too-large" if verb == "render" => {
            " Select fewer pages, a smaller range, or a lower dpi."
        }
        _ => "",
    };
    let code = if error.code == "cancelled" {
        "CANCELLED".to_owned()
    } else {
        tool_error_code_for_kit_code(error.code).map_or_else(
            || "OFFICE_CONVERSION_FAILED".to_owned(),
            |code| code.as_str().to_owned(),
        )
    };
    ToolError::new(
        code,
        format!("cannot {verb} \"{path}\": {}{hint}", error.message),
    )
}
