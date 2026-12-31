//! Shared tax-domain models and serialization types.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

/// Filing status values used by federal and New York returns.
pub const FILING_STATUSES: &[&str] = &["single", "mfj", "mfs", "hoh", "qss"];

/// Document families supported by the tax archive classifier.
pub const DOCUMENT_FAMILIES: &[&str] = &[
    "filed_return",
    "form_schedule",
    "w2",
    "pay_slip",
    "1099_composite",
    "k1",
    "k1_summary",
    "ptet_summary",
    "form_1095c",
    "dependent_care",
    "form_529",
    "extension",
    "payment_confirmation",
    "correspondence",
    "out_of_scope",
    "other",
];

/// Extraction statuses.
pub const EXTRACTION_STATUSES: &[&str] = &[
    "pending",
    "ocr_pending",
    "ocr_extracted",
    "extracted",
    "needs_review",
    "manual_entry_required",
    "failed",
];

/// Mask all but the last four characters of an identifier.
///
/// The structured tax tables store only masked identifiers; full values remain
/// in the age-encrypted source documents.
pub fn mask_identifier(value: &str) -> String {
    let digits: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if digits.is_empty() {
        return "****".to_string();
    }
    if digits.len() <= 4 {
        return format!("****{digits}");
    }
    format!("****{}", &digits[digits.len() - 4..])
}

/// Last-four view of an identifier for responses.
pub fn last4(value: &str) -> String {
    let digits: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if digits.len() <= 4 {
        digits
    } else {
        digits[digits.len() - 4..].to_string()
    }
}

/// Tax filing household.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxHousehold {
    pub id: Uuid,
    pub owner_id: String,
    pub display_name: String,
    pub country_code: String,
    pub state_code: String,
    pub filing_status: String,
    pub taxpayer_profile: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Per-year filing profile.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxYearProfile {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub tax_year: i32,
    pub jurisdiction: String,
    pub filing_status: String,
    pub residency_status: String,
    pub address_state: Option<String>,
    pub address_postal: Option<String>,
    pub rule_version: String,
    pub extension_status: Option<String>,
    pub filed_date: Option<NaiveDate>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Background ingestion job.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxIngestJob {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Option<Uuid>,
    pub kind: String,
    pub status: String,
    pub params: serde_json::Value,
    pub counts: serde_json::Value,
    pub attempts: i32,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Classified source document.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxDocument {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub import_file_id: Uuid,
    pub content_sha256: String,
    pub tax_year: Option<i32>,
    pub jurisdiction: Option<String>,
    pub document_family: String,
    pub document_subtype: Option<String>,
    pub issuer_name: Option<String>,
    pub issuer_id_masked: Option<String>,
    pub original_filename: String,
    pub original_relative_path: Option<String>,
    pub page_count: Option<i32>,
    pub extraction_method: String,
    pub extraction_status: String,
    pub extraction_confidence: Option<Decimal>,
    pub ocr_metadata: serde_json::Value,
    pub supersedes_document_id: Option<Uuid>,
    pub version_label: Option<String>,
    pub is_out_of_scope: bool,
    pub pay_slip_member_key: Option<String>,
    pub pay_slip_member_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Field extracted from a source document with page/cell provenance.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxExtractedField {
    pub id: Uuid,
    pub owner_id: String,
    pub document_id: Uuid,
    pub field_key: String,
    pub field_label: String,
    pub occurrence: i32,
    pub extracted_value: String,
    pub amount: Option<Decimal>,
    pub value_date: Option<NaiveDate>,
    pub confirmed_value: Option<String>,
    pub confirmed_amount: Option<Decimal>,
    pub status: String,
    pub extraction_method: String,
    pub requires_confirmation: bool,
    pub confidence: Option<Decimal>,
    pub source_page: Option<i32>,
    pub source_cell: Option<String>,
    pub source_region: Option<serde_json::Value>,
    pub source_snippet: Option<String>,
    pub confirmed_by: Option<String>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// K-1 allocation line for one entity.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxK1Allocation {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub document_id: Uuid,
    pub tax_year: i32,
    pub entity_name: String,
    pub entity_ein_masked: Option<String>,
    pub fund_code: Option<String>,
    pub box_code: String,
    pub line_description: Option<String>,
    pub country_code: Option<String>,
    pub passive_classification: Option<String>,
    pub amount: Option<Decimal>,
    pub text_value: Option<String>,
    pub source_page: Option<i32>,
    pub source_cell: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Normalized income item for baseline/forecast calculations.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxIncomeItem {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub tax_year: i32,
    pub jurisdiction: String,
    pub category: String,
    pub subcategory: Option<String>,
    pub payer_or_entity: String,
    pub amount: Decimal,
    pub currency: String,
    pub occurrence: i32,
    pub source_document_id: Option<Uuid>,
    pub source_field_id: Option<Uuid>,
    pub source_kind: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Withholding, estimated, extension, or other payment.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxPayment {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub tax_year: i32,
    pub jurisdiction: String,
    pub payment_type: String,
    pub payer_or_source: String,
    pub amount: Decimal,
    pub paid_date: Option<NaiveDate>,
    pub quarter: Option<i16>,
    pub source_document_id: Option<Uuid>,
    pub source_field_id: Option<Uuid>,
    pub confirmation_reference: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Versioned return (filed baseline, draft, or approved).
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxReturnVersion {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub tax_year: i32,
    pub jurisdiction: String,
    pub version_number: i32,
    pub kind: String,
    pub status: String,
    pub parent_version_id: Option<Uuid>,
    pub source_document_id: Option<Uuid>,
    pub rule_version: String,
    pub rule_provisional: bool,
    pub key_totals: serde_json::Value,
    pub figures: serde_json::Value,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub approved_by: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
    pub locked_at: Option<DateTime<Utc>>,
    pub superseded_at: Option<DateTime<Utc>>,
}

/// Return form/schedule line with provenance.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxFormLine {
    pub id: Uuid,
    pub owner_id: String,
    pub return_version_id: Uuid,
    pub form_code: String,
    pub row_key: String,
    pub line_code: String,
    pub label: String,
    pub value_amount: Option<Decimal>,
    pub value_text: Option<String>,
    pub provenance_kind: String,
    pub provenance: serde_json::Value,
    pub validation_status: String,
    pub sort_order: i32,
    pub created_at: DateTime<Utc>,
}

/// Carryforward tax attribute balance.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxCarryforward {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub jurisdiction: String,
    pub carryforward_type: String,
    pub origin_tax_year: i32,
    pub source_return_version_id: Option<Uuid>,
    pub amount_generated: Decimal,
    pub amount_used: Decimal,
    pub amount_remaining: Decimal,
    pub expires_after_year: Option<i32>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Forecast scenario.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxForecastScenario {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub tax_year: i32,
    pub name: String,
    pub horizon_years: i32,
    pub base_return_version_id: Option<Uuid>,
    pub assumptions: serde_json::Value,
    pub status: String,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Immutable forecast run.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxForecastRun {
    pub id: Uuid,
    pub owner_id: String,
    pub scenario_id: Uuid,
    pub run_version: i32,
    pub horizon_start_year: i32,
    pub horizon_end_year: i32,
    pub rule_version: String,
    pub rule_provisional: bool,
    pub input_fingerprint: String,
    pub result: serde_json::Value,
    pub computed_at: DateTime<Utc>,
}

/// Review item or validation finding.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxReviewItem {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Uuid,
    pub tax_year: Option<i32>,
    pub jurisdiction: Option<String>,
    pub return_version_id: Option<Uuid>,
    pub forecast_scenario_id: Option<Uuid>,
    pub document_id: Option<Uuid>,
    pub code: String,
    pub severity: String,
    pub message: String,
    pub entity_ref: serde_json::Value,
    pub assigned_to: Option<String>,
    pub comments: serde_json::Value,
    pub status: String,
    pub resolution_note: Option<String>,
    pub resolved_by: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Rendered filing package metadata.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxFilingPackage {
    pub id: Uuid,
    pub owner_id: String,
    pub return_version_id: Uuid,
    pub format: String,
    pub content_sha256: String,
    pub manifest: serde_json::Value,
    pub status: String,
    pub generated_by: String,
    pub generated_at: DateTime<Utc>,
}

/// E-file handoff metadata.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxEfileHandoff {
    pub id: Uuid,
    pub owner_id: String,
    pub return_version_id: Uuid,
    pub jurisdiction: String,
    pub format: String,
    pub schema_version: String,
    pub rule_version: String,
    pub content_sha256: String,
    pub manifest: serde_json::Value,
    pub validation_status: String,
    pub validation_errors: serde_json::Value,
    pub generated_by: String,
    pub generated_at: DateTime<Utc>,
}

/// Append-only audit event.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct TaxAuditEvent {
    pub id: Uuid,
    pub owner_id: String,
    pub household_id: Option<Uuid>,
    pub actor_owner_id: String,
    pub event_type: String,
    pub entity_type: String,
    pub entity_id: Option<Uuid>,
    pub summary: String,
    pub metadata: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

/// One extracted scalar before persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedValue {
    /// Stable field key (e.g. `1040.line11_agi`).
    pub field_key: String,
    /// Human label.
    pub field_label: String,
    /// Normalized text value.
    pub value: String,
    /// Parsed decimal when monetary.
    pub amount: Option<Decimal>,
    /// Optional date value.
    pub value_date: Option<NaiveDate>,
    /// Occurrence index for repeated rows/entities.
    pub occurrence: i32,
    /// 1-based source page/sheet.
    pub source_page: Option<i32>,
    /// Spreadsheet cell/range.
    pub source_cell: Option<String>,
    /// OCR region bounding box, when applicable.
    pub source_region: Option<serde_json::Value>,
    /// Bounded source snippet.
    pub source_snippet: Option<String>,
    /// Extractor confidence (0..1).
    pub confidence: Option<Decimal>,
    /// `text`, `ocr`, or `manual`.
    pub extraction_method: String,
    /// OCR values must be explicitly confirmed by the owner.
    pub requires_confirmation: bool,
}

impl ExtractedValue {
    /// Build a text-extracted value.
    pub fn text(
        field_key: impl Into<String>,
        field_label: impl Into<String>,
        value: impl Into<String>,
        amount: Option<Decimal>,
        source_page: Option<i32>,
    ) -> Self {
        let value = value.into();
        let snippet = value.chars().take(160).collect::<String>();
        Self {
            field_key: field_key.into(),
            field_label: field_label.into(),
            value,
            amount,
            value_date: None,
            occurrence: 0,
            source_page,
            source_cell: None,
            source_region: None,
            source_snippet: Some(snippet),
            confidence: Some(Decimal::new(98, 2)),
            extraction_method: "text".to_string(),
            requires_confirmation: false,
        }
    }

    /// Build a date-extracted value stored in ISO form.
    pub fn date(
        field_key: impl Into<String>,
        field_label: impl Into<String>,
        value_date: NaiveDate,
        source_page: Option<i32>,
    ) -> Self {
        let value = value_date.format("%Y-%m-%d").to_string();
        let snippet = value.clone();
        Self {
            field_key: field_key.into(),
            field_label: field_label.into(),
            value,
            amount: None,
            value_date: Some(value_date),
            occurrence: 0,
            source_page,
            source_cell: None,
            source_region: None,
            source_snippet: Some(snippet),
            confidence: Some(Decimal::new(98, 2)),
            extraction_method: "text".to_string(),
            requires_confirmation: false,
        }
    }
}

/// Classification of one source document.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocumentClassification {
    pub tax_year: Option<i32>,
    pub jurisdiction: Option<String>,
    pub document_family: String,
    pub document_subtype: Option<String>,
    pub issuer_name: Option<String>,
    pub issuer_id_masked: Option<String>,
    pub is_out_of_scope: bool,
    pub extraction_method: String,
    pub extraction_status: String,
}

/// Deletion/truncation recipient marker for tax test cleanup.
pub fn masked_profile() -> serde_json::Value {
    serde_json::json!({
        "taxpayers": [
            {"role": "taxpayer", "name": "Lior Nevo", "ssn_last4": "9259"},
            {"role": "spouse", "name": "Sarit Nevo", "ssn_last4": "3432"}
        ],
        "dependents": [
            {"name": "Lian Nevo", "relationship": "daughter", "ssn_last4": "1026"},
            {"name": "Orian Nevo", "relationship": "daughter", "ssn_last4": "0347"}
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_identifiers() {
        assert_eq!(mask_identifier("670-84-9259"), "****9259");
        assert_eq!(mask_identifier("12-3456789"), "****6789");
        assert_eq!(mask_identifier("abc"), "****abc");
        assert_eq!(last4("111-49-3432"), "3432");
    }

    #[test]
    fn extracted_value_text_marks_confidence() {
        let value = ExtractedValue::text(
            "1040.line11_agi",
            "Adjusted gross income",
            "593423.00",
            Some(Decimal::new(59342300, 2)),
            Some(7),
        );
        assert_eq!(value.extraction_method, "text");
        assert!(!value.requires_confirmation);
        assert_eq!(value.source_page, Some(7));
    }

    #[test]
    fn profile_contains_only_masked_identifiers() {
        let profile = masked_profile();
        assert_eq!(profile["taxpayers"][0]["ssn_last4"], "9259");
        assert!(!profile.to_string().contains("670-84-9259"));
    }

    #[test]
    fn masking_handles_empty_short_and_long_identifiers() {
        assert_eq!(mask_identifier("---"), "****");
        assert_eq!(mask_identifier("12-3"), "****123");
        assert_eq!(mask_identifier("12-3456789"), "****6789");
        assert_eq!(last4(""), "");
        assert_eq!(last4("12-34"), "1234");
        assert_eq!(last4("12-3456789"), "6789");
    }
}
