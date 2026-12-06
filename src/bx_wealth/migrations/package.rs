//! Migration package manifest, encryption, hashing, and file helpers.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use age::secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bx_wealth::error::BxWealthError;

/// Encryption metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptionInfo {
    /// Format name.
    pub format: String,
    /// Public recipient key.
    pub recipient: String,
}

/// One encrypted or plaintext package file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Order in the package.
    pub ordinal: i32,
    /// `schema` or `seed`.
    pub kind: String,
    /// Relative path.
    pub path: String,
    /// Plaintext hash.
    pub plaintext_sha256: String,
    /// Ciphertext hash, when encrypted.
    pub ciphertext_sha256: Option<String>,
    /// Plaintext size.
    pub size_bytes: u64,
}

/// One embedded document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentEntry {
    /// Stable document key.
    pub document_key: String,
    /// Content hash.
    pub sha256: String,
    /// Content size.
    pub size_bytes: u64,
    /// MIME type.
    pub mime_type: String,
    /// Content chunk files.
    pub chunks: Vec<ManifestFile>,
}

/// Package manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Manifest format version.
    pub format_version: u32,
    /// Package version.
    pub package_version: String,
    /// Approved dataset id.
    pub dataset_id: uuid::Uuid,
    /// Approved dataset version.
    pub dataset_version: i32,
    /// Corpus fingerprint.
    pub corpus_fingerprint: String,
    /// Approved at.
    pub approved_at: chrono::DateTime<chrono::Utc>,
    /// Approved by.
    pub approved_by: String,
    /// Bootstrap adapter version that produced the package.
    #[serde(default = "default_bootstrap_adapter_version")]
    pub bootstrap_adapter_version: String,
    /// Schema version.
    pub schema_version: String,
    /// Owner sentinel.
    pub owner_sentinel: String,
    /// Encryption metadata.
    pub encryption: EncryptionInfo,
    /// Counts.
    pub counts: serde_json::Value,
    /// Totals.
    pub totals: serde_json::Value,
    /// Ordered seed files.
    pub files: Vec<ManifestFile>,
    /// Embedded documents.
    pub documents: Vec<DocumentEntry>,
}

fn default_bootstrap_adapter_version() -> String {
    "1.0.0".to_string()
}

impl Manifest {
    /// Write the manifest as JSON.
    pub fn write_json(&self, path: &Path) -> Result<(), BxWealthError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_vec_pretty(self)?)?;
        private_file(path)?;
        Ok(())
    }

    /// Read a manifest.
    pub fn read_json(path: &Path) -> Result<Self, BxWealthError> {
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }
}

/// SHA-256 hex of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// SHA-256 hex of a file, streaming.
pub fn sha256_file(path: &Path) -> Result<String, BxWealthError> {
    let mut file = fs::File::open(path)?;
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

/// Generate an age identity and return `(secret, recipient)`.
#[allow(deprecated)]
pub fn keygen() -> (String, String) {
    let identity = age::x25519::Identity::generate();
    (
        identity.to_string().expose_secret().to_string(),
        identity.to_public().to_string(),
    )
}

/// Encrypt plaintext to an age recipient.
#[allow(deprecated)]
pub fn encrypt(plaintext: &[u8], recipient: &str) -> Result<Vec<u8>, BxWealthError> {
    let recipient: age::x25519::Recipient = recipient.trim().parse().map_err(|error| {
        BxWealthError::PackageInvalid(format!("invalid age recipient: {error}"))
    })?;
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|error| BxWealthError::PackageInvalid(error.to_string()))?;
    let mut output = Vec::new();
    let mut writer = encryptor
        .wrap_output(&mut output)
        .map_err(|error| BxWealthError::PackageInvalid(error.to_string()))?;
    writer.write_all(plaintext)?;
    writer
        .finish()
        .map_err(|error| BxWealthError::PackageInvalid(error.to_string()))?;
    Ok(output)
}

/// Decrypt an age file with an identity string.
#[allow(deprecated)]
pub fn decrypt(ciphertext: &[u8], identity: &str) -> Result<Vec<u8>, BxWealthError> {
    let identity: age::x25519::Identity = identity.trim().parse().map_err(|error| {
        BxWealthError::DecryptionFailed(format!("invalid age identity: {error}"))
    })?;
    let decryptor = age::Decryptor::new(ciphertext)
        .map_err(|error| BxWealthError::DecryptionFailed(error.to_string()))?;
    let mut reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|error| BxWealthError::DecryptionFailed(error.to_string()))?;
    let mut plaintext = Vec::new();
    reader.read_to_end(&mut plaintext)?;
    Ok(plaintext)
}

/// Read a secret identity file.
pub fn read_identity(path: &Path) -> Result<String, BxWealthError> {
    Ok(fs::read_to_string(path)?.trim().to_string())
}

/// Create a private directory (0700 on Unix).
pub fn create_private_dir(path: &Path) -> Result<(), BxWealthError> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Restrict a file to the current user (0600 on Unix).
pub fn private_file(path: &Path) -> Result<(), BxWealthError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Write an encrypted file and return its manifest entry.
pub fn write_encrypted(
    path: &Path,
    ordinal: i32,
    kind: &str,
    plaintext: &[u8],
    recipient: &str,
) -> Result<ManifestFile, BxWealthError> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let ciphertext = encrypt(plaintext, recipient)?;
    fs::write(path, &ciphertext)?;
    private_file(path)?;
    Ok(ManifestFile {
        ordinal,
        kind: kind.to_string(),
        path: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        plaintext_sha256: sha256_hex(plaintext),
        ciphertext_sha256: Some(sha256_hex(&ciphertext)),
        size_bytes: plaintext.len() as u64,
    })
}

/// Read an encrypted file and verify both hashes.
pub fn read_encrypted(
    path: &Path,
    expected_plaintext: &str,
    expected_ciphertext: Option<&str>,
    identity: &str,
) -> Result<Vec<u8>, BxWealthError> {
    let ciphertext = fs::read(path)?;
    if let Some(expected) = expected_ciphertext
        && sha256_hex(&ciphertext) != expected
    {
        return Err(BxWealthError::ChecksumMismatch {
            subject: path.display().to_string(),
            expected: expected.to_string(),
            actual: sha256_hex(&ciphertext),
        });
    }
    let plaintext = decrypt(&ciphertext, identity)?;
    let actual = sha256_hex(&plaintext);
    if actual != expected_plaintext {
        return Err(BxWealthError::ChecksumMismatch {
            subject: path.display().to_string(),
            expected: expected_plaintext.to_string(),
            actual,
        });
    }
    Ok(plaintext)
}

/// Resolve a manifest-relative path under a package directory.
pub fn package_path(root: &Path, relative: &str) -> PathBuf {
    root.join(relative)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_round_trip() {
        let (identity, recipient) = keygen();
        let ciphertext = encrypt(b"secret", &recipient).unwrap();
        let plaintext = decrypt(&ciphertext, &identity).unwrap();
        assert_eq!(plaintext, b"secret");
    }

    #[test]
    fn hashes_are_stable() {
        assert_eq!(sha256_hex(b"a"), sha256_hex(b"a"));
    }
}
