//! Federal tax rule selection and bracket helpers.

use rust_decimal::Decimal;

use crate::tax::error::{TaxError, TaxResult};
use crate::tax::rules::parameters::federal::{self, FederalParams};
use crate::tax::rules::{dec_from_i64, rate_from_bp};

/// Return the federal parameter set for a tax year.
pub fn params(year: i32) -> TaxResult<FederalParams> {
    federal::for_year(year)
}

/// Standard deduction for a filing status and year.
pub fn standard_deduction(year: i32, filing_status: &str) -> TaxResult<Decimal> {
    let p = params(year)?;
    let value = match filing_status {
        "mfj" | "qss" => p.standard_mfj,
        "single" | "mfs" => p.standard_single,
        "hoh" => p.standard_hoh,
        other => {
            return Err(TaxError::Validation(format!(
                "unsupported filing status: {other}"
            )));
        }
    };
    Ok(dec_from_i64(value))
}

/// Progressive ordinary tax for taxable income.
pub fn tentative_tax(
    year: i32,
    filing_status: &str,
    taxable_income: Decimal,
) -> TaxResult<Decimal> {
    if taxable_income <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    let p = params(year)?;
    let brackets = if matches!(filing_status, "mfj" | "qss") {
        p.brackets_mfj
    } else {
        p.brackets_single
    };
    let mut tax = Decimal::ZERO;
    let mut lower = Decimal::ZERO;
    for (upper_dollars, rate_bp) in brackets {
        let upper = dec_from_i64(*upper_dollars);
        if taxable_income <= lower {
            break;
        }
        let slice_top = taxable_income.min(upper);
        let slice = slice_top - lower;
        tax += slice * rate_from_bp(*rate_bp);
        lower = upper;
    }
    Ok(tax.round_dp(2))
}

/// Tax on qualified dividends and net long-term gains stacked above ordinary income.
pub fn preferential_tax(
    year: i32,
    filing_status: &str,
    ordinary_taxable: Decimal,
    preferential_income: Decimal,
) -> TaxResult<Decimal> {
    if preferential_income <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    let p = params(year)?;
    let (zero_top, fifteen_top) = if matches!(filing_status, "mfj" | "qss") {
        (dec_from_i64(p.ltcg_zero_mfj), dec_from_i64(p.ltcg_15_mfj))
    } else {
        (
            dec_from_i64(p.ltcg_zero_single),
            dec_from_i64(p.ltcg_15_single),
        )
    };
    let ordinary = ordinary_taxable.max(Decimal::ZERO);
    let zero_amount = preferential_income.min((zero_top - ordinary).max(Decimal::ZERO));
    let remaining = preferential_income - zero_amount;
    let fifteen_amount = remaining.min((fifteen_top - ordinary - zero_amount).max(Decimal::ZERO));
    let twenty_amount = remaining - fifteen_amount;
    Ok((fifteen_amount * Decimal::new(15, 2) + twenty_amount * Decimal::new(20, 2)).round_dp(2))
}

/// Version string for the federal pack.
pub fn version(year: i32) -> TaxResult<String> {
    let _ = params(year)?;
    if year > 2026 {
        Ok(format!("us-federal-{year}.0-provisional"))
    } else {
        Ok(params(year)?.version.to_string())
    }
}

/// Whether the federal pack is provisional.
pub fn provisional(year: i32) -> TaxResult<bool> {
    Ok(params(year)?.provisional)
}

/// Threshold for Additional Medicare Tax.
pub fn medicare_threshold(year: i32, filing_status: &str) -> TaxResult<Decimal> {
    let p = params(year)?;
    let value = if matches!(filing_status, "mfj" | "qss") {
        p.medicare_threshold_mfj
    } else {
        p.medicare_threshold_single
    };
    Ok(dec_from_i64(value))
}

/// Threshold for Net Investment Income Tax.
pub fn niit_threshold(year: i32, filing_status: &str) -> TaxResult<Decimal> {
    let p = params(year)?;
    let value = if matches!(filing_status, "mfj" | "qss") {
        p.niit_threshold_mfj
    } else {
        p.niit_threshold_single
    };
    Ok(dec_from_i64(value))
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn standard_deduction_covers_all_statuses_and_rejects_unknown() {
        let p = params(2025).expect("params");
        assert_eq!(
            standard_deduction(2025, "qss").expect("qss"),
            dec_from_i64(p.standard_mfj)
        );
        assert_eq!(
            standard_deduction(2025, "single").expect("single"),
            dec_from_i64(p.standard_single)
        );
        assert_eq!(
            standard_deduction(2025, "hoh").expect("hoh"),
            dec_from_i64(p.standard_hoh)
        );
        assert!(matches!(
            standard_deduction(2025, "other"),
            Err(TaxError::Validation(_))
        ));
        let tax = tentative_tax(2025, "single", Decimal::from(1_000_000)).expect("tax");
        assert!(tax > Decimal::ZERO);
        assert_eq!(
            tentative_tax(2025, "mfj", Decimal::ZERO).expect("zero"),
            Decimal::ZERO
        );
        assert_eq!(
            medicare_threshold(2025, "single").expect("medicare"),
            dec_from_i64(p.medicare_threshold_single)
        );
        assert_eq!(
            niit_threshold(2025, "qss").expect("niit"),
            dec_from_i64(p.niit_threshold_mfj)
        );
    }
}
