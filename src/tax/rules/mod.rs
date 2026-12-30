//! Versioned tax rule packs for federal and New York returns.

pub mod federal;
pub mod new_york;
pub mod parameters;

use rust_decimal::Decimal;

use crate::tax::error::TaxResult;

/// Convert whole dollars to a decimal amount.
pub fn dec_from_i64(value: i64) -> Decimal {
    Decimal::from(value)
}

/// Convert basis points (1000 = 10%) to a decimal rate.
pub fn rate_from_bp(basis_points: i64) -> Decimal {
    Decimal::new(basis_points, 4)
}

/// Combined rule metadata for a year and jurisdiction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleVersion {
    /// Jurisdiction (`federal` or `NY`).
    pub jurisdiction: String,
    /// Rule version string.
    pub version: String,
    /// Whether parameters are provisional for a future year.
    pub provisional: bool,
}

/// Resolve the rule version for one jurisdiction/year.
pub fn rule_version(year: i32, jurisdiction: &str) -> TaxResult<RuleVersion> {
    if jurisdiction.eq_ignore_ascii_case("federal") {
        Ok(RuleVersion {
            jurisdiction: "federal".to_string(),
            version: federal::version(year)?,
            provisional: federal::provisional(year)?,
        })
    } else if jurisdiction.eq_ignore_ascii_case("NY") {
        Ok(RuleVersion {
            jurisdiction: "NY".to_string(),
            version: new_york::version(year)?,
            provisional: new_york::provisional(year)?,
        })
    } else {
        Err(crate::tax::error::TaxError::Validation(format!(
            "unsupported tax jurisdiction: {jurisdiction}"
        )))
    }
}

/// True when the given year has a provisional rule pack.
pub fn is_provisional(year: i32, jurisdiction: &str) -> TaxResult<bool> {
    Ok(rule_version(year, jurisdiction)?.provisional)
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::tax::error::TaxError;

    #[test]
    fn resolves_versions_for_all_years_and_rejects_unknown_jurisdiction() {
        for year in 2021..=2031 {
            let federal = rule_version(year, "federal").expect("federal");
            assert_eq!(federal.jurisdiction, "federal");
            assert_eq!(federal.provisional, year >= 2026);
            let ny = rule_version(year, "ny").expect("ny");
            assert_eq!(ny.jurisdiction, "NY");
            assert_eq!(ny.provisional, year >= 2026);
            assert_eq!(
                is_provisional(year, "FEDERAL").expect("provisional"),
                year >= 2026
            );
        }
        assert_eq!(
            rule_version(2026, "federal").expect("fed").version,
            "us-federal-2026.0-provisional"
        );
        assert_eq!(
            rule_version(2026, "NY").expect("ny").version,
            "us-ny-2026.0-provisional"
        );
        assert!(matches!(
            rule_version(2026, "CA"),
            Err(TaxError::Validation(_))
        ));
    }
}
