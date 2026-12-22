//! Generic multi-source import platform.
//!
//! Uploads are stored content-addressed and encrypted, parsed by a source
//! adapter, staged for review, and committed transactionally. BX Wealth is the
//! first adapter; the same path serves Charles Schwab, TD Bank, W-2, and later
//! sources.

pub mod adapter;
pub mod adapters;
pub mod assignment;
pub mod canonical;
pub mod commit;
pub mod detect;
pub mod error;
pub mod report;
pub mod review;
pub mod session;
pub mod storage;

pub use adapter::{AdapterDescriptor, AdapterFile, AdapterRegistry, Detection, ImportAdapter};
pub use canonical::{CanonicalRecord, CommitReport, ImportIssue, MappingSuggestion};
pub use error::{ImportError, ImportResult};
pub use session::{
    ImportDocument, ImportException, ImportFile, ImportRecord, ImportSession, create_session,
    create_session_with_destination, get_session, list_documents, list_exceptions, list_files,
    list_records, list_sessions, process_session, scan_watched_folder, set_session_destination,
};
pub use storage::{StorageConfig, StoredUpload, delete_upload, read_upload, store_upload};
