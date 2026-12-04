//! Poppler rendering through fake `pdfinfo`/`pdftoppm` executables.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dsh_office_kit::{
    OfficeImage, OfficeKitError, OfficeOperationOutput, PopplerImagesRequest, PopplerTools,
    locate_poppler, render_pdf,
};
use tokio_util::sync::CancellationToken;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).expect("script");
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("mode");
}

fn tools(directory: &Path, pages: u32, png: &[u8]) -> (PopplerTools, PathBuf) {
    let png_path = directory.join("one.png");
    std::fs::write(&png_path, png).expect("png");
    let pdfinfo = directory.join("pdfinfo");
    executable(
        &pdfinfo,
        &format!("#!/bin/sh\necho 'Title: forged'\necho 'Pages: {pages}'\n"),
    );
    let pdftoppm = directory.join("pdftoppm");
    executable(
        &pdftoppm,
        &format!(
            "#!/bin/sh\nfirst=1\nlast=1\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -f) first=$2; shift 2;;\n    -l) last=$2; shift 2;;\n    *) shift;;\n  esac\ndone\ni=$first\nwhile [ $i -le $last ]; do cat '{}'; i=$((i+1)); done\n",
            png_path.display()
        ),
    );
    (PopplerTools { pdfinfo, pdftoppm }, png_path)
}

fn request(
    pages: Option<Vec<u32>>,
    max_images: u64,
    max_pixels: u64,
    max_dimension: u64,
    max_bytes: u64,
) -> PopplerImagesRequest {
    PopplerImagesRequest {
        pages,
        dpi: None,
        max_images,
        max_pixels,
        max_dimension,
        max_bytes,
    }
}

fn images(result: OfficeOperationOutput) -> (Vec<OfficeImage>, u64, u32) {
    match result {
        OfficeOperationOutput::Images {
            images,
            page_count,
            dpi,
            ..
        } => (images, page_count, dpi),
        other => panic!("unexpected output: {other:?}"),
    }
}

async fn render(
    tools: &PopplerTools,
    request: &PopplerImagesRequest,
) -> Result<OfficeOperationOutput, OfficeKitError> {
    render_pdf(
        tools,
        b"%PDF-1.4\npreview\n%%EOF\n",
        request,
        5_000,
        &CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn renders_every_page_with_the_default_dpi() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 3, PNG);
    let (images, page_count, dpi) = images(
        render(&tools, &request(None, 3, 100, 10, 10_000))
            .await
            .expect("render"),
    );
    assert_eq!(page_count, 3);
    assert_eq!(dpi, 144);
    assert_eq!(images.len(), 3);
    assert_eq!(
        images.iter().map(|image| image.page).collect::<Vec<_>>(),
        vec![Some(1), Some(2), Some(3)]
    );
    assert!(
        images
            .iter()
            .all(|image| image.width == 1 && image.height == 1)
    );
    assert_eq!(images[0].png, PNG);
}

#[tokio::test]
async fn sorts_selected_pages_and_renders_consecutive_runs() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 5, PNG);
    let (images, page_count, _) = images(
        render(&tools, &request(Some(vec![4, 2]), 2, 100, 10, 10_000))
            .await
            .expect("render"),
    );
    assert_eq!(page_count, 5);
    assert_eq!(
        images.iter().map(|image| image.page).collect::<Vec<_>>(),
        vec![Some(2), Some(4)]
    );
}

#[tokio::test]
async fn takes_the_last_pages_line() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 0, PNG);
    executable(
        &tools.pdfinfo,
        "#!/bin/sh\necho 'Pages: 99'\necho 'Pages: 2'\n",
    );
    let (images, page_count, _) = images(
        render(&tools, &request(None, 2, 100, 10, 10_000))
            .await
            .expect("render"),
    );
    assert_eq!(page_count, 2);
    assert_eq!(images.len(), 2);
}

#[tokio::test]
async fn refuses_selection_and_selected_page_limits_before_rendering() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 5, PNG);
    let error = render_pdf(
        &tools,
        b"%PDF-1.4\n",
        &request(Some(vec![1, 2, 3, 4]), 3, 100, 10, 10_000),
        5_000,
        &CancellationToken::new(),
    )
    .await
    .expect_err("maxImages");
    assert_eq!(error.code, "output-too-large");
    assert!(
        error
            .message
            .contains("Selected page count exceeds maxImages")
    );

    let error = render(&tools, &request(None, 4, 100, 10, 10_000))
        .await
        .expect_err("all pages exceed maxImages");
    assert_eq!(error.code, "output-too-large");
    assert!(error.message.contains("select pages or raise the limit"));

    let error = render(&tools, &request(Some(vec![6]), 1, 100, 10, 10_000))
        .await
        .expect_err("out of range");
    assert_eq!(error.code, "invalid-request");
    assert!(error.message.contains("outside the 5-page document"));
}

#[tokio::test]
async fn refuses_dimensions_above_the_limit() {
    let directory = tempfile::tempdir().expect("temp");
    let mut large = PNG.to_vec();
    large[16..20].copy_from_slice(&2_u32.to_be_bytes());
    large[20..24].copy_from_slice(&2_u32.to_be_bytes());
    let (tools, _) = tools(directory.path(), 1, &large);
    let error = render(&tools, &request(None, 1, 100, 1, 10_000))
        .await
        .expect_err("dimensions");
    assert_eq!(error.code, "output-too-large");
    assert!(error.message.contains("Page 1 rendered at 2x2 px"));
}

#[tokio::test]
async fn refuses_bytes_above_the_limit() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 1, PNG);
    let error = render(&tools, &request(None, 1, 100, 10, 10))
        .await
        .expect_err("bytes");
    assert_eq!(error.code, "output-too-large");
    assert!(error.message.contains("10-byte limit"));
}

#[tokio::test]
async fn classifies_process_failures_and_truncated_output() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 1, PNG);
    executable(&tools.pdftoppm, "#!/bin/sh\ncat >/dev/null\nexit 1\n");
    let error = render(&tools, &request(None, 1, 100, 10, 10_000))
        .await
        .expect_err("invalid document");
    assert_eq!(error.code, "invalid-document");
    assert!(error.message.contains("could not open the PDF"));

    let truncated = directory.path().join("truncated.png");
    std::fs::write(&truncated, &PNG[..PNG.len() - 4]).expect("truncated");
    executable(
        &tools.pdftoppm,
        &format!("#!/bin/sh\ncat '{}'\n", truncated.display()),
    );
    let error = render(&tools, &request(None, 1, 100, 10, 10_000))
        .await
        .expect_err("truncated");
    assert_eq!(error.code, "invalid-output");
    assert!(error.message.contains("ended inside a PNG image"));
}

#[tokio::test]
async fn timeout_and_cancellation_kill_the_process() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 1, PNG);
    executable(&tools.pdftoppm, "#!/bin/sh\nsleep 5\n");
    let error = render_pdf(
        &tools,
        b"%PDF-1.4\n",
        &request(None, 1, 100, 10, 10_000),
        50,
        &CancellationToken::new(),
    )
    .await
    .expect_err("timeout");
    assert_eq!(error.code, "timeout");
    assert!(error.message.contains("exceeded 50 ms"));

    let token = CancellationToken::new();
    let cancelling = {
        let token = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            token.cancel();
        })
    };
    let error = render_pdf(
        &tools,
        b"%PDF-1.4\n",
        &request(None, 1, 100, 10, 10_000),
        5_000,
        &token,
    )
    .await
    .expect_err("cancelled");
    assert_eq!(error.code, "cancelled");
    cancelling.await.expect("cancel task");
}

#[test]
fn locates_absolute_executables_and_reports_missing_ones() {
    let directory = tempfile::tempdir().expect("temp");
    let (tools, _) = tools(directory.path(), 1, PNG);
    let located = locate_poppler(&dsh_office_kit::PopplerExecutables {
        pdftoppm: tools.pdftoppm.to_string_lossy().into_owned(),
        pdfinfo: tools.pdfinfo.to_string_lossy().into_owned(),
    })
    .expect("located");
    assert_eq!(located, tools);

    let error = locate_poppler(&dsh_office_kit::PopplerExecutables {
        pdftoppm: directory
            .path()
            .join("missing")
            .to_string_lossy()
            .into_owned(),
        pdfinfo: tools.pdfinfo.to_string_lossy().into_owned(),
    })
    .expect_err("missing");
    assert_eq!(error.code, "unavailable");
    assert!(error.message.contains("Poppler was not found"));
}
