//! New York State tax rule selection and bracket helpers.

use rust_decimal::Decimal;

use crate::tax::error::{TaxError, TaxResult};
use crate::tax::rules::parameters::new_york::{self, NewYorkParams};
use crate::tax::rules::{dec_from_i64, rate_from_bp};

/// Return the New York parameter set for a tax year.
pub fn params(year: i32) -> TaxResult<NewYorkParams> {
    new_york::for_year(year)
}

/// New York standard deduction (including dependent exemptions in the caller).
pub fn standard_deduction(year: i32, filing_status: &str, dependents: i32) -> TaxResult<Decimal> {
    let p = params(year)?;
    let base = if matches!(filing_status, "mfj" | "qss") {
        p.standard_mfj
    } else {
        p.standard_single
    };
    let dep = i64::from(dependents.max(0)) * p.dependent_exemption;
    Ok(dec_from_i64(base + dep))
}

/// Progressive New York tax.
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

/// Version string for the New York pack.
pub fn version(year: i32) -> TaxResult<String> {
    let _ = params(year)?;
    if year > 2026 {
        Ok(format!("us-ny-{year}.0-provisional"))
    } else {
        Ok(params(year)?.version.to_string())
    }
}

/// Whether the New York pack is provisional.
pub fn provisional(year: i32) -> TaxResult<bool> {
    Ok(params(year)?.provisional)
}

/// Dependent care credit percentage (basis points) for New York.
pub fn child_care_credit_rate(year: i32) -> TaxResult<Decimal> {
    let p = params(year)?;
    if !(0..=100).contains(&p.child_care_credit_percent) {
        return Err(TaxError::Validation(
            "invalid New York child care rate".to_string(),
        ));
    }
    Ok(rate_from_bp(p.child_care_credit_percent))
}

/// Empire State child credit per qualifying child.
pub fn empire_state_child_credit(year: i32) -> TaxResult<Decimal> {
    Ok(dec_from_i64(params(year)?.empire_state_child_credit))
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn covers_deductions_high_income_and_child_credits() {
        let p = params(2025).expect("params");
        assert_eq!(
            standard_deduction(2025, "single", 2).expect("single"),
            dec_from_i64(p.standard_single + 2 * p.dependent_exemption)
        );
        assert_eq!(
            standard_deduction(2025, "mfj", -1).expect("mfj"),
            dec_from_i64(p.standard_mfj)
        );
        let high = tentative_tax(2025, "single", Decimal::from(2_000_000)).expect("high");
        assert!(high > Decimal::ZERO);
        assert_eq!(
            tentative_tax(2025, "mfj", Decimal::ZERO).expect("zero"),
            Decimal::ZERO
        );
        assert!(child_care_credit_rate(2025).expect("rate") > Decimal::ZERO);
        assert!(empire_state_child_credit(2025).expect("credit") > Decimal::ZERO);
    }
}
