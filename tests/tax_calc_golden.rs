//! Golden exact-decimal federal and New York calculation tests.

use rust_decimal::Decimal;
use std::str::FromStr;

use obolargus_core::tax::calc::{TaxInputs, calculate, calculate_federal, calculate_new_york};

fn dec(value: &str) -> Decimal {
    Decimal::from_str(value).expect("decimal")
}

#[test]
fn golden_2025_federal_mfj_calculation_is_exact_decimal() {
    let mut inputs = TaxInputs::new(2025, "mfj", 2);
    inputs.wages = Decimal::from(568_719);
    inputs.interest = Decimal::from(6_003);
    inputs.ordinary_dividends = Decimal::from(19_904);
    inputs.qualified_dividends = Decimal::from(11_973);
    inputs.capital_gains_net = Decimal::from(53_435);
    inputs.partnership_ordinary = Decimal::from(154);
    inputs.foreign_tax_paid = Decimal::from(36);
    inputs.withholding = Decimal::from(114_399);
    inputs.estimated_payments = Decimal::from(24_783);
    let calc = calculate_federal(&inputs).expect("calc");
    assert_eq!(calc.tax_year, 2025);
    assert_eq!(calc.rule_version, "us-federal-2025.1");
    assert!(!calc.rule_provisional);
    assert_eq!(calc.deduction, Decimal::from(31_500));
    assert!(calc.total_tax > Decimal::ZERO);
    assert!(calc.total_tax < Decimal::from(200_000));
    assert_eq!(
        calc.balance_due_or_refund,
        (calc.total_tax - calc.payments).round_dp(2)
    );
    assert!(calc.marginal_rate > Decimal::ZERO);
    assert!(calc.niit > Decimal::ZERO);
    assert!(calc.additional_medicare > Decimal::ZERO);
    assert!(calc.credits_breakdown.contains_key("child_tax"));
    assert!(calc.key_totals_json()["total_tax"].is_string());
}

#[test]
fn golden_2025_new_york_mfj_calculation_is_exact_decimal() {
    let mut inputs = TaxInputs::new(2025, "mfj", 2);
    inputs.wages = Decimal::from(568_719);
    inputs.interest = Decimal::from(6_003);
    inputs.ordinary_dividends = Decimal::from(19_904);
    inputs.capital_gains_net = Decimal::from(53_435);
    inputs.partnership_ordinary = Decimal::from(154);
    inputs.dependent_care_expenses = Decimal::from(6_000);
    inputs.withholding = Decimal::from(49_667);
    let calc = calculate_new_york(&inputs).expect("calc");
    assert_eq!(calc.jurisdiction, "NY");
    assert_eq!(calc.rule_version, "us-ny-2025.1");
    assert_eq!(calc.deduction, Decimal::from(18_050)); // 16,050 + 2 dependents * 1,000
    assert!(calc.regular_tax > Decimal::ZERO);
    assert!(calc.credits > Decimal::ZERO);
    assert!(calc.credits_breakdown.contains_key("ny_child_care"));
    assert!(calc.total_tax <= calc.regular_tax);
    assert_eq!(
        calc.balance_due_or_refund,
        (calc.total_tax - calc.payments).round_dp(2)
    );
}

#[test]
fn qbi_niit_medicare_and_capital_loss_handling() {
    let mut inputs = TaxInputs::new(2025, "mfj", 1);
    inputs.wages = Decimal::from(300_000);
    inputs.partnership_ordinary = Decimal::from(100_000);
    inputs.interest = Decimal::from(25_000);
    inputs.investment_interest_expense = Decimal::from(10_000);
    let calc = calculate("federal", &inputs).expect("calc");
    assert_eq!(calc.qbi_deduction, Decimal::from(20_000));
    assert!(calc.niit > Decimal::ZERO);
    assert!(calc.additional_medicare > Decimal::ZERO);

    let mut loss = TaxInputs::new(2025, "mfj", 0);
    loss.wages = Decimal::from(100_000);
    loss.capital_gains_net = Decimal::from(-3_000);
    let result = calculate_federal(&loss).expect("calc");
    assert!(
        result.total_tax
            < calculate_federal(&{
                let mut positive = loss.clone();
                positive.capital_gains_net = Decimal::ZERO;
                positive
            })
            .expect("calc")
            .total_tax
    );
}

#[test]
fn future_year_rule_pack_is_provisional_and_unknown_year_rejected() {
    let inputs = TaxInputs::new(2026, "mfj", 2);
    let calc = calculate_federal(&inputs).expect("calc");
    assert!(calc.rule_provisional);
    assert!(calc.rule_version.contains("provisional"));
    let unknown = TaxInputs::new(2019, "mfj", 0);
    assert!(calculate_federal(&unknown).is_err());
    assert!(calculate("CA", &inputs).is_err());
}

#[test]
fn dependent_care_and_child_credits_apply_when_eligible() {
    let mut inputs = TaxInputs::new(2025, "mfj", 2);
    inputs.wages = Decimal::from(120_000);
    inputs.dependent_care_expenses = Decimal::from(6_000);
    inputs.foreign_tax_paid = Decimal::from(500);
    let calc = calculate_federal(&inputs).expect("calc");
    assert_eq!(
        calc.credits_breakdown["dependent_care"],
        Decimal::from(1_200)
    );
    assert_eq!(calc.credits_breakdown["foreign_tax"], Decimal::from(500));
    assert!(calc.credits >= Decimal::from(1_200));
}

#[test]
fn rounding_is_deterministic() {
    let mut inputs = TaxInputs::new(2024, "single", 0);
    inputs.wages = Decimal::new(12_345_678, 2);
    let first = calculate_federal(&inputs).expect("calc");
    let second = calculate_federal(&inputs).expect("calc");
    assert_eq!(first, second);
    assert_eq!(first.total_tax.scale(), 2);
}

#[test]
fn high_income_2025_uses_preferential_rates_credit_phaseout_and_ny_recapture() {
    let mut inputs = TaxInputs::new(2025, "mfj", 2);
    inputs.wages = dec("568718.14");
    inputs.interest = dec("5934.81");
    inputs.ordinary_dividends = dec("22407.37");
    inputs.qualified_dividends = dec("2436.87");
    inputs.capital_gains_net = dec("2933.53");
    inputs.long_term_capital_gains = dec("2351.53");
    inputs.medicare_wages_input = dec("630099.33");
    inputs.partnership_ordinary = dec("-858.00");
    inputs.partnership_rental = dec("-4267.00");
    inputs.partnership_other = dec("-15.00");
    inputs.other_income = dec("51.00");
    inputs.adjustments = dec("1481.85");
    inputs.state_subtractions = dec("68.00");

    let fed = calculate_federal(&inputs).expect("federal");
    assert_eq!(fed.agi, dec("593423.00"));
    assert_eq!(fed.taxable_income, dec("561923.00"));
    assert_eq!(fed.regular_tax, dec("134809.87"));
    assert_eq!(fed.credits_breakdown["child_tax"], Decimal::ZERO);
    assert_eq!(fed.additional_medicare, dec("3420.89"));
    assert_eq!(fed.total_tax, dec("139419.24"));

    let ny = calculate_new_york(&inputs).expect("ny");
    assert_eq!(ny.agi, dec("593355.00"));
    assert_eq!(ny.taxable_income, dec("575305.00"));
    assert_eq!(ny.regular_tax, dec("39408.39"));
    assert_eq!(ny.credits, Decimal::ZERO);
    assert_eq!(ny.total_tax, dec("39408.39"));
}
