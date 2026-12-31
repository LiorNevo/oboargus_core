//! Draft federal and New York return assembly with line-level provenance.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::tax::calc::{TaxCalculation, TaxInputs, calculate};
use crate::tax::carryforward::state_from_rows;
use crate::tax::error::TaxResult;
use crate::tax::model::{TaxHousehold, TaxIncomeItem, TaxPayment};

/// One draft line before persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedLine {
    pub form_code: String,
    pub row_key: String,
    pub line_code: String,
    pub label: String,
    pub value_amount: Option<Decimal>,
    pub value_text: Option<String>,
    pub provenance_kind: String,
    pub provenance: Value,
    pub validation_status: String,
    pub sort_order: i32,
}

/// Full prepared return result.
#[derive(Debug, Clone)]
pub struct PreparedReturn {
    pub inputs: TaxInputs,
    pub calculation: TaxCalculation,
    pub lines: Vec<PreparedLine>,
    pub dependents: i32,
    pub carryforwards_used: BTreeMap<String, Decimal>,
    pub carried_forwards_out: BTreeMap<String, Decimal>,
}

fn positive(value: Decimal) -> Decimal {
    if value > Decimal::ZERO {
        value
    } else {
        Decimal::ZERO
    }
}

/// Build normalized inputs from confirmed documents, payments, and carryforwards.
pub async fn build_inputs(
    pool: &PgPool,
    owner_id: &str,
    household: &TaxHousehold,
    tax_year: i32,
    jurisdiction: &str,
) -> TaxResult<(
    TaxInputs,
    BTreeMap<String, Decimal>,
    BTreeMap<String, Decimal>,
)> {
    let dependents = household
        .taxpayer_profile
        .get("dependents")
        .and_then(|v| v.as_array())
        .map(|a| a.len() as i32)
        .unwrap_or(0);
    let mut inputs = TaxInputs::new(tax_year, household.filing_status.clone(), dependents);
    let items = sqlx::query_as::<_, TaxIncomeItem>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, category, subcategory,
                  payer_or_entity, amount, currency, occurrence, source_document_id, source_field_id,
                  source_kind, status, created_at, updated_at
           FROM tax_income_items
           WHERE owner_id=$1 AND household_id=$2 AND tax_year=$3 AND status='active'"#,
    )
    .bind(owner_id)
    .bind(household.id)
    .bind(tax_year)
    .fetch_all(pool)
    .await?;
    let mut federal_totals: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut ny_wages = Decimal::ZERO;
    for item in &items {
        if item.jurisdiction == "NY" && item.category == "wages" {
            ny_wages += item.amount;
        } else {
            *federal_totals
                .entry(item.category.clone())
                .or_insert(Decimal::ZERO) += item.amount;
        }
    }
    let get = |key: &str| federal_totals.get(key).copied().unwrap_or(Decimal::ZERO);
    inputs.wages = if jurisdiction == "NY" && ny_wages != Decimal::ZERO {
        ny_wages
    } else {
        get("wages")
    };
    inputs.interest = get("interest");
    inputs.ordinary_dividends = get("ordinary_dividends");
    inputs.qualified_dividends = get("qualified_dividends");
    inputs.long_term_capital_gains = get("long_term_capital_gain");
    inputs.capital_gains_net = inputs.long_term_capital_gains + get("short_term_capital_gain");
    inputs.medicare_wages_input = get("medicare_wages");
    inputs.partnership_ordinary = get("partnership_ordinary");
    inputs.partnership_rental = get("partnership_rental");
    inputs.partnership_other = get("partnership_other");
    inputs.other_income = get("other_income");
    inputs.adjustments = get("adjustments");
    inputs.state_additions = get("state_additions");
    inputs.state_subtractions = get("state_subtractions");
    inputs.foreign_tax_paid = get("foreign_tax");
    inputs.investment_interest_expense = get("investment_interest");
    inputs.realized_capital_gains = positive(inputs.capital_gains_net);

    let payments = sqlx::query_as::<_, TaxPayment>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, payment_type, payer_or_source,
                  amount, paid_date, quarter, source_document_id, source_field_id,
                  confirmation_reference, status, created_at, updated_at
           FROM tax_payments
           WHERE owner_id=$1 AND household_id=$2 AND tax_year=$3 AND jurisdiction=$4 AND status='active'"#,
    )
    .bind(owner_id)
    .bind(household.id)
    .bind(tax_year)
    .bind(jurisdiction)
    .fetch_all(pool)
    .await?;
    for payment in payments {
        match payment.payment_type.as_str() {
            "withholding" => inputs.withholding += payment.amount,
            "estimated" => inputs.estimated_payments += payment.amount,
            "extension" => inputs.extension_payments += payment.amount,
            _ => {}
        }
    }
    let rows = crate::tax::carryforward::load_carryforwards(
        pool,
        owner_id,
        household.id,
        jurisdiction,
        tax_year,
    )
    .await?;
    let mut state = state_from_rows(&rows, tax_year);
    let used = state.apply_to_inputs(&mut inputs);
    let out = state.remaining_by_type();
    Ok((inputs, used, out))
}

#[allow(clippy::too_many_arguments)]
fn make_line(
    form_code: &str,
    row_key: &str,
    line_code: &str,
    label: &str,
    amount: Decimal,
    kind: &str,
    provenance: Value,
    sort_order: i32,
) -> PreparedLine {
    PreparedLine {
        form_code: form_code.to_string(),
        row_key: row_key.to_string(),
        line_code: line_code.to_string(),
        label: label.to_string(),
        value_amount: Some(amount.round_dp(2)),
        value_text: None,
        provenance_kind: kind.to_string(),
        provenance,
        validation_status: "ok".to_string(),
        sort_order,
    }
}

fn source_prov(category: &str, jurisdiction: &str) -> Value {
    json!({
        "source": "normalized_income_items",
        "category": category,
        "jurisdiction": jurisdiction,
    })
}

fn calc_prov(calculation: &str, inputs: &[&str]) -> Value {
    json!({
        "calculation": calculation,
        "inputs": inputs,
    })
}

/// Render federal Form 1040 and schedules from a calculation.
pub fn render_federal_lines(inputs: &TaxInputs, calc: &TaxCalculation) -> Vec<PreparedLine> {
    let mut lines = Vec::new();
    let mut order = 0i32;
    let mut push = |line: PreparedLine, order: &mut i32| {
        *order += 1;
        lines.push(PreparedLine {
            sort_order: *order,
            ..line
        });
    };
    push(
        make_line(
            "1040",
            "main",
            "1a",
            "Wages, salaries, tips",
            inputs.wages,
            "extracted",
            source_prov("wages", "federal"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "2b",
            "Taxable interest",
            inputs.interest,
            "extracted",
            source_prov("interest", "federal"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "3a",
            "Qualified dividends",
            inputs.qualified_dividends,
            "extracted",
            source_prov("qualified_dividends", "federal"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "3b",
            "Ordinary dividends",
            inputs.ordinary_dividends,
            "extracted",
            source_prov("ordinary_dividends", "federal"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "7",
            "Capital gain or loss",
            inputs.capital_gains_net,
            "calculated",
            calc_prov("capital_gains", &["1099", "K-1 capital gain"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "8",
            "Additional income from Schedule 1",
            inputs.partnership_ordinary
                + inputs.partnership_rental
                + inputs.partnership_other
                + inputs.other_income,
            "calculated",
            calc_prov("total_income", &["Schedule 1 line 10"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "9",
            "Total income",
            calc.gross_income,
            "calculated",
            calc_prov("sum", &["1040 lines 1z..8"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "10",
            "Adjustments to income",
            inputs.adjustments,
            "calculated",
            calc_prov("adjustments", &["Schedule 1"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "11",
            "Adjusted gross income",
            calc.agi,
            "calculated",
            calc_prov("line 9 - line 10", &["1040.9", "1040.10"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "12e",
            "Standard or itemized deduction",
            calc.deduction,
            "calculated",
            calc_prov("max(standard,itemized)", &["1040.11"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "13a",
            "Qualified business income deduction",
            calc.qbi_deduction,
            "calculated",
            calc_prov("QBI", &["Schedule E", "8995-A"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "15",
            "Taxable income",
            calc.taxable_income,
            "calculated",
            calc_prov("line 11 - line 14", &["1040.11", "1040.14"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "16",
            "Tax",
            calc.regular_tax,
            "calculated",
            calc_prov("tax brackets", &["1040.15", calc.rule_version.as_str()]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "23",
            "Other taxes",
            calc.other_taxes,
            "calculated",
            calc_prov("Schedule 2", &["8959", "8960"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "24",
            "Total tax",
            calc.total_tax,
            "calculated",
            calc_prov("tax minus credits", &["1040.16", "1040.23", "Schedule 3"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "25a",
            "Federal income tax withheld",
            calc.withholding,
            "extracted",
            source_prov("withholding", "federal"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "26",
            "Estimated tax payments",
            calc.estimated_payments,
            "calculated",
            calc_prov("payments", &["estimated"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "31",
            "Extension payments",
            calc.extension_payments,
            "calculated",
            calc_prov("payments", &["extension"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "33",
            "Total payments",
            calc.payments,
            "calculated",
            calc_prov("sum payments", &["1040.25d", "1040.26", "1040.31"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "34",
            "Overpaid / refund",
            positive(-calc.balance_due_or_refund),
            "calculated",
            calc_prov("payments - tax", &["1040.24", "1040.33"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "1040",
            "main",
            "37",
            "Amount you owe",
            positive(calc.balance_due_or_refund),
            "calculated",
            calc_prov("tax - payments", &["1040.24", "1040.33"]),
            order,
        ),
        &mut order,
    );

    // Schedule 1
    push(
        make_line(
            "Schedule1",
            "main",
            "5",
            "Rental real estate, royalties, partnerships, S corporations, trusts",
            inputs.partnership_ordinary + inputs.partnership_rental + inputs.partnership_other,
            "calculated",
            calc_prov("Schedule E total", &["Schedule E line 41"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "Schedule1",
            "main",
            "10",
            "Additional income",
            inputs.other_income,
            "extracted",
            source_prov("other_income", "federal"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "Schedule1",
            "main",
            "26",
            "Adjustments to income",
            inputs.adjustments,
            "calculated",
            calc_prov("adjustments", &["Schedule 1 Part II"]),
            order,
        ),
        &mut order,
    );

    // Schedule B
    if inputs.interest != Decimal::ZERO {
        push(
            make_line(
                "ScheduleB",
                "interest",
                "1",
                "Interest income",
                inputs.interest,
                "extracted",
                source_prov("interest", "federal"),
                order,
            ),
            &mut order,
        );
    }
    if inputs.ordinary_dividends != Decimal::ZERO {
        push(
            make_line(
                "ScheduleB",
                "dividends",
                "5",
                "Ordinary dividends",
                inputs.ordinary_dividends,
                "extracted",
                source_prov("ordinary_dividends", "federal"),
                order,
            ),
            &mut order,
        );
    }

    // Schedule D / 8949
    if inputs.capital_gains_net != Decimal::ZERO {
        push(
            make_line(
                "ScheduleD",
                "main",
                "16",
                "Net long-term capital gain or loss",
                inputs.capital_gains_net,
                "calculated",
                calc_prov("capital gains net", &["8949", "K-1 9A"]),
                order,
            ),
            &mut order,
        );
        push(
            make_line(
                "8949",
                "main",
                "1",
                "Short-term/long-term capital transactions",
                inputs.realized_capital_gains,
                "calculated",
                calc_prov("brokerage transactions", &["1099-B"]),
                order,
            ),
            &mut order,
        );
    }

    // Schedule E
    let partnership_total =
        inputs.partnership_ordinary + inputs.partnership_rental + inputs.partnership_other;
    if partnership_total != Decimal::ZERO {
        push(
            make_line(
                "ScheduleE",
                "partnerships",
                "32",
                "Total partnership and S corporation income",
                partnership_total,
                "extracted",
                source_prov("partnership", "federal"),
                order,
            ),
            &mut order,
        );
        if inputs.partnership_rental != Decimal::ZERO {
            push(
                make_line(
                    "8582",
                    "main",
                    "1",
                    "Passive activity loss limitation",
                    inputs.partnership_rental,
                    "calculated",
                    calc_prov("Form 8582", &["Schedule E passive"]),
                    order,
                ),
                &mut order,
            );
        }
    }
    if inputs.foreign_tax_paid != Decimal::ZERO {
        push(
            make_line(
                "1116",
                "main",
                "1",
                "Foreign taxes paid",
                inputs.foreign_tax_paid,
                "extracted",
                source_prov("foreign_tax", "federal"),
                order,
            ),
            &mut order,
        );
    }
    if inputs.dependent_care_expenses != Decimal::ZERO {
        push(
            make_line(
                "2441",
                "main",
                "2",
                "Qualified dependent-care expenses",
                inputs.dependent_care_expenses,
                "calculated",
                calc_prov("dependent care", &["dependent_care_expenses"]),
                order,
            ),
            &mut order,
        );
        push(
            make_line(
                "2441",
                "main",
                "21",
                "Dependent-care credit",
                calc.credits_breakdown
                    .get("dependent_care")
                    .copied()
                    .unwrap_or(Decimal::ZERO),
                "calculated",
                calc_prov("Form 2441 credit", &["2441.2"]),
                order,
            ),
            &mut order,
        );
    }
    if inputs.dependents > 0 {
        push(
            make_line(
                "8812",
                "main",
                "14",
                "Child tax credit",
                calc.credits_breakdown
                    .get("child_tax")
                    .copied()
                    .unwrap_or(Decimal::ZERO),
                "calculated",
                calc_prov("Schedule 8812", &["dependents"]),
                order,
            ),
            &mut order,
        );
    }
    if calc.additional_medicare > Decimal::ZERO {
        push(
            make_line(
                "8959",
                "main",
                "7",
                "Additional Medicare Tax",
                calc.additional_medicare,
                "calculated",
                calc_prov("Form 8959", &["wages", "threshold"]),
                order,
            ),
            &mut order,
        );
    }
    if calc.niit > Decimal::ZERO {
        push(
            make_line(
                "8960",
                "main",
                "8",
                "Net investment income tax",
                calc.niit,
                "calculated",
                calc_prov("Form 8960", &["net_investment_income", "MAGI"]),
                order,
            ),
            &mut order,
        );
    }
    if calc.qbi_deduction > Decimal::ZERO {
        push(
            make_line(
                "8995A",
                "main",
                "15",
                "Qualified business income deduction",
                calc.qbi_deduction,
                "calculated",
                calc_prov("Form 8995-A", &["QBI"]),
                order,
            ),
            &mut order,
        );
    }
    if inputs.investment_interest_expense > Decimal::ZERO {
        push(
            make_line(
                "4952",
                "main",
                "1",
                "Investment interest expense",
                inputs.investment_interest_expense,
                "extracted",
                source_prov("investment_interest", "federal"),
                order,
            ),
            &mut order,
        );
    }
    if inputs.at_risk_basis_loss_carryforward > Decimal::ZERO || partnership_total < Decimal::ZERO {
        push(
            make_line(
                "6198",
                "main",
                "1",
                "At-risk limitations",
                positive(-partnership_total).min(
                    inputs
                        .at_risk_basis_loss_carryforward
                        .max(positive(-partnership_total)),
                ),
                "calculated",
                calc_prov(
                    "at-risk/basis limitation",
                    &["K1 basis worksheet", "Form 6198"],
                ),
                order,
            ),
            &mut order,
        );
        push(
            make_line(
                "K1BasisWorksheet",
                "main",
                "1",
                "Partnership basis / at-risk ending amount",
                inputs.at_risk_basis_loss_carryforward,
                "calculated",
                calc_prov("K-1 basis roll-forward", &["K-1 allocations"]),
                order,
            ),
            &mut order,
        );
    }
    lines
}

/// Render New York IT-201 / IT-225 / IT-2 lines.
pub fn render_ny_lines(inputs: &TaxInputs, calc: &TaxCalculation) -> Vec<PreparedLine> {
    let mut lines = Vec::new();
    let mut order = 0i32;
    let mut push = |line: PreparedLine, order: &mut i32| {
        *order += 1;
        lines.push(PreparedLine {
            sort_order: *order,
            ..line
        });
    };
    push(
        make_line(
            "IT201",
            "main",
            "1",
            "Wages, salaries, and other employee compensation",
            inputs.wages,
            "extracted",
            source_prov("wages", "NY"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "2",
            "Taxable interest income",
            inputs.interest,
            "extracted",
            source_prov("interest", "NY"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "3",
            "Ordinary dividends",
            inputs.ordinary_dividends,
            "extracted",
            source_prov("ordinary_dividends", "NY"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "5",
            "Capital gain or loss",
            inputs.capital_gains_net,
            "calculated",
            calc_prov("capital gains", &["Schedule D"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "6",
            "Rental real estate, partnerships, S corporations",
            inputs.partnership_ordinary + inputs.partnership_rental + inputs.partnership_other,
            "calculated",
            calc_prov("Schedule E", &["Schedule E total"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "15",
            "Other income",
            inputs.other_income,
            "extracted",
            source_prov("other_income", "NY"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "17",
            "Total New York State income",
            calc.gross_income,
            "calculated",
            calc_prov("sum income lines", &["IT201.1..16"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "18",
            "Adjustments to income",
            inputs.adjustments,
            "calculated",
            calc_prov("federal adjustments", &["IT201.18"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "19",
            "Federal adjusted gross income",
            inputs.wages
                + inputs.interest
                + inputs.ordinary_dividends
                + inputs.capital_gains_net
                + inputs.partnership_ordinary
                + inputs.partnership_rental
                + inputs.partnership_other
                + inputs.other_income
                - inputs.adjustments,
            "calculated",
            calc_prov("federal AGI", &["1040.11"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "24",
            "New York additions",
            inputs.state_additions,
            "calculated",
            calc_prov("New York additions", &["IT225 Part A"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "32",
            "New York subtractions",
            inputs.state_subtractions,
            "calculated",
            calc_prov("New York subtractions", &["IT225 Part B"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "33",
            "New York adjusted gross income",
            calc.agi,
            "calculated",
            calc_prov(
                "IT201.19 + additions - subtractions",
                &["IT201.19", "IT201.24", "IT201.32"],
            ),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "34",
            "Standard deduction",
            calc.deduction,
            "calculated",
            calc_prov("NY standard deduction", &["IT201.33"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "38",
            "Taxable income",
            calc.taxable_income,
            "calculated",
            calc_prov("IT201.33 - line 34", &["IT201.33", "IT201.34"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "39",
            "NYS tax",
            calc.regular_tax,
            "calculated",
            calc_prov("NY tax brackets", &["IT201.38", calc.rule_version.as_str()]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "43",
            "Total New York State credits",
            calc.credits,
            "calculated",
            calc_prov("NY credits", &["IT201-ATT"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "44",
            "Net New York State tax",
            calc.total_tax,
            "calculated",
            calc_prov("IT201.39 - IT201.43", &["IT201.39", "IT201.43"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "61",
            "Total New York State tax",
            calc.total_tax,
            "calculated",
            calc_prov("IT201.44 + other taxes", &["IT201.44"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "72",
            "New York State tax withheld",
            calc.withholding,
            "extracted",
            source_prov("withholding", "NY"),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "73",
            "Estimated tax payments",
            calc.estimated_payments,
            "calculated",
            calc_prov("NY estimated payments", &["IT201.73"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "76",
            "Total payments",
            calc.payments,
            "calculated",
            calc_prov("sum NY payments", &["IT201.72", "IT201.73"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "77",
            "Overpaid / refund",
            positive(-calc.balance_due_or_refund),
            "calculated",
            calc_prov("payments - tax", &["IT201.61", "IT201.76"]),
            order,
        ),
        &mut order,
    );
    push(
        make_line(
            "IT201",
            "main",
            "80",
            "Amount you owe",
            positive(calc.balance_due_or_refund),
            "calculated",
            calc_prov("tax - payments", &["IT201.61", "IT201.76"]),
            order,
        ),
        &mut order,
    );
    if calc
        .credits_breakdown
        .get("ny_child_care")
        .copied()
        .unwrap_or(Decimal::ZERO)
        > Decimal::ZERO
    {
        push(
            make_line(
                "IT201",
                "main",
                "64",
                "NY child and dependent care credit",
                calc.credits_breakdown["ny_child_care"],
                "calculated",
                calc_prov("NY child care credit", &["2441"]),
                order,
            ),
            &mut order,
        );
    }
    if calc
        .credits_breakdown
        .get("empire_state_child")
        .copied()
        .unwrap_or(Decimal::ZERO)
        > Decimal::ZERO
    {
        push(
            make_line(
                "IT201",
                "main",
                "63",
                "Empire State child credit",
                calc.credits_breakdown["empire_state_child"],
                "calculated",
                calc_prov("Empire State child credit", &["dependents"]),
                order,
            ),
            &mut order,
        );
    }
    if inputs.state_additions != Decimal::ZERO {
        push(
            make_line(
                "IT225",
                "A",
                "1",
                "New York additions",
                inputs.state_additions,
                "calculated",
                calc_prov("IT-225 additions", &["IT225"]),
                order,
            ),
            &mut order,
        );
    }
    if inputs.state_subtractions != Decimal::ZERO {
        push(
            make_line(
                "IT225",
                "B",
                "1",
                "New York subtractions",
                inputs.state_subtractions,
                "calculated",
                calc_prov("IT-225 subtractions", &["IT225"]),
                order,
            ),
            &mut order,
        );
    }
    push(
        make_line(
            "IT2",
            "main",
            "1",
            "NY wages (summary)",
            inputs.wages,
            "extracted",
            source_prov("wages", "NY"),
            order,
        ),
        &mut order,
    );
    lines
}

/// Build a prepared return (inputs, calculation, lines).
pub async fn prepare_return(
    pool: &PgPool,
    owner_id: &str,
    household: &TaxHousehold,
    tax_year: i32,
    jurisdiction: &str,
) -> TaxResult<PreparedReturn> {
    let (inputs, used, out) =
        build_inputs(pool, owner_id, household, tax_year, jurisdiction).await?;
    let calculation = calculate(jurisdiction, &inputs)?;
    let lines = if jurisdiction == "NY" {
        render_ny_lines(&inputs, &calculation)
    } else {
        render_federal_lines(&inputs, &calculation)
    };
    let dependents = inputs.dependents;
    Ok(PreparedReturn {
        inputs,
        calculation,
        lines,
        dependents,
        carryforwards_used: used,
        carried_forwards_out: out,
    })
}

/// Run "what if" generation from modified inputs (used after PATCH facts).
pub async fn rehydrate_prepared(
    inputs: &TaxInputs,
    jurisdiction: &str,
) -> TaxResult<PreparedReturn> {
    let calculation = calculate(jurisdiction, inputs)?;
    let lines = if jurisdiction == "NY" {
        render_ny_lines(inputs, &calculation)
    } else {
        render_federal_lines(inputs, &calculation)
    };
    Ok(PreparedReturn {
        inputs: inputs.clone(),
        calculation,
        lines,
        dependents: inputs.dependents,
        carryforwards_used: BTreeMap::new(),
        carried_forwards_out: BTreeMap::new(),
    })
}

/// Parse a decimal string for a fact edit.
pub fn parse_decimal_fact(value: &str) -> Option<Decimal> {
    value
        .trim()
        .trim_start_matches('$')
        .replace(',', "")
        .parse::<Decimal>()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn federal_lines_include_provenance_and_core_forms() {
        let mut inputs = TaxInputs::new(2025, "mfj", 2);
        inputs.wages = Decimal::from(200_000);
        inputs.withholding = Decimal::from(30_000);
        inputs.foreign_tax_paid = Decimal::from(100);
        let calc = calculate("federal", &inputs).expect("calc");
        let lines = render_federal_lines(&inputs, &calc);
        assert!(lines.iter().all(|l| !l.provenance.to_string().is_empty()));
        assert!(
            lines
                .iter()
                .any(|l| l.form_code == "1040" && l.line_code == "11")
        );
        assert!(lines.iter().any(|l| l.form_code == "1116"));
    }

    #[test]
    fn ny_lines_include_it201_and_it2() {
        let inputs = TaxInputs::new(2025, "mfj", 2);
        let calc = calculate("NY", &inputs).expect("calc");
        let lines = render_ny_lines(&inputs, &calc);
        assert!(lines.iter().any(|l| l.form_code == "IT201"));
        assert!(lines.iter().any(|l| l.form_code == "IT2"));
    }

    #[test]
    fn parse_decimal_fact_handles_currency_commas_and_invalid_values() {
        assert_eq!(
            parse_decimal_fact(" $1,234.50 "),
            Some(Decimal::new(123450, 2))
        );
        assert_eq!(parse_decimal_fact("-25"), Some(Decimal::from(-25)));
        assert_eq!(parse_decimal_fact("not-a-number"), None);
    }

    #[tokio::test]
    async fn renders_optional_federal_and_ny_schedules() {
        let mut inputs = TaxInputs::new(2025, "mfj", 2);
        inputs.wages = Decimal::from(200_000);
        inputs.withholding = Decimal::from(30_000);
        inputs.partnership_rental = Decimal::from(500);
        inputs.investment_interest_expense = Decimal::from(75);
        inputs.dependent_care_expenses = Decimal::from(5_000);
        inputs.state_additions = Decimal::from(100);
        inputs.state_subtractions = Decimal::from(50);
        let federal = rehydrate_prepared(&inputs, "federal")
            .await
            .expect("federal prepared");
        assert!(federal.lines.iter().any(|l| l.form_code == "8582"));
        assert!(federal.lines.iter().any(|l| l.form_code == "4952"));
        assert!(
            federal
                .lines
                .iter()
                .any(|l| l.form_code == "1116" || l.form_code == "2441")
        );
        let ny = rehydrate_prepared(&inputs, "NY")
            .await
            .expect("ny prepared");
        assert!(
            ny.lines
                .iter()
                .any(|l| l.form_code == "IT201" && l.line_code == "64")
        );
        assert!(
            ny.lines
                .iter()
                .any(|l| l.form_code == "IT225" && l.line_code == "1")
        );
        assert_eq!(
            ny.lines.iter().filter(|l| l.form_code == "IT225").count(),
            2
        );

        let empty_federal = TaxInputs::new(2025, "single", 0);
        let calc = calculate("federal", &empty_federal).expect("calc");
        let lines = render_federal_lines(&empty_federal, &calc);
        assert!(lines.iter().any(|l| l.form_code == "1040"));
        let empty_calc = calculate("NY", &empty_federal).expect("ny calc");
        let ny_lines = render_ny_lines(&empty_federal, &empty_calc);
        assert!(ny_lines.iter().any(|l| l.form_code == "IT201"));
    }
}
