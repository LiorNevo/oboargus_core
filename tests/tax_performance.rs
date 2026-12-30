//! Focused performance assertions for pure tax calculations and rendering.

use std::time::Instant;

use rust_decimal::Decimal;

use obolargus_core::tax::calc::{TaxInputs, calculate_federal};
use obolargus_core::tax::prepare::render_federal_lines;

#[test]
fn five_year_forecast_calculation_budget_is_under_two_seconds() {
    let mut inputs = TaxInputs::new(2025, "mfj", 2);
    inputs.wages = Decimal::from(500_000);
    inputs.interest = Decimal::from(10_000);
    inputs.ordinary_dividends = Decimal::from(20_000);
    inputs.qualified_dividends = Decimal::from(15_000);
    inputs.capital_gains_net = Decimal::from(25_000);
    inputs.partnership_ordinary = Decimal::from(100_000);
    let start = Instant::now();
    for year in 2025..2030 {
        inputs.tax_year = year;
        let result = calculate_federal(&inputs).expect("calc");
        let lines = render_federal_lines(&inputs, &result);
        assert!(!lines.is_empty());
    }
    let elapsed = start.elapsed();
    assert!(elapsed.as_secs_f64() < 2.0, "calculation took {elapsed:?}");
}

#[test]
fn draft_line_rendering_for_full_pattern_is_fast_and_deterministic() {
    let mut inputs = TaxInputs::new(2026, "mfj", 2);
    inputs.wages = Decimal::from(575_000);
    inputs.partnership_ordinary = Decimal::from(180_000);
    inputs.interest = Decimal::from(6_000);
    inputs.ordinary_dividends = Decimal::from(20_000);
    inputs.qualified_dividends = Decimal::from(17_000);
    inputs.capital_gains_net = Decimal::from(10_000);
    inputs.foreign_tax_paid = Decimal::from(1_000);
    inputs.dependent_care_expenses = Decimal::from(6_000);
    let start = Instant::now();
    let result = calculate_federal(&inputs).expect("calc");
    let first = render_federal_lines(&inputs, &result);
    let second = render_federal_lines(&inputs, &result);
    assert!(start.elapsed().as_secs_f64() < 2.0);
    assert_eq!(first.len(), second.len());
    assert!(
        first
            .iter()
            .zip(second.iter())
            .all(|(a, b)| a.form_code == b.form_code
                && a.line_code == b.line_code
                && a.value_amount == b.value_amount)
    );
}
