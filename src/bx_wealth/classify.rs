//! Document-family classification and date/fund resolution.

use chrono::NaiveDate;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::bx_wealth::corpus::CorpusFile;
use crate::bx_wealth::fund_catalog::resolve_fund_in_text;

/// The 16 recognized corpus families plus the review bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentFamily {
    ScheduleK1,
    FundDistribution,
    FundFinancialStatements,
    CapitalCall,
    BxDistributionsAccountSummary,
    YtdDistribution,
    BxEquityStatement,
    CapitalCallScheduleA,
    InvestorStatement,
    CarriedInterestTaxEstimate,
    CompositeWithholding,
    K1Summary,
    PtetSummary,
    SideBySideElection,
    GpElectionCommunication,
    TaxResidencyNotice,
    Unclassified,
}

impl DocumentFamily {
    /// Stable wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ScheduleK1 => "schedule_k1",
            Self::FundDistribution => "fund_distribution",
            Self::FundFinancialStatements => "fund_financial_statements",
            Self::CapitalCall => "capital_call",
            Self::BxDistributionsAccountSummary => "bx_distributions_account_summary",
            Self::YtdDistribution => "ytd_distribution",
            Self::BxEquityStatement => "bx_equity_statement",
            Self::CapitalCallScheduleA => "capital_call_schedule_a",
            Self::InvestorStatement => "investor_statement",
            Self::CarriedInterestTaxEstimate => "carried_interest_tax_estimate",
            Self::CompositeWithholding => "composite_withholding",
            Self::K1Summary => "k1_summary",
            Self::PtetSummary => "ptet_summary",
            Self::SideBySideElection => "side_by_side_election",
            Self::GpElectionCommunication => "gp_election_communication",
            Self::TaxResidencyNotice => "tax_residency_notice",
            Self::Unclassified => "unclassified",
        }
    }

    /// Whether the family is a tax document.
    pub fn is_tax(self) -> bool {
        matches!(
            self,
            Self::ScheduleK1
                | Self::K1Summary
                | Self::PtetSummary
                | Self::CompositeWithholding
                | Self::CarriedInterestTaxEstimate
        )
    }

    /// Whether the family is fund-specific.
    pub fn is_fund_specific(self) -> bool {
        matches!(
            self,
            Self::FundDistribution
                | Self::FundFinancialStatements
                | Self::CapitalCall
                | Self::CapitalCallScheduleA
                | Self::InvestorStatement
        )
    }
}

/// One classification result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Classification {
    /// Recognized family.
    pub family: DocumentFamily,
    /// Canonical fund short code, when resolved.
    pub fund_code: Option<String>,
    /// Document date resolved from the filename.
    pub document_date: Option<NaiveDate>,
    /// Tax year resolved from the filename.
    pub tax_year: Option<i32>,
    /// Tax jurisdiction (`federal` or `state`), when applicable.
    pub jurisdiction: Option<String>,
    /// Why a document is unclassified or partial.
    pub reason: Option<String>,
}

impl Classification {
    /// True when the document can be placed without review.
    pub fn is_complete(&self) -> bool {
        self.family != DocumentFamily::Unclassified && self.reason.is_none()
    }
}

/// Classify one corpus file from its original filename.
pub fn classify_file(file: &CorpusFile) -> Classification {
    classify_filename(&file.original_filename)
}

/// Classify a filename.
pub fn classify_filename(filename: &str) -> Classification {
    let lower = filename.to_lowercase();
    let family = detect_family(&lower);
    let fund_code = resolve_fund_in_text(filename).map(|fund| fund.short_code.to_string());
    let document_date = parse_filename_date(filename);
    let tax_year = if family.is_tax() {
        parse_tax_year(filename).or_else(|| {
            document_date.map(|date| {
                use chrono::Datelike as _;
                date.year()
            })
        })
    } else {
        None
    };
    let jurisdiction = if family.is_tax() {
        Some(parse_jurisdiction(filename))
    } else {
        None
    };
    let reason = if family == DocumentFamily::Unclassified {
        Some("document family could not be recognized".to_string())
    } else if requires_single_fund(family) && fund_code.is_none() {
        Some("fund reference could not be resolved".to_string())
    } else {
        None
    };
    Classification {
        family,
        fund_code,
        document_date,
        tax_year,
        jurisdiction,
        reason,
    }
}

/// Families whose source document names exactly one fund in its filename.
/// Families whose source document names exactly one fund.
pub fn requires_single_fund(family: DocumentFamily) -> bool {
    matches!(
        family,
        DocumentFamily::FundDistribution | DocumentFamily::FundFinancialStatements
    )
}

fn detect_family(lower: &str) -> DocumentFamily {
    // More specific families must be checked before their generic relatives.
    if lower.contains("k-1 summary") || lower.contains("k1 summary") {
        return DocumentFamily::K1Summary;
    }
    if lower.contains("schedule k-1") || lower.contains("schedule_k-1") {
        return DocumentFamily::ScheduleK1;
    }
    if lower.contains("ptet") {
        return DocumentFamily::PtetSummary;
    }
    if lower.contains("composite") || lower.contains("withholding") {
        return DocumentFamily::CompositeWithholding;
    }
    if lower.contains("carried interest") {
        return DocumentFamily::CarriedInterestTaxEstimate;
    }
    if lower.contains("ytd distribution") {
        return DocumentFamily::YtdDistribution;
    }
    if lower.contains("distributions account summary") {
        return DocumentFamily::BxDistributionsAccountSummary;
    }
    if lower.contains("equity statement") {
        return DocumentFamily::BxEquityStatement;
    }
    if (lower.contains("capital call") || lower.contains("capital call"))
        && (lower.contains("schedule a") || lower.contains("schedule_a"))
    {
        return DocumentFamily::CapitalCallScheduleA;
    }
    if lower.contains("capital call") {
        return DocumentFamily::CapitalCall;
    }
    if lower.contains("investor statement") {
        return DocumentFamily::InvestorStatement;
    }
    if lower.contains("combined fs")
        || lower.contains("financial statements")
        || lower.contains("auditors report")
    {
        return DocumentFamily::FundFinancialStatements;
    }
    if lower.contains("side-by-side") || lower.contains("scaleback") {
        return DocumentFamily::SideBySideElection;
    }
    if lower.contains("gp election") {
        return DocumentFamily::GpElectionCommunication;
    }
    if lower.contains("tax residency") {
        return DocumentFamily::TaxResidencyNotice;
    }
    if lower.contains("distribution") {
        return DocumentFamily::FundDistribution;
    }
    DocumentFamily::Unclassified
}

/// Parse a date from the leading filename patterns used by the corpus.
pub fn parse_filename_date(filename: &str) -> Option<NaiveDate> {
    // ISO dates come first so a canonical `YYYY-MM-DD` name is not mistaken
    // for the loose `M-D-YY` form (which would read `26-02-25` as month 26).
    let date = Regex::new(
        r"(?:(?P<y4>\d{4})-(?P<m4>\d{1,2})-(?P<d4>\d{1,2}))|(?:(?P<m>\d{1,2})[-_](?P<d>\d{1,2})[-_](?P<y>\d{2,4}))",
    )
    .ok()?;
    for captures in date.captures_iter(filename) {
        let (year, month, day) = if let Some(year) = captures.name("y4") {
            (
                year.as_str().parse::<i32>().ok()?,
                captures.name("m4")?.as_str().parse::<u32>().ok()?,
                captures.name("d4")?.as_str().parse::<u32>().ok()?,
            )
        } else {
            let month = captures.name("m")?.as_str().parse::<u32>().ok()?;
            let day = captures.name("d")?.as_str().parse::<u32>().ok()?;
            let raw_year = captures.name("y")?.as_str().parse::<i32>().ok()?;
            let year = if raw_year < 100 {
                2000 + raw_year
            } else {
                raw_year
            };
            (year, month, day)
        };
        if let Some(date) = NaiveDate::from_ymd_opt(year, month, day) {
            return Some(date);
        }
    }
    None
}

/// Parse a federal/state jurisdiction from a tax filename.
pub fn parse_jurisdiction(filename: &str) -> String {
    let lower = filename.to_lowercase();
    if lower.contains("state") {
        "state".to_string()
    } else if lower.contains("federal") || lower.contains("final") {
        "federal".to_string()
    } else {
        "unknown".to_string()
    }
}

/// Parse a four-digit tax year from the filename.
pub fn parse_tax_year(filename: &str) -> Option<i32> {
    let year = Regex::new(r"(20\d{2})").ok()?;
    year.find_iter(filename)
        .find_map(|matched| matched.as_str().parse::<i32>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_the_main_families() {
        assert_eq!(
            classify_filename("2025_Schedule K-1_BCP VIII_Federal.pdf").family,
            DocumentFamily::ScheduleK1
        );
        assert_eq!(
            classify_filename("2023 K-1 Summary_Round1_M21944143.xlsx").family,
            DocumentFamily::K1Summary
        );
        assert_eq!(
            classify_filename("2023 K1 Summary Round 2.xlsx").family,
            DocumentFamily::K1Summary
        );
        assert_eq!(
            classify_filename("02-12-26 - Capital Call Due Feb 23, 2026_M21944143.pdf").family,
            DocumentFamily::CapitalCall
        );
        assert_eq!(
            classify_filename("02-25-26 BREP X - Distribution_M21944143.pdf").family,
            DocumentFamily::FundDistribution
        );
        assert_eq!(
            classify_filename("Investor Statement Summary as of 09-30-26_M21944143.pdf").family,
            DocumentFamily::InvestorStatement
        );
    }

    #[test]
    fn parses_dates_from_inconsistent_filenames() {
        assert_eq!(
            parse_filename_date("2-18-25 - BX Distributions Account Summary.pdf").unwrap(),
            NaiveDate::from_ymd_opt(2025, 2, 18).unwrap()
        );
        assert_eq!(
            parse_filename_date("10-8-2026 BCP Asia II.pdf").unwrap(),
            NaiveDate::from_ymd_opt(2026, 10, 8).unwrap()
        );
        assert_eq!(
            parse_filename_date("2026-02-25 - BREP X - Distribution.pdf").unwrap(),
            NaiveDate::from_ymd_opt(2026, 2, 25).unwrap()
        );
    }

    #[test]
    fn resolves_fund_and_tax_year() {
        let classification = classify_filename(
            "2025_Schedule K-1_Blackstone Family Investment Partnership IX - ESC LP.pdf",
        );
        assert_eq!(classification.fund_code.as_deref(), Some("BCP IX"));
        assert_eq!(classification.tax_year, Some(2025));
    }

    #[test]
    fn unknown_documents_are_surfaced() {
        let classification = classify_filename("random notes.pdf");
        assert_eq!(classification.family, DocumentFamily::Unclassified);
        assert!(classification.reason.is_some());
    }
}
