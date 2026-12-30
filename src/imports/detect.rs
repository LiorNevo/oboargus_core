//! Uploaded-file MIME validation and adapter detection helpers.

use crate::imports::error::{ImportError, ImportResult};

/// Maximum number of bytes accepted for one upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadLimits {
    /// Maximum bytes.
    pub max_bytes: usize,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            max_bytes: 20 * 1024 * 1024,
        }
    }
}

/// Validate a file's size and declared MIME type.
///
/// The extension is cross-checked against magic bytes where possible. A file
/// is accepted only when its validated MIME type is in `allowed`.
pub fn validate_upload(
    filename: &str,
    declared_mime: Option<&str>,
    bytes: &[u8],
    allowed: &[String],
    limits: UploadLimits,
) -> ImportResult<String> {
    if bytes.is_empty() {
        return Err(ImportError::Validation(
            "the uploaded file is empty".to_string(),
        ));
    }
    if bytes.len() > limits.max_bytes {
        return Err(ImportError::Validation(format!(
            "file exceeds the {} byte limit",
            limits.max_bytes
        )));
    }
    let mime = validated_mime(filename, bytes)?;
    if let Some(declared) = declared_mime
        && !declared.is_empty()
        && declared != "application/octet-stream"
        && declared != mime
    {
        return Err(ImportError::Validation(format!(
            "declared MIME type {declared} does not match detected {mime}"
        )));
    }
    if !allowed.is_empty() && !allowed.iter().any(|value| value == mime) {
        return Err(ImportError::Unsupported(format!(
            "MIME type {mime} is not enabled for imports"
        )));
    }
    Ok(mime.to_string())
}

/// Detect a canonical MIME type from magic bytes and extension.
pub fn validated_mime(filename: &str, bytes: &[u8]) -> ImportResult<&'static str> {
    let extension = filename
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    if bytes.starts_with(b"%PDF") {
        return Ok("application/pdf");
    }
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) && extension == "xls" {
        return Ok("application/vnd.ms-excel");
    }
    if bytes.starts_with(b"PK\x03\x04")
        && matches!(extension.as_str(), "xlsx" | "xlsm" | "docx" | "zip")
    {
        return Ok("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Ok("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok("image/jpeg");
    }
    if bytes.starts_with(b"II*\x00") || bytes.starts_with(b"MM\x00*") {
        return Ok("image/tiff");
    }
    match extension.as_str() {
        "csv" => Ok("text/csv"),
        "txt" => Ok("text/plain"),
        "png" => Err(ImportError::Unsupported(
            "file has a PNG extension but no PNG signature".to_string(),
        )),
        "jpg" | "jpeg" => Err(ImportError::Unsupported(
            "file has a JPEG extension but no JPEG signature".to_string(),
        )),
        "pdf" => Err(ImportError::Unsupported(
            "file has a PDF extension but no PDF signature".to_string(),
        )),
        "xlsx" => Err(ImportError::Unsupported(
            "file has an XLSX extension but no ZIP signature".to_string(),
        )),
        _ => Err(ImportError::Unsupported(format!(
            "unsupported file type .{extension}"
        ))),
    }
}

/// Decode text-like uploads for adapters.
pub fn decode_text(mime: &str, bytes: &[u8]) -> Option<String> {
    if mime.starts_with("text/") || mime == "application/json" {
        return String::from_utf8(bytes.to_vec()).ok();
    }
    None
}
