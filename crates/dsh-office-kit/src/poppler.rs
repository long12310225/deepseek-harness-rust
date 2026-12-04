//! PDF rasterization with Poppler's `pdfinfo` and `pdftoppm` as short-lived
//! subprocesses.
//!
//! Ports `packages/document/office-kit/src/poppler.ts`. The port writes the
//! authorized PDF to a private Host temporary file and passes its path, instead
//! of streaming it through each process's stdin (D-040); image bytes are still
//! read from stdout and bounded by the request.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

use crate::error::OfficeKitError;
use crate::types::{OfficeImage, OfficeOperationOutput};

/// Configured Poppler executables: bare PATH names or absolute paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopplerExecutables {
    /// `pdftoppm` command.
    pub pdftoppm: String,
    /// `pdfinfo` command.
    pub pdfinfo: String,
}

impl Default for PopplerExecutables {
    fn default() -> Self {
        Self {
            pdftoppm: "pdftoppm".to_owned(),
            pdfinfo: "pdfinfo".to_owned(),
        }
    }
}

/// Resolved Poppler executables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopplerTools {
    /// Resolved `pdftoppm` path.
    pub pdftoppm: PathBuf,
    /// Resolved `pdfinfo` path.
    pub pdfinfo: PathBuf,
}

/// Selection, resolution, and limits for one PDF render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopplerImagesRequest {
    /// Distinct one-based pages; omission renders every page.
    pub pages: Option<Vec<u32>>,
    /// Raster resolution; omission uses 144 DPI.
    pub dpi: Option<u32>,
    /// Inclusive count of returned images.
    pub max_images: u64,
    /// Inclusive pixel count of each image.
    pub max_pixels: u64,
    /// Inclusive width and height of each image.
    pub max_dimension: u64,
    /// Inclusive PNG bytes across all images.
    pub max_bytes: u64,
}

const DEFAULT_DPI: u32 = 144;
const STDERR_BYTES: u64 = 8192;
const PDFINFO_STDOUT_BYTES: u64 = 65_536;
const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// Locate both Poppler executables.
///
/// # Errors
///
/// `unavailable` when either executable is absent or not executable.
pub fn locate_poppler(executables: &PopplerExecutables) -> Result<PopplerTools, OfficeKitError> {
    let pdftoppm = resolve_executable(&executables.pdftoppm)?;
    let pdfinfo = resolve_executable(&executables.pdfinfo)?;
    Ok(PopplerTools { pdftoppm, pdfinfo })
}

/// Render selected PDF pages under one deadline.
///
/// # Errors
///
/// `invalid-request` for a malformed or out-of-range selection,
/// `output-too-large` above a count, pixel, dimension, or byte limit,
/// `invalid-document` when Poppler cannot open the PDF, `invalid-output` for
/// unexpected Poppler output, `timeout` past the deadline, `failed` for other
/// process failures, and `cancelled` when the caller withdraws.
pub async fn render_pdf(
    tools: &PopplerTools,
    pdf: &[u8],
    request: &PopplerImagesRequest,
    timeout_ms: u64,
    signal: &CancellationToken,
) -> Result<OfficeOperationOutput, OfficeKitError> {
    let dpi = request.dpi.unwrap_or(DEFAULT_DPI);
    check_selection(request)?;
    match tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        render_inner(tools, pdf, request, dpi, signal),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err(OfficeKitError::new(
            "timeout",
            format!("Poppler rendering exceeded {timeout_ms} ms."),
        )),
    }
}

async fn render_inner(
    tools: &PopplerTools,
    pdf: &[u8],
    request: &PopplerImagesRequest,
    dpi: u32,
    signal: &CancellationToken,
) -> Result<OfficeOperationOutput, OfficeKitError> {
    let temp = tempfile::Builder::new()
        .prefix("dsh-office-poppler-")
        .suffix(".pdf")
        .tempfile()
        .map_err(OfficeKitError::io)?;
    std::fs::write(temp.path(), pdf).map_err(OfficeKitError::io)?;
    let path = temp.path().to_string_lossy().into_owned();
    let info = run_process(
        &tools.pdfinfo,
        std::slice::from_ref(&path),
        PDFINFO_STDOUT_BYTES,
        STDERR_BYTES,
        signal,
    )
    .await?;
    ensure_success("pdfinfo", &info)?;
    let page_count = parse_page_count(&String::from_utf8_lossy(&info.stdout))?;
    let pages = select_pages(request, page_count)?;
    let runs = contiguous_runs(&pages);
    let mut images = Vec::new();
    let mut remaining = request.max_bytes;
    for (first, last) in runs {
        let args = [
            "-png".to_owned(),
            "-cropbox".to_owned(),
            "-r".to_owned(),
            dpi.to_string(),
            "-f".to_owned(),
            first.to_string(),
            "-l".to_owned(),
            last.to_string(),
            path.clone(),
            "-".to_owned(),
        ];
        let output = run_process(&tools.pdftoppm, &args, remaining, STDERR_BYTES, signal).await?;
        ensure_success("pdftoppm", &output)?;
        let pngs = split_pngs(&output.stdout, remaining)?;
        let expected = usize::try_from(last - first + 1).unwrap_or(0);
        if pngs.len() != expected {
            return Err(OfficeKitError::invalid_output(format!(
                "pdftoppm returned {} images for {} pages.",
                pngs.len(),
                last - first + 1
            )));
        }
        for (index, split) in pngs.into_iter().enumerate() {
            let page = first + u32::try_from(index).unwrap_or(0);
            if split.width > request.max_dimension
                || split.height > request.max_dimension
                || split.width.saturating_mul(split.height) > request.max_pixels
            {
                return Err(OfficeKitError::output_too_large(format!(
                    "Page {page} rendered at {}x{} px, above maxPixels or maxDimension; reduce DPI or raise the image limits.",
                    split.width, split.height
                )));
            }
            remaining = remaining.saturating_sub(split.png.len() as u64);
            images.push(OfficeImage {
                png: split.png,
                width: split.width,
                height: split.height,
                page: Some(u64::from(page)),
                sheet: None,
                range: None,
            });
        }
    }
    Ok(OfficeOperationOutput::Images {
        images,
        page_count: u64::from(page_count),
        dpi,
        missing_fonts: Vec::new(),
    })
}

fn ensure_success(program: &str, output: &ProcessOutput) -> Result<(), OfficeKitError> {
    if output.status == Some(0) {
        return Ok(());
    }
    if output.status == Some(1) {
        return Err(OfficeKitError::new(
            "invalid-document",
            "Poppler could not open the PDF.",
        ));
    }
    let status = output
        .status
        .map_or_else(|| "signal".to_owned(), |code| code.to_string());
    Err(OfficeKitError::new(
        "failed",
        format!("{program} failed with exit {status}."),
    ))
}

fn check_selection(request: &PopplerImagesRequest) -> Result<(), OfficeKitError> {
    if let Some(pages) = &request.pages
        && pages.len() as u64 > request.max_images
    {
        return Err(OfficeKitError::output_too_large(
            "Selected page count exceeds maxImages.",
        ));
    }
    Ok(())
}

fn select_pages(
    request: &PopplerImagesRequest,
    page_count: u32,
) -> Result<Vec<u32>, OfficeKitError> {
    if page_count < 1 {
        return Err(OfficeKitError::new(
            "invalid-document",
            "The document contains no renderable pages.",
        ));
    }
    let Some(pages) = &request.pages else {
        if u64::from(page_count) > request.max_images {
            return Err(OfficeKitError::output_too_large(
                "Selected page count exceeds maxImages; select pages or raise the limit.",
            ));
        }
        return Ok((1..=page_count).collect());
    };
    let mut pages = pages.clone();
    pages.sort_unstable();
    if pages.iter().max().is_some_and(|page| *page > page_count) {
        return Err(OfficeKitError::new(
            "invalid-request",
            format!("Selected page lies outside the {page_count}-page document."),
        ));
    }
    Ok(pages)
}

fn contiguous_runs(pages: &[u32]) -> Vec<(u32, u32)> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for page in pages {
        match runs.last_mut() {
            Some(last) if last.1.saturating_add(1) == *page => last.1 = *page,
            _ => runs.push((*page, *page)),
        }
    }
    runs
}

fn parse_page_count(stdout: &str) -> Result<u32, OfficeKitError> {
    let mut found = None;
    for line in stdout.lines() {
        let Some(rest) = line.strip_prefix("Pages:") else {
            continue;
        };
        let rest = rest.trim();
        if !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()) {
            found = rest.parse::<u32>().ok();
        }
    }
    found.ok_or_else(|| OfficeKitError::invalid_output("pdfinfo did not report the page count."))
}

struct SplitPng {
    png: Vec<u8>,
    width: u64,
    height: u64,
}

fn split_pngs(bytes: &[u8], max_bytes: u64) -> Result<Vec<SplitPng>, OfficeKitError> {
    if bytes.len() as u64 > max_bytes {
        return Err(OfficeKitError::output_too_large(format!(
            "The rendered images exceed the {max_bytes}-byte limit."
        )));
    }
    let mut images = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let start = offset;
        if bytes.len() - offset < 8 || bytes[offset..offset + 8] != PNG_SIGNATURE {
            return Err(OfficeKitError::invalid_output(
                "pdftoppm did not produce a PNG image.",
            ));
        }
        offset += 8;
        loop {
            if bytes.len() - offset < 8 {
                return Err(OfficeKitError::invalid_output(
                    "pdftoppm output ended inside a PNG image.",
                ));
            }
            let length = u32::from_be_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]) as usize;
            let chunk_type = &bytes[offset + 4..offset + 8];
            let total = 8_usize.saturating_add(length).saturating_add(4);
            if bytes.len() - offset < total {
                return Err(OfficeKitError::invalid_output(
                    "pdftoppm output ended inside a PNG image.",
                ));
            }
            offset += total;
            if chunk_type == b"IEND" {
                break;
            }
        }
        let png = bytes[start..offset].to_vec();
        if png.len() < 24 {
            return Err(OfficeKitError::invalid_output(
                "pdftoppm did not produce a PNG image.",
            ));
        }
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]) as u64;
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]) as u64;
        images.push(SplitPng { png, width, height });
    }
    Ok(images)
}

struct ProcessOutput {
    stdout: Vec<u8>,
    #[allow(dead_code)]
    stderr: Vec<u8>,
    status: Option<i32>,
}

async fn run_process(
    program: &Path,
    args: &[String],
    stdout_limit: u64,
    stderr_limit: u64,
    signal: &CancellationToken,
) -> Result<ProcessOutput, OfficeKitError> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        OfficeKitError::new(
            "failed",
            format!("could not start {}: {error}", program.display()),
        )
    })?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| OfficeKitError::new("failed", "the process has no stdout pipe"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| OfficeKitError::new("failed", "the process has no stderr pipe"))?;
    let (stdout, stdout_exceeded) = tokio::select! {
        biased;
        () = signal.cancelled() => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(OfficeKitError::cancelled());
        }
        result = read_bounded(&mut stdout, stdout_limit) => result.map_err(OfficeKitError::io)?,
    };
    if stdout_exceeded {
        return Err(OfficeKitError::output_too_large(format!(
            "The rendered images exceed the {stdout_limit}-byte limit."
        )));
    }
    let (stderr, _) = read_bounded(&mut stderr, stderr_limit)
        .await
        .map_err(OfficeKitError::io)?;
    let status = child.wait().await.map_err(OfficeKitError::io)?;
    Ok(ProcessOutput {
        stdout,
        stderr,
        status: status.code(),
    })
}

async fn read_bounded<R: AsyncRead + Unpin>(
    reader: &mut R,
    limit: u64,
) -> io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok((bytes, false));
        }
        let kept = bytes.len() as u64;
        if kept.saturating_add(read as u64) > limit {
            let take = usize::try_from(limit.saturating_sub(kept)).unwrap_or(usize::MAX);
            bytes.extend_from_slice(&buffer[..take.min(read)]);
            return Ok((bytes, true));
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
}

/// Resolve one executable in the current environment.
///
/// # Errors
///
/// `unavailable` when the command is not an executable file on PATH.
pub fn resolve_executable(command: &str) -> Result<PathBuf, OfficeKitError> {
    let path = Path::new(command);
    let explicit = command.contains('/') || command.contains('\\');
    if path.is_absolute() || explicit {
        if is_executable_file(path) {
            return Ok(path.to_path_buf());
        }
        return Err(not_found(command));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            let candidate = directory.join(command);
            if is_executable_file(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(not_found(command))
}

fn not_found(command: &str) -> OfficeKitError {
    OfficeKitError::unavailable(format!(
        "Poppler was not found: {command}. Install Poppler or configure poppler executable paths."
    ))
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}
