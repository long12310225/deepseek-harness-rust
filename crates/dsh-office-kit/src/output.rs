//! Read only bounded, regular output files created inside a private task
//! directory.
//!
//! Ports `packages/document/office-kit/src/output.ts`.

use std::io::Read;
use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::error::OfficeKitError;

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// Refuse missing, link-shaped, oversized, truncated, and changing output.
///
/// # Errors
///
/// `invalid-output` for a non-regular or changing file, `output-too-large`
/// above `limit`, `cancelled` when the caller withdraws, and `io` for an
/// unreadable path.
pub async fn read_output(
    path: &Path,
    limit: u64,
    signal: &CancellationToken,
) -> Result<Vec<u8>, OfficeKitError> {
    if signal.is_cancelled() {
        return Err(OfficeKitError::cancelled());
    }
    let path = path.to_path_buf();
    let token = signal.clone();
    tokio::task::spawn_blocking(move || read_output_blocking(&path, limit, &token))
        .await
        .map_err(OfficeKitError::io)?
}

fn read_output_blocking(
    path: &Path,
    limit: u64,
    signal: &CancellationToken,
) -> Result<Vec<u8>, OfficeKitError> {
    if signal.is_cancelled() {
        return Err(OfficeKitError::cancelled());
    }
    let entry = std::fs::symlink_metadata(path).map_err(OfficeKitError::io)?;
    if !entry.file_type().is_file() {
        return Err(OfficeKitError::invalid_output(
            "The converter output is not a regular file.",
        ));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    let mut file = options.open(path).map_err(OfficeKitError::io)?;
    let info = file.metadata().map_err(OfficeKitError::io)?;
    if !info.is_file() {
        return Err(OfficeKitError::invalid_output(
            "The converter output is not a regular file.",
        ));
    }
    if info.len() > limit {
        return Err(OfficeKitError::output_too_large(
            "The converter output exceeds its byte limit.",
        ));
    }
    read_from(&mut file, info.len(), limit, signal)
}

fn read_from<R: Read>(
    reader: &mut R,
    size: u64,
    limit: u64,
    signal: &CancellationToken,
) -> Result<Vec<u8>, OfficeKitError> {
    if signal.is_cancelled() {
        return Err(OfficeKitError::cancelled());
    }
    let target = (size.saturating_add(1)).min(limit.saturating_add(1));
    let mut bytes = Vec::with_capacity(usize::try_from(target).unwrap_or(0));
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        if signal.is_cancelled() {
            return Err(OfficeKitError::cancelled());
        }
        let remaining = usize::try_from(size.saturating_add(1))
            .unwrap_or(usize::MAX)
            .saturating_sub(bytes.len());
        if remaining == 0 {
            break;
        }
        let chunk = remaining.min(buffer.len());
        let read = reader
            .read(&mut buffer[..chunk])
            .map_err(OfficeKitError::io)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    if signal.is_cancelled() {
        return Err(OfficeKitError::cancelled());
    }
    if bytes.len() as u64 > limit {
        return Err(OfficeKitError::output_too_large(
            "The converter output exceeds its byte limit.",
        ));
    }
    if bytes.len() as u64 != size {
        return Err(OfficeKitError::invalid_output(
            "The converter output changed while it was read.",
        ));
    }
    Ok(bytes)
}

/// Read a complete PDF output.
///
/// # Errors
///
/// Every [`read_output`] failure plus `invalid-output` for a missing PDF header
/// or end marker.
pub async fn read_pdf(
    path: &Path,
    limit: u64,
    signal: &CancellationToken,
) -> Result<Vec<u8>, OfficeKitError> {
    let pdf = read_output(path, limit, signal).await?;
    if !has_pdf_header(&pdf) || !pdf_ends(&pdf) {
        return Err(OfficeKitError::invalid_output(
            "The converter did not produce a complete PDF.",
        ));
    }
    Ok(pdf)
}

/// Read a complete PNG output.
///
/// # Errors
///
/// Every [`read_output`] failure plus `invalid-output` for a wrong signature.
pub async fn read_png(
    path: &Path,
    limit: u64,
    signal: &CancellationToken,
) -> Result<Vec<u8>, OfficeKitError> {
    let png = read_output(path, limit, signal).await?;
    if !png.starts_with(&PNG_SIGNATURE) {
        return Err(OfficeKitError::invalid_output(
            "The converter did not produce a PNG image.",
        ));
    }
    Ok(png)
}

fn has_pdf_header(pdf: &[u8]) -> bool {
    pdf.len() >= 8
        && &pdf[..5] == b"%PDF-"
        && pdf[5].is_ascii_digit()
        && pdf[6] == b'.'
        && pdf[7].is_ascii_digit()
}

fn pdf_ends(pdf: &[u8]) -> bool {
    let start = pdf.len().saturating_sub(1024);
    String::from_utf8_lossy(&pdf[start..])
        .trim_end()
        .ends_with("%%EOF")
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const PDF: &[u8] = b"%PDF-1.7\npreview\n%%EOF\n";

    #[test]
    fn buffered_reads_reject_growth_shrinkage_and_cancellation() {
        let mut grown = PDF.to_vec();
        grown.push(0);
        let mut reader = Cursor::new(grown);
        let error = read_from(
            &mut reader,
            PDF.len() as u64,
            PDF.len() as u64,
            &CancellationToken::new(),
        )
        .expect_err("growth");
        assert_eq!(error.code, "output-too-large");

        let mut reader = Cursor::new(PDF.to_vec());
        let error = read_from(
            &mut reader,
            PDF.len() as u64 + 4,
            PDF.len() as u64 + 4,
            &CancellationToken::new(),
        )
        .expect_err("shrink");
        assert_eq!(error.code, "invalid-output");
        assert!(error.message.contains("changed while it was read"));

        let token = CancellationToken::new();
        token.cancel();
        let mut reader = Cursor::new(PDF.to_vec());
        let error = read_from(&mut reader, PDF.len() as u64, 1024, &token).expect_err("cancelled");
        assert_eq!(error.code, "cancelled");

        let mut reader = Cursor::new(PDF.to_vec());
        assert_eq!(
            read_from(
                &mut reader,
                PDF.len() as u64,
                1024,
                &CancellationToken::new()
            )
            .expect("complete"),
            PDF
        );
    }

    #[tokio::test]
    async fn reads_a_complete_pdf_and_png() {
        let directory = tempfile::tempdir().expect("temp");
        let pdf_path = directory.path().join("preview.pdf");
        std::fs::write(&pdf_path, PDF).expect("pdf");
        assert_eq!(
            read_pdf(&pdf_path, 1024, &CancellationToken::new())
                .await
                .expect("pdf"),
            PDF
        );

        let png_path = directory.path().join("preview.png");
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(b"payload");
        std::fs::write(&png_path, &png).expect("png");
        assert_eq!(
            read_png(&png_path, 1024, &CancellationToken::new())
                .await
                .expect("png"),
            png
        );
    }

    #[tokio::test]
    async fn rejects_incomplete_signatures_oversize_and_non_files() {
        let directory = tempfile::tempdir().expect("temp");
        let no_eof = directory.path().join("no-eof.pdf");
        std::fs::write(&no_eof, b"%PDF-1.7\nbody\n").expect("pdf");
        let error = read_pdf(&no_eof, 1024, &CancellationToken::new())
            .await
            .expect_err("incomplete");
        assert_eq!(error.code, "invalid-output");
        assert!(error.message.contains("complete PDF"));

        let not_pdf = directory.path().join("not.pdf");
        std::fs::write(&not_pdf, b"hello").expect("pdf");
        let error = read_pdf(&not_pdf, 1024, &CancellationToken::new())
            .await
            .expect_err("header");
        assert_eq!(error.code, "invalid-output");

        let not_png = directory.path().join("not.png");
        std::fs::write(&not_png, b"hello").expect("png");
        let error = read_png(&not_png, 1024, &CancellationToken::new())
            .await
            .expect_err("signature");
        assert_eq!(error.code, "invalid-output");
        assert!(error.message.contains("PNG"));

        let pdf_path = directory.path().join("large.pdf");
        std::fs::write(&pdf_path, PDF).expect("pdf");
        let error = read_pdf(&pdf_path, 4, &CancellationToken::new())
            .await
            .expect_err("limit");
        assert_eq!(error.code, "output-too-large");

        let error = read_pdf(directory.path(), 1024, &CancellationToken::new())
            .await
            .expect_err("directory");
        assert_eq!(error.code, "invalid-output");
        assert!(error.message.contains("not a regular file"));

        let missing = directory.path().join("missing.pdf");
        let error = read_pdf(&missing, 1024, &CancellationToken::new())
            .await
            .expect_err("missing");
        assert_eq!(error.code, "io");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_a_link_to_a_regular_output() {
        let directory = tempfile::tempdir().expect("temp");
        let target = directory.path().join("target.pdf");
        std::fs::write(&target, PDF).expect("pdf");
        let link = directory.path().join("link.pdf");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        let error = read_pdf(&link, 1024, &CancellationToken::new())
            .await
            .expect_err("link");
        assert_eq!(error.code, "invalid-output");
    }
}
