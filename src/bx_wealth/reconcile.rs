//! Reconciliation primitives and tolerance handling.
//!
//! Printed statements display whole dollars in many places, so a one-dollar
//! tolerance is used per total. Larger differences are exceptions and block
//! approval unless explicitly overridden.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bx_wealth::error::BxWealthError;

/// Default tolerance for a printed total.
pub const DEFAULT_TOLERANCE: Decimal = Decimal::ONE;

/// One reconciliation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reconciliation {
    /// Subject kind, e.g. `capital_call` or `distribution`.
    pub subject_type: String,
    /// Stable subject key.
    pub subject_key: String,
    /// Printed/expected amount.
    pub expected: Decimal,
    /// Computed/actual amount.
    pub actual: Decimal,
    /// Difference (`expected - actual`).
    pub difference: Decimal,
    /// Allowed difference.
    pub tolerance: Decimal,
    /// `pass` or `exception`.
    pub status: ReconciliationStatus,
    /// Source document key, when known.
    pub source_document_key: Option<String>,
    /// Source page/sheet locator, when known.
    pub source_page: Option<i32>,
}

/// Reconciliation status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationStatus {
    /// Within tolerance.
    Pass,
    /// Outside tolerance; requires review or an explicit override.
    Exception,
}

impl ReconciliationStatus {
    /// Stable wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Exception => "exception",
        }
    }
}

/// Build a reconciliation result.
pub fn reconcile(
    subject_type: &str,
    subject_key: &str,
    expected: Decimal,
    actual: Decimal,
    tolerance: Decimal,
    source_document_key: Option<String>,
    source_page: Option<i32>,
) -> Result<Reconciliation, BxWealthError> {
    if tolerance < Decimal::ZERO {
        return Err(BxWealthError::Validation(
            "tolerance must be non-negative".to_string(),
        ));
    }
    let difference = expected - actual;
    let status = if difference.abs() <= tolerance {
        ReconciliationStatus::Pass
    } else {
        ReconciliationStatus::Exception
    };
    Ok(Reconciliation {
        subject_type: subject_type.to_string(),
        subject_key: subject_key.to_string(),
        expected,
        actual,
        difference,
        tolerance,
        status,
        source_document_key,
        source_page,
    })
}

/// Return true when the difference is within the default tolerance.
pub fn within_tolerance(expected: Decimal, actual: Decimal) -> bool {
    (expected - actual).abs() <= DEFAULT_TOLERANCE
}

/// Sum a component list exactly.
pub fn sum_components(values: &[Decimal]) -> Decimal {
    values.iter().copied().sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    #[test]
    fn one_dollar_rounding_passes() {
        let expected = Decimal::new(1_865, 1); // 186.5
        let actual = Decimal::new(1_864, 1); // 186.4
        assert!(within_tolerance(expected, actual));
    }

    #[test]
    fn larger_difference_is_an_exception() {
        let result = reconcile(
            "distribution",
            "distribution:test",
            Decimal::new(1_868, 1),
            Decimal::new(1_833, 1),
            DEFAULT_TOLERANCE,
            None,
            Some(2),
        )
        .unwrap();
        assert_eq!(result.status, ReconciliationStatus::Exception);
        assert_eq!(result.difference, Decimal::new(35, 1));
    }

    #[test]
    fn negative_tolerance_is_rejected() {
        assert!(
            reconcile(
                "x",
                "y",
                Decimal::ZERO,
                Decimal::ZERO,
                -Decimal::ONE,
                None,
                None
            )
            .is_err()
        );
    }
}
