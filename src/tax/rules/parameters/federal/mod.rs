//! Federal per-year tax rule parameters (2021-2026).

#[derive(Clone, Copy)]
pub struct FederalParams {
    pub year: i32,
    pub version: &'static str,
    pub provisional: bool,
    pub standard_mfj: i64,
    pub standard_single: i64,
    pub standard_hoh: i64,
    pub brackets_mfj: &'static [(i64, i64)],
    pub brackets_single: &'static [(i64, i64)],
    pub niit_threshold_mfj: i64,
    pub niit_threshold_single: i64,
    pub medicare_threshold_mfj: i64,
    pub medicare_threshold_single: i64,
    pub child_credit_per_child: i64,
    pub dependent_care_limit_mfj: i64,
    pub salt_cap: i64,
    pub ltcg_zero_mfj: i64,
    pub ltcg_15_mfj: i64,
    pub ltcg_zero_single: i64,
    pub ltcg_15_single: i64,
}

pub mod y2021;
pub mod y2022;
pub mod y2023;
pub mod y2024;
pub mod y2025;
pub mod y2026;

use crate::tax::error::TaxError;

/// Select a federal parameter set by tax year.
pub fn for_year(year: i32) -> Result<FederalParams, TaxError> {
    match year {
        2021 => Ok(y2021::params()),
        2022 => Ok(y2022::params()),
        2023 => Ok(y2023::params()),
        2024 => Ok(y2024::params()),
        2025 => Ok(y2025::params()),
        2026 => Ok(y2026::params()),
        year if year > 2026 => {
            let mut params = y2026::params();
            params.year = year;
            params.provisional = true;
            Ok(params)
        }
        other => Err(TaxError::Validation(format!(
            "unsupported federal tax year: {other}"
        ))),
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn selects_every_year_and_rejects_invalid_years() {
        for year in 2021..=2026 {
            let params = for_year(year).expect("supported year");
            assert_eq!(params.year, year);
            assert_eq!(params.provisional, year == 2026);
            assert!(!params.brackets_mfj.is_empty());
            assert!(!params.brackets_single.is_empty());
        }
        let provisional = for_year(2031).expect("future year");
        assert_eq!(provisional.year, 2031);
        assert!(provisional.provisional);
        assert_eq!(provisional.version, "us-federal-2026.0-provisional");
        assert!(matches!(for_year(2020), Err(TaxError::Validation(_))));
    }
}
