//! Corpus inventory and content fingerprints.
//!
//! The inventory walks the corpus deterministically, hashes each file while
//! streaming it, and records the metadata needed by the manifest. It never
//! changes a source file.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bx_wealth::error::BxWealthError;

/// One source file discovered in the corpus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorpusFile {
    /// Original file name.
    pub original_filename: String,
    /// Path relative to the corpus root, using `/` separators.
    pub relative_path: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// SHA-256 content fingerprint.
    pub sha256: String,
    /// Detected MIME type from the extension.
    pub mime_type: String,
    /// Stable content identity: `sha256:<hash>:<normalized path>`.
    pub document_key: String,
}

impl CorpusFile {
    /// Build a corpus file record from its absolute path and root.
    pub fn from_path(root: &Path, path: &Path) -> Result<Self, BxWealthError> {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| BxWealthError::Validation("file is outside the corpus".to_string()))?;
        let relative_path = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let original_filename = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let metadata = fs::metadata(path)?;
        let sha256 = hash_file(path)?;
        let document_key = document_key(&sha256, &relative_path);
        let mime_type = mime_for_filename(&original_filename).to_string();
        Ok(Self {
            original_filename,
            relative_path,
            size_bytes: metadata.len(),
            sha256,
            mime_type,
            document_key,
        })
    }
}

/// A stable document identity from content and original path.
pub fn document_key(sha256: &str, relative_path: &str) -> String {
    let normalized = relative_path
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    format!("sha256:{sha256}:{normalized}")
}

/// Detect a MIME type from the file name.
pub fn mime_for_filename(filename: &str) -> &'static str {
    match filename
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("xls") => "application/vnd.ms-excel",
        Some("csv") => "text/csv",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// Stream a file through SHA-256 without loading it into memory.
pub fn hash_file(path: &Path) -> Result<String, BxWealthError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Compute the corpus fingerprint from sorted path/fingerprint pairs.
pub fn corpus_fingerprint(files: &[CorpusFile]) -> String {
    let mut pairs = files
        .iter()
        .map(|file| format!("{}\t{}", file.relative_path, file.sha256))
        .collect::<Vec<_>>();
    pairs.sort();
    let mut hasher = Sha256::new();
    for pair in pairs {
        hasher.update(pair.as_bytes());
        hasher.update(b"\n");
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Walk the corpus root and return every source file in deterministic order.
pub fn inventory(root: &Path) -> Result<Vec<CorpusFile>, BxWealthError> {
    if !root.is_dir() {
        return Err(BxWealthError::CorpusUnavailable(format!(
            "{} is not a directory",
            root.display()
        )));
    }
    let mut paths = Vec::new();
    collect_paths(root, root, &mut paths)?;
    paths.sort();
    paths
        .into_iter()
        .map(|path| CorpusFile::from_path(root, &path))
        .collect()
}

fn collect_paths(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), BxWealthError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if is_generated(relative) {
            continue;
        }
        if path.is_dir() {
            collect_paths(root, &path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn is_generated(relative: &Path) -> bool {
    let first = relative
        .components()
        .next()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default();
    if first == "index" {
        return true;
    }
    let filename = relative
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if relative.components().count() == 1 && filename == "README.md" {
        return true;
    }
    filename == ".DS_Store" || filename.ends_with(".tmp") || filename.ends_with(".swp")
}

/// A date resolved from content or a filename, with its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDate {
    /// The date, when resolved.
    pub date: NaiveDate,
    /// Where the date came from.
    pub source: DateSource,
}

/// Where a date came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateSource {
    /// Parsed from document text.
    Content,
    /// Parsed from the filename.
    Filename,
    /// Supplied by the operator.
    Manual,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_keys_are_stable_and_normalized() {
        assert_eq!(
            document_key("abc", "folder/file.pdf"),
            "sha256:abc:folder/file.pdf"
        );
    }

    #[test]
    fn mime_detection_covers_the_corpus_types() {
        assert_eq!(mime_for_filename("a.pdf"), "application/pdf");
        assert_eq!(mime_for_filename("a.xls"), "application/vnd.ms-excel");
        assert!(mime_for_filename("a.bin").starts_with("application/"));
    }

    #[test]
    fn fingerprint_is_order_independent() {
        let file_a = CorpusFile {
            original_filename: "a.pdf".to_string(),
            relative_path: "a.pdf".to_string(),
            size_bytes: 1,
            sha256: "a".to_string(),
            mime_type: "application/pdf".to_string(),
            document_key: "sha256:a:a.pdf".to_string(),
        };
        let file_b = CorpusFile {
            relative_path: "b.pdf".to_string(),
            original_filename: "b.pdf".to_string(),
            ..file_a.clone()
        };
        assert_eq!(
            corpus_fingerprint(&[file_a.clone(), file_b.clone()]),
            corpus_fingerprint(&[file_b, file_a])
        );
    }
}
