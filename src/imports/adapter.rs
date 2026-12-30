//! Import-adapter contract and registry.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::imports::canonical::{CanonicalRecord, ImportIssue, MappingSuggestion};
use crate::imports::error::{ImportError, ImportResult};

/// Adapter capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterCapabilities {
    /// Adapter can produce the one-time bootstrap package.
    pub bootstrap: bool,
    /// Adapter can accept ongoing runtime imports.
    pub runtime: bool,
}

/// Adapter identity and capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterDescriptor {
    /// Stable id.
    pub id: String,
    /// Display name.
    pub display_name: String,
    /// Adapter version.
    pub version: String,
    /// Supported MIME types.
    pub supported_formats: Vec<String>,
    /// Capability flags.
    pub capabilities: AdapterCapabilities,
}

impl AdapterDescriptor {
    /// Build a descriptor.
    pub fn new(
        id: &str,
        display_name: &str,
        version: &str,
        supported_formats: &[&str],
        bootstrap: bool,
        runtime: bool,
    ) -> Self {
        Self {
            id: id.to_string(),
            display_name: display_name.to_string(),
            version: version.to_string(),
            supported_formats: supported_formats
                .iter()
                .map(|value| value.to_string())
                .collect(),
            capabilities: AdapterCapabilities { bootstrap, runtime },
        }
    }
}

/// One file presented to an adapter.
#[derive(Debug, Clone)]
pub struct AdapterFile {
    /// Original filename.
    pub filename: String,
    /// Validated MIME type.
    pub mime_type: String,
    /// Plaintext bytes.
    pub bytes: Vec<u8>,
    /// Extracted text, when extraction succeeded.
    pub text: Option<String>,
}

/// Adapter detection result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detection {
    /// Adapter id.
    pub adapter_id: String,
    /// Confidence 0-100.
    pub confidence: u8,
    /// Why it matched.
    pub reason: String,
}

/// Parsed document metadata and records.
#[derive(Debug, Clone, Default)]
pub struct ParsedBatch {
    /// Document family.
    pub document_family: String,
    /// Document date.
    pub document_date: Option<chrono::NaiveDate>,
    /// Period start.
    pub period_start: Option<chrono::NaiveDate>,
    /// Period end.
    pub period_end: Option<chrono::NaiveDate>,
    /// Tax year.
    pub tax_year: Option<i32>,
    /// Fund code.
    pub fund_code: Option<String>,
    /// Jurisdiction.
    pub jurisdiction: Option<String>,
    /// Page count.
    pub page_count: Option<i32>,
    /// Canonical records.
    pub records: Vec<CanonicalRecord>,
    /// Issues discovered during parsing.
    pub issues: Vec<ImportIssue>,
}

/// Source-specific parser contract.
pub trait ImportAdapter: Send + Sync {
    /// Descriptor.
    fn descriptor(&self) -> &AdapterDescriptor;
    /// Detect whether this adapter supports the file.
    fn detect(&self, file: &AdapterFile) -> Vec<Detection>;
    /// Parse the file into canonical records.
    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch>;
    /// Suggest source-to-domain mappings.
    fn suggest_mappings(&self, _batch: &ParsedBatch) -> Vec<MappingSuggestion> {
        Vec::new()
    }
}

/// Persist one adapter descriptor so sessions can reference it.
pub async fn register_descriptor(
    pool: &PgPool,
    descriptor: &AdapterDescriptor,
) -> ImportResult<()> {
    sqlx::query(
        r#"INSERT INTO import_adapters
              (id, display_name, version, supported_formats, capabilities)
           VALUES ($1, $2, $3, $4, $5)
           ON CONFLICT (id) DO UPDATE SET
               display_name = EXCLUDED.display_name,
               version = EXCLUDED.version,
               supported_formats = EXCLUDED.supported_formats,
               capabilities = EXCLUDED.capabilities,
               status = 'active'"#,
    )
    .bind(&descriptor.id)
    .bind(&descriptor.display_name)
    .bind(&descriptor.version)
    .bind(serde_json::to_value(&descriptor.supported_formats)?)
    .bind(serde_json::to_value(descriptor.capabilities)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// Registered adapters.
#[derive(Clone, Default)]
pub struct AdapterRegistry {
    adapters: Vec<Arc<dyn ImportAdapter>>,
}

impl AdapterRegistry {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry with the built-in adapters.
    pub fn built_in() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(
            crate::imports::adapters::bx_wealth::BxWealthAdapter,
        ));
        registry.register(Arc::new(
            crate::imports::adapters::bx_wealth_tax::BxWealthTaxAdapter,
        ));
        registry.register(Arc::new(
            crate::imports::adapters::investment_breakdown::InvestmentBreakdownAdapter,
        ));
        registry.register(Arc::new(crate::imports::adapters::schwab::SchwabAdapter));
        registry.register(Arc::new(
            crate::imports::adapters::tax_archive::TaxArchiveAdapter,
        ));
        registry.register(Arc::new(crate::imports::adapters::td_bank::TdBankAdapter));
        registry.register(Arc::new(crate::imports::adapters::w2::W2Adapter));
        registry
    }

    /// Register one adapter.
    pub fn register(&mut self, adapter: Arc<dyn ImportAdapter>) {
        self.adapters.push(adapter);
    }

    /// All registered descriptors.
    pub fn descriptors(&self) -> Vec<AdapterDescriptor> {
        self.adapters
            .iter()
            .map(|adapter| adapter.descriptor().clone())
            .collect()
    }

    /// Find an adapter by id.
    pub fn get(&self, id: &str) -> Option<Arc<dyn ImportAdapter>> {
        self.adapters
            .iter()
            .find(|adapter| adapter.descriptor().id == id)
            .cloned()
    }

    /// Detect the best adapter for a file.
    pub fn detect(&self, file: &AdapterFile) -> Option<(Arc<dyn ImportAdapter>, Detection)> {
        self.adapters
            .iter()
            .flat_map(|adapter| {
                adapter
                    .detect(file)
                    .into_iter()
                    .map(move |detection| (adapter.clone(), detection))
            })
            .max_by_key(|(_, detection)| detection.confidence)
    }

    /// Resolve an adapter or return an unsupported error.
    pub fn require(&self, id: &str) -> ImportResult<Arc<dyn ImportAdapter>> {
        self.get(id)
            .ok_or_else(|| ImportError::Unsupported(format!("unknown import adapter {id}")))
    }
}
