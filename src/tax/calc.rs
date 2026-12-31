//! Pure exact-decimal federal and New York tax calculations.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::tax::error::{TaxError, TaxResult};
use crate::tax::rules::{federal, new_york, rule_version};

fn positive(value: Decimal) -> Decimal {
    if value > Decimal::ZERO {
        value
    } else {
        Decimal::ZERO
    }
}

/// All monetary inputs for one return calculation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaxInputs {
    /// Tax year.
    pub tax_year: i32,
    /// Filing status (`mfj`, `single`, `hoh`, `qss`, `mfs`).
    pub filing_status: String,
    /// Number of dependents (children/qualifying dependents).
    pub dependents: i32,
    /// W-2 wages, tips, and other compensation.
    pub wages: Decimal,
    /// Taxable interest.
    pub interest: Decimal,
    /// Ordinary dividends (including qualified).
    pub ordinary_dividends: Decimal,
    /// Qualified dividends subset.
    pub qualified_dividends: Decimal,
    /// Net capital gain or loss (positive gain, negative loss).
    pub capital_gains_net: Decimal,
    /// Net long-term capital gain included within `capital_gains_net`.
    #[serde(default)]
    pub long_term_capital_gains: Decimal,
    /// W-2 Medicare wages when reported separately from Box 1 wages.
    #[serde(default)]
    pub medicare_wages_input: Decimal,
    /// Ordinary partnership/S-corporation income.
    pub partnership_ordinary: Decimal,
    /// Partnership rental real estate income.
    pub partnership_rental: Decimal,
    /// Other passive/portfolio partnership income.
    pub partnership_other: Decimal,
    /// Other income.
    pub other_income: Decimal,
    /// Above-the-line adjustments.
    pub adjustments: Decimal,
    /// Itemized deductions (if greater than the standard deduction).
    pub itemized_deductions: Decimal,
    /// Foreign taxes paid (credit).
    pub foreign_tax_paid: Decimal,
    /// Investment interest expense before limitation.
    pub investment_interest_expense: Decimal,
    /// Qualified dependent-care expenses.
    pub dependent_care_expenses: Decimal,
    /// Federal or New York additions.
    pub state_additions: Decimal,
    /// Federal or New York subtractions.
    pub state_subtractions: Decimal,
    /// Federal income tax withheld / NY withholding.
    pub withholding: Decimal,
    /// Estimated tax payments.
    pub estimated_payments: Decimal,
    /// Extension payments.
    pub extension_payments: Decimal,
    /// Prior-year tax for safe-harbor calculations.
    pub prior_year_tax: Decimal,
    /// Realized capital gains (used to consume capital loss carryforwards).
    pub realized_capital_gains: Decimal,
    /// Available capital loss carryforward entering the year.
    pub capital_loss_carryforward: Decimal,
    /// Available foreign tax credit carryforward entering the year.
    pub foreign_tax_credit_carryforward: Decimal,
    /// Suspended at-risk/basis loss entering the year.
    pub at_risk_basis_loss_carryforward: Decimal,
}

impl TaxInputs {
    /// Build empty inputs for a year and filing status.
    pub fn new(tax_year: i32, filing_status: impl Into<String>, dependents: i32) -> Self {
        Self {
            tax_year,
            filing_status: filing_status.into(),
            dependents,
            ..Self::default()
        }
    }

    /// Net investment income used for NIIT (interest + dividends + capital gains).
    pub fn net_investment_income(&self) -> Decimal {
        positive(self.interest + self.ordinary_dividends + self.capital_gains_net)
    }

    /// Wages exposed to Additional Medicare.
    pub fn medicare_wages(&self) -> Decimal {
        if self.medicare_wages_input > Decimal::ZERO {
            positive(self.medicare_wages_input)
        } else {
            positive(self.wages + self.partnership_ordinary)
        }
    }

    /// Sum of estimated-like payments.
    pub fn total_payments(&self) -> Decimal {
        self.withholding + self.estimated_payments + self.extension_payments
    }
}

/// Full calculation result for one federal or NY return.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaxCalculation {
    pub tax_year: i32,
    pub jurisdiction: String,
    pub rule_version: String,
    pub rule_provisional: bool,
    pub filing_status: String,
    pub gross_income: Decimal,
    pub adjustments: Decimal,
    pub agi: Decimal,
    pub deduction: Decimal,
    pub qbi_deduction: Decimal,
    pub taxable_income: Decimal,
    pub regular_tax: Decimal,
    pub additional_medicare: Decimal,
    pub niit: Decimal,
    pub other_taxes: Decimal,
    pub credits: Decimal,
    pub total_tax: Decimal,
    pub withholding: Decimal,
    pub estimated_payments: Decimal,
    pub extension_payments: Decimal,
    pub payments: Decimal,
    pub balance_due_or_refund: Decimal,
    pub effective_rate: Decimal,
    pub marginal_rate: Decimal,
    pub net_investment_income: Decimal,
    pub credits_breakdown: BTreeMap<String, Decimal>,
    pub carryforwards_in: BTreeMap<String, Decimal>,
    pub carryforwards_out: BTreeMap<String, Decimal>,
}

impl TaxCalculation {
    /// Stable key totals used on return versions and summaries.
    pub fn key_totals(&self) -> BTreeMap<String, Decimal> {
        let mut map = BTreeMap::new();
        map.insert("gross_income".to_string(), self.gross_income);
        map.insert("agi".to_string(), self.agi);
        map.insert("taxable_income".to_string(), self.taxable_income);
        map.insert("regular_tax".to_string(), self.regular_tax);
        map.insert("other_taxes".to_string(), self.other_taxes);
        map.insert("credits".to_string(), self.credits);
        map.insert("total_tax".to_string(), self.total_tax);
        map.insert("total_payments".to_string(), self.payments);
        map.insert(
            "balance_due_or_refund".to_string(),
            self.balance_due_or_refund,
        );
        map
    }

    /// JSON key-totals object with decimal strings.
    pub fn key_totals_json(&self) -> serde_json::Value {
        let mut object = serde_json::Map::new();
        for (key, value) in self.key_totals() {
            object.insert(key, serde_json::Value::String(format!("{value:.2}")));
        }
        serde_json::Value::Object(object)
    }

    /// Convert to a JSON-friendly object with decimal strings.
    pub fn to_json(&self) -> serde_json::Value {
        let mut object = serde_json::Map::new();
        object.insert("tax_year".to_string(), self.tax_year.into());
        object.insert("jurisdiction".to_string(), self.jurisdiction.clone().into());
        object.insert("rule_version".to_string(), self.rule_version.clone().into());
        object.insert("rule_provisional".to_string(), self.rule_provisional.into());
        object.insert(
            "filing_status".to_string(),
            self.filing_status.clone().into(),
        );
        let decimals = [
            ("gross_income", self.gross_income),
            ("adjustments", self.adjustments),
            ("agi", self.agi),
            ("deduction", self.deduction),
            ("qbi_deduction", self.qbi_deduction),
            ("taxable_income", self.taxable_income),
            ("regular_tax", self.regular_tax),
            ("additional_medicare", self.additional_medicare),
            ("niit", self.niit),
            ("other_taxes", self.other_taxes),
            ("credits", self.credits),
            ("total_tax", self.total_tax),
            ("withholding", self.withholding),
            ("estimated_payments", self.estimated_payments),
            ("extension_payments", self.extension_payments),
            ("payments", self.payments),
            ("balance_due_or_refund", self.balance_due_or_refund),
            ("effective_rate", self.effective_rate),
            ("marginal_rate", self.marginal_rate),
            ("net_investment_income", self.net_investment_income),
        ];
        for (key, value) in decimals {
            object.insert(key.to_string(), format!("{value:.2}").into());
        }
        object.insert(
            "credits_breakdown".to_string(),
            decimal_map_json(&self.credits_breakdown),
        );
        object.insert(
            "carryforwards_in".to_string(),
            decimal_map_json(&self.carryforwards_in),
        );
        object.insert(
            "carryforwards_out".to_string(),
            decimal_map_json(&self.carryforwards_out),
        );
        serde_json::Value::Object(object)
    }
}

fn decimal_map_json(map: &BTreeMap<String, Decimal>) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    for (key, value) in map {
        object.insert(key.clone(), format!("{value:.2}").into());
    }
    serde_json::Value::Object(object)
}

/// Compute federal tax for the given inputs.
pub fn calculate_federal(inputs: &TaxInputs) -> TaxResult<TaxCalculation> {
    let pack = federal::params(inputs.tax_year)?;
    let version = rule_version(inputs.tax_year, "federal")?;
    let gross_income = inputs.wages
        + inputs.interest
        + inputs.ordinary_dividends
        + inputs.capital_gains_net
        + inputs.partnership_ordinary
        + inputs.partnership_rental
        + inputs.partnership_other
        + inputs.other_income;

    // Investment interest deduction is limited to net investment income.
    let investment_income = positive(inputs.interest + inputs.ordinary_dividends);
    let deductible_investment_interest =
        positive(inputs.investment_interest_expense).min(investment_income);
    let adjustments = inputs.adjustments + deductible_investment_interest;
    let agi = gross_income - adjustments;

    let standard = federal::standard_deduction(inputs.tax_year, &inputs.filing_status)?;
    let deduction = standard.max(inputs.itemized_deductions);

    let qbi_base = positive(
        inputs.partnership_ordinary + inputs.partnership_rental + inputs.partnership_other,
    );
    let qbi_limit = positive(
        agi - deduction - positive(inputs.qualified_dividends) - positive(inputs.capital_gains_net),
    );
    let qbi_deduction = (qbi_base * Decimal::new(20, 2)).min(qbi_limit * Decimal::new(20, 2));
    let taxable_income = positive(agi - deduction - qbi_deduction);

    let preferential = (positive(inputs.qualified_dividends)
        .min(positive(inputs.ordinary_dividends))
        + positive(inputs.long_term_capital_gains).min(positive(inputs.capital_gains_net)))
    .min(taxable_income);
    let ordinary_taxable = positive(taxable_income - preferential);
    let ordinary_tax =
        federal::tentative_tax(inputs.tax_year, &inputs.filing_status, ordinary_taxable)?;
    let preferential_tax = federal::preferential_tax(
        inputs.tax_year,
        &inputs.filing_status,
        ordinary_taxable,
        preferential,
    )?;
    let regular_tax = (ordinary_tax + preferential_tax).round_dp(2);

    let medicare_threshold = federal::medicare_threshold(inputs.tax_year, &inputs.filing_status)?;
    let additional_medicare =
        positive(inputs.medicare_wages() - medicare_threshold) * Decimal::new(9, 3);
    let niit_threshold = federal::niit_threshold(inputs.tax_year, &inputs.filing_status)?;
    let net_investment_income = inputs.net_investment_income();
    let niit =
        positive(positive(agi - niit_threshold).min(net_investment_income)) * Decimal::new(38, 3);
    let other_taxes = (additional_medicare + niit).round_dp(2);

    // Credits (nonrefundable, limited to tax before credits).
    let mut credits_breakdown = BTreeMap::new();
    let mut child_credit_total =
        Decimal::from(pack.child_credit_per_child) * Decimal::from(inputs.dependents.max(0));
    let child_threshold = if matches!(inputs.filing_status.as_str(), "mfj" | "qss") {
        Decimal::from(400_000)
    } else {
        Decimal::from(200_000)
    };
    if agi > child_threshold {
        let steps = ((agi - child_threshold) / Decimal::from(1_000)).ceil();
        child_credit_total = positive(child_credit_total - steps * Decimal::from(50)).round_dp(2);
    }
    let depcare_limit = if matches!(inputs.filing_status.as_str(), "mfj" | "qss") {
        Decimal::from(pack.dependent_care_limit_mfj)
    } else {
        Decimal::from(pack.dependent_care_limit_mfj / 2)
    };
    let dependent_care_credit =
        positive(inputs.dependent_care_expenses).min(depcare_limit) * Decimal::new(20, 2);
    let foreign_tax_credit = positive(inputs.foreign_tax_paid);
    credits_breakdown.insert("child_tax".to_string(), child_credit_total);
    credits_breakdown.insert("dependent_care".to_string(), dependent_care_credit);
    credits_breakdown.insert("foreign_tax".to_string(), foreign_tax_credit);

    let pre_credit_tax = (regular_tax + other_taxes).round_dp(2);
    let total_nonrefundable = child_credit_total + dependent_care_credit + foreign_tax_credit;
    let credits = total_nonrefundable.min(pre_credit_tax).round_dp(2);
    let total_tax = positive(pre_credit_tax - credits).round_dp(2);

    let payments = inputs.total_payments().round_dp(2);
    let balance_due_or_refund = (total_tax - payments).round_dp(2);
    let effective_rate = if agi > Decimal::ZERO {
        (total_tax / agi).round_dp(6)
    } else {
        Decimal::ZERO
    };
    let marginal_rate = marginal_rate(
        if matches!(inputs.filing_status.as_str(), "mfj" | "qss") {
            pack.brackets_mfj
        } else {
            pack.brackets_single
        },
        taxable_income,
    );

    Ok(TaxCalculation {
        tax_year: inputs.tax_year,
        jurisdiction: "federal".to_string(),
        rule_version: version.version,
        rule_provisional: version.provisional,
        filing_status: inputs.filing_status.clone(),
        gross_income: gross_income.round_dp(2),
        adjustments: adjustments.round_dp(2),
        agi: agi.round_dp(2),
        deduction: deduction.round_dp(2),
        qbi_deduction: qbi_deduction.round_dp(2),
        taxable_income: taxable_income.round_dp(2),
        regular_tax: regular_tax.round_dp(2),
        additional_medicare: additional_medicare.round_dp(2),
        niit: niit.round_dp(2),
        other_taxes,
        credits,
        total_tax,
        withholding: inputs.withholding.round_dp(2),
        estimated_payments: inputs.estimated_payments.round_dp(2),
        extension_payments: inputs.extension_payments.round_dp(2),
        payments,
        balance_due_or_refund,
        effective_rate,
        marginal_rate,
        net_investment_income: net_investment_income.round_dp(2),
        credits_breakdown,
        carryforwards_in: BTreeMap::new(),
        carryforwards_out: BTreeMap::new(),
    })
}

/// Compute New York State tax for the given inputs.
pub fn calculate_new_york(inputs: &TaxInputs) -> TaxResult<TaxCalculation> {
    let pack = new_york::params(inputs.tax_year)?;
    let version = rule_version(inputs.tax_year, "NY")?;
    let gross_income = inputs.wages
        + inputs.interest
        + inputs.ordinary_dividends
        + inputs.capital_gains_net
        + inputs.partnership_ordinary
        + inputs.partnership_rental
        + inputs.partnership_other
        + inputs.other_income;

    let investment_income = positive(inputs.interest + inputs.ordinary_dividends);
    let deductible_investment_interest =
        positive(inputs.investment_interest_expense).min(investment_income);
    let adjustments = inputs.adjustments + deductible_investment_interest;
    let ny_agi = gross_income - adjustments + inputs.state_additions - inputs.state_subtractions;
    let standard =
        new_york::standard_deduction(inputs.tax_year, &inputs.filing_status, inputs.dependents)?;
    let deduction = standard.max(inputs.itemized_deductions);
    let taxable_income = positive(ny_agi - deduction);
    let mut regular_tax =
        new_york::tentative_tax(inputs.tax_year, &inputs.filing_status, taxable_income)?;
    let (recapture_start, recapture_rate) =
        if matches!(inputs.filing_status.as_str(), "mfj" | "qss") {
            (Decimal::from(323_200), Decimal::new(685, 4))
        } else if matches!(inputs.filing_status.as_str(), "hoh") {
            (Decimal::from(269_300), Decimal::new(685, 4))
        } else {
            (Decimal::from(215_400), Decimal::new(685, 4))
        };
    if taxable_income > recapture_start && ny_agi > recapture_start {
        let flat_tax = (taxable_income * recapture_rate).round_dp(2);
        let recapture = positive(flat_tax - regular_tax);
        let phase =
            positive(ny_agi - recapture_start).min(Decimal::from(50_000)) / Decimal::from(50_000);
        regular_tax = (regular_tax + recapture * phase).round_dp(2);
    }

    let mut credits_breakdown = BTreeMap::new();
    let depcare_limit = if matches!(inputs.filing_status.as_str(), "mfj" | "qss") {
        Decimal::from(pack.dependent_care_limit_mfj())
    } else {
        Decimal::from(pack.dependent_care_limit_mfj() / 2)
    };
    let federal_like_depcare =
        positive(inputs.dependent_care_expenses).min(depcare_limit) * Decimal::new(20, 2);
    let child_care_credit =
        federal_like_depcare * new_york::child_care_credit_rate(inputs.tax_year)?;
    let mut empire_state_child_credit = new_york::empire_state_child_credit(inputs.tax_year)?
        * Decimal::from(inputs.dependents.max(0));
    let federal_agi = gross_income - adjustments;
    let child_credit_threshold = if matches!(inputs.filing_status.as_str(), "mfj" | "qss") {
        Decimal::from(110_000)
    } else if matches!(inputs.filing_status.as_str(), "single" | "hoh") {
        Decimal::from(75_000)
    } else {
        Decimal::from(55_000)
    };
    let rounded_federal_agi = (federal_agi / Decimal::from(1_000)).floor() * Decimal::from(1_000);
    if rounded_federal_agi > child_credit_threshold {
        let reduction = (rounded_federal_agi - child_credit_threshold) / Decimal::from(1_000)
            * Decimal::new(165, 1);
        empire_state_child_credit = positive(empire_state_child_credit - reduction);
    }
    credits_breakdown.insert("ny_child_care".to_string(), child_care_credit.round_dp(2));
    credits_breakdown.insert(
        "empire_state_child".to_string(),
        empire_state_child_credit.round_dp(2),
    );
    let credits = (child_care_credit + empire_state_child_credit)
        .min(regular_tax)
        .round_dp(2);
    let total_tax = positive(regular_tax - credits).round_dp(2);
    let payments = inputs.total_payments().round_dp(2);
    let balance_due_or_refund = (total_tax - payments).round_dp(2);
    let effective_rate = if ny_agi > Decimal::ZERO {
        (total_tax / ny_agi).round_dp(6)
    } else {
        Decimal::ZERO
    };
    let marginal_rate = marginal_rate(
        if matches!(inputs.filing_status.as_str(), "mfj" | "qss") {
            pack.brackets_mfj
        } else {
            pack.brackets_single
        },
        taxable_income,
    );

    Ok(TaxCalculation {
        tax_year: inputs.tax_year,
        jurisdiction: "NY".to_string(),
        rule_version: version.version,
        rule_provisional: version.provisional,
        filing_status: inputs.filing_status.clone(),
        gross_income: gross_income.round_dp(2),
        adjustments: adjustments.round_dp(2),
        agi: ny_agi.round_dp(2),
        deduction: deduction.round_dp(2),
        qbi_deduction: Decimal::ZERO,
        taxable_income: taxable_income.round_dp(2),
        regular_tax: regular_tax.round_dp(2),
        additional_medicare: Decimal::ZERO,
        niit: Decimal::ZERO,
        other_taxes: Decimal::ZERO,
        credits,
        total_tax,
        withholding: inputs.withholding.round_dp(2),
        estimated_payments: inputs.estimated_payments.round_dp(2),
        extension_payments: inputs.extension_payments.round_dp(2),
        payments,
        balance_due_or_refund,
        effective_rate,
        marginal_rate,
        net_investment_income: inputs.net_investment_income().round_dp(2),
        credits_breakdown,
        carryforwards_in: BTreeMap::new(),
        carryforwards_out: BTreeMap::new(),
    })
}

/// Calculate for either jurisdiction.
pub fn calculate(jurisdiction: &str, inputs: &TaxInputs) -> TaxResult<TaxCalculation> {
    match jurisdiction {
        "federal" => calculate_federal(inputs),
        "NY" => calculate_new_york(inputs),
        other => Err(TaxError::Validation(format!(
            "unsupported tax jurisdiction: {other}"
        ))),
    }
}

fn marginal_rate(brackets: &[(i64, i64)], taxable_income: Decimal) -> Decimal {
    let mut rate_bp = *brackets.last().map(|(_, rate)| rate).unwrap_or(&0);
    for (upper, rate) in brackets {
        if taxable_income <= Decimal::from(*upper) {
            rate_bp = *rate;
            break;
        }
    }
    crate::tax::rules::rate_from_bp(rate_bp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_income_produces_zero_tax() {
        let inputs = TaxInputs::new(2025, "mfj", 2);
        let federal = calculate_federal(&inputs).expect("calc");
        assert_eq!(federal.total_tax, Decimal::ZERO);
        assert_eq!(federal.balance_due_or_refund, Decimal::ZERO);
        let ny = calculate_new_york(&inputs).expect("ny calc");
        assert_eq!(ny.total_tax, Decimal::ZERO);
    }

    #[test]
    fn federal_wages_and_withholding_produce_refund_or_due() {
        let mut inputs = TaxInputs::new(2025, "mfj", 2);
        inputs.wages = Decimal::from(300_000);
        inputs.withholding = Decimal::from(70_000);
        let result = calculate_federal(&inputs).expect("calc");
        assert!(result.total_tax > Decimal::ZERO);
        assert_eq!(
            result.balance_due_or_refund,
            (result.total_tax - result.payments).round_dp(2)
        );
        assert!(result.marginal_rate > Decimal::ZERO);
    }

    #[test]
    fn ny_single_filer_uses_single_dependent_care_limit_and_brackets() {
        let mut inputs = TaxInputs::new(2025, "single", 1);
        inputs.wages = Decimal::from(300_000);
        inputs.dependent_care_expenses = Decimal::from(4000);
        inputs.withholding = Decimal::from(10_000);
        let result = calculate_new_york(&inputs).expect("ny calc");
        assert!(result.credits_breakdown["ny_child_care"] > Decimal::ZERO);
        assert!(result.marginal_rate > Decimal::ZERO);
        assert!(result.total_tax > Decimal::ZERO);
    }
}
