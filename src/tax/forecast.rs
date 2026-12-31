//! Five-year tax forecast scenarios and immutable runs.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::tax::audit::append_audit_event;
use crate::tax::calc::{TaxCalculation, TaxInputs, calculate};
use crate::tax::carryforward::state_from_rows;
use crate::tax::error::{TaxError, TaxResult};
use crate::tax::model::{
    TaxForecastRun, TaxForecastScenario, TaxHousehold, TaxIncomeItem, TaxPayment,
};
use crate::tax::rules::rule_version;

const KNOWN_ASSUMPTIONS: &[&str] = &[
    "wages_tips",
    "bonus",
    "interest_income",
    "ordinary_dividends",
    "qualified_dividends",
    "capital_gains_net",
    "realized_capital_gains",
    "k1_income",
    "partnership_ordinary",
    "partnership_rental",
    "partnership_other",
    "other_income",
    "adjustments",
    "itemized_deductions",
    "foreign_tax_paid",
    "investment_interest_expense",
    "dependent_care_expenses",
    "state_additions",
    "state_subtractions",
    "federal_withholding",
    "ny_withholding",
    "federal_estimated_payments",
    "ny_estimated_payments",
    "federal_extension_payments",
    "ny_extension_payments",
];

/// One per-year forecast assumption.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assumption {
    pub tax_year: i32,
    pub key: String,
    pub low: Decimal,
    pub expected: Decimal,
    pub high: Decimal,
    pub source: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// Request payload for creating a forecast scenario.
#[derive(Debug, Clone, Deserialize)]
pub struct ForecastScenarioRequest {
    pub tax_year: i32,
    pub name: String,
    #[serde(default)]
    pub horizon_years: Option<i32>,
    #[serde(default)]
    pub base_return_version_id: Option<Uuid>,
    #[serde(default)]
    pub assumptions: Vec<Value>,
}

/// Request payload for updating a scenario.
#[derive(Debug, Clone, Deserialize)]
pub struct ForecastScenarioUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub assumptions: Option<Vec<Value>>,
}

/// Parse and validate assumption JSON entries.
pub fn parse_assumptions(start_year: i32, raw: &[Value]) -> TaxResult<Vec<Assumption>> {
    let end_year = start_year + 4;
    let mut entries = Vec::new();
    for value in raw {
        let tax_year = value
            .get("tax_year")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32)
            .unwrap_or(start_year);
        if tax_year < start_year || tax_year > end_year {
            return Err(TaxError::Validation(format!(
                "assumption year {tax_year} outside {start_year}..{end_year}"
            )));
        }
        let key = value
            .get("key")
            .and_then(|v| v.as_str())
            .ok_or_else(|| TaxError::Validation("assumption key is required".to_string()))?;
        if !KNOWN_ASSUMPTIONS.contains(&key) {
            return Err(TaxError::Validation(format!(
                "unknown assumption key: {key}"
            )));
        }
        let parse_dec = |field: &str| -> TaxResult<Decimal> {
            let raw = value
                .get(field)
                .ok_or_else(|| TaxError::Validation(format!("assumption {field} is required")))?;
            match raw {
                Value::String(s) => Decimal::from_str(s.trim()).map_err(|_| {
                    TaxError::Validation(format!("invalid decimal for {key}.{field}"))
                }),
                Value::Number(n) => Decimal::from_str(&n.to_string()).map_err(|_| {
                    TaxError::Validation(format!("invalid decimal for {key}.{field}"))
                }),
                _ => Err(TaxError::Validation(format!(
                    "invalid value for {key}.{field}"
                ))),
            }
        };
        let low = parse_dec("low")?;
        let expected = parse_dec("expected")?;
        let high = parse_dec("high")?;
        if low > expected || expected > high {
            return Err(TaxError::Validation(format!(
                "assumption {key} for {tax_year} must satisfy low <= expected <= high"
            )));
        }
        if matches!(
            key,
            "wages_tips"
                | "interest_income"
                | "ordinary_dividends"
                | "qualified_dividends"
                | "foreign_tax_paid"
                | "dependent_care_expenses"
                | "federal_withholding"
                | "ny_withholding"
                | "federal_estimated_payments"
                | "ny_estimated_payments"
                | "federal_extension_payments"
                | "ny_extension_payments"
        ) && low < Decimal::ZERO
        {
            return Err(TaxError::Validation(format!(
                "assumption {key} cannot be negative"
            )));
        }
        let source = value
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("assumption");
        if !matches!(source, "actual" | "projected" | "assumption" | "prior_year") {
            return Err(TaxError::Validation(format!(
                "invalid assumption source: {source}"
            )));
        }
        entries.push(Assumption {
            tax_year,
            key: key.to_string(),
            low,
            expected,
            high,
            source: source.to_string(),
            note: value
                .get("note")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        });
    }
    Ok(entries)
}

fn assumption_value(entries: &[Assumption], year: i32, key: &str, band: &str) -> Option<Decimal> {
    entries
        .iter()
        .find(|a| a.tax_year == year && a.key == key)
        .map(|a| match band {
            "low" => a.low,
            "high" => a.high,
            _ => a.expected,
        })
}

async fn load_income_inputs(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    tax_year: i32,
    filing_status: &str,
    dependents: i32,
) -> TaxResult<(TaxInputs, TaxInputs)> {
    let items = sqlx::query_as::<_, TaxIncomeItem>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, category, subcategory,
                  payer_or_entity, amount, currency, occurrence, source_document_id, source_field_id,
                  source_kind, status, created_at, updated_at
           FROM tax_income_items
           WHERE owner_id=$1 AND household_id=$2 AND tax_year=$3 AND status='active'"#,
    )
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .fetch_all(pool)
    .await?;
    let mut category_totals: BTreeMap<String, Decimal> = BTreeMap::new();
    for item in &items {
        *category_totals
            .entry(item.category.clone())
            .or_insert(Decimal::ZERO) += item.amount;
    }
    let payments = sqlx::query_as::<_, TaxPayment>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, payment_type, payer_or_source,
                  amount, paid_date, quarter, source_document_id, source_field_id,
                  confirmation_reference, status, created_at, updated_at
           FROM tax_payments
           WHERE owner_id=$1 AND household_id=$2 AND tax_year=$3 AND status='active'"#,
    )
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .fetch_all(pool)
    .await?;
    let get = |key: &str| category_totals.get(key).copied().unwrap_or(Decimal::ZERO);
    let base = TaxInputs {
        tax_year,
        filing_status: filing_status.to_string(),
        dependents,
        wages: get("wages"),
        interest: get("interest"),
        ordinary_dividends: get("ordinary_dividends"),
        qualified_dividends: get("qualified_dividends"),
        capital_gains_net: get("long_term_capital_gain") + get("short_term_capital_gain"),
        long_term_capital_gains: get("long_term_capital_gain"),
        medicare_wages_input: get("medicare_wages"),
        partnership_ordinary: get("partnership_ordinary"),
        partnership_rental: get("partnership_rental"),
        partnership_other: get("partnership_other"),
        other_income: get("other_income"),
        adjustments: get("adjustments"),
        state_additions: get("state_additions"),
        state_subtractions: get("state_subtractions"),
        foreign_tax_paid: get("foreign_tax"),
        investment_interest_expense: get("investment_interest"),
        ..TaxInputs::default()
    };
    let mut fed = TaxInputs {
        tax_year,
        filing_status: filing_status.to_string(),
        dependents,
        ..base.clone()
    };
    let mut ny = TaxInputs {
        tax_year,
        filing_status: filing_status.to_string(),
        dependents,
        ..base
    };
    for payment in payments {
        match (payment.jurisdiction.as_str(), payment.payment_type.as_str()) {
            ("federal", "withholding") => fed.withholding += payment.amount,
            ("federal", "estimated") => fed.estimated_payments += payment.amount,
            ("federal", "extension") => fed.extension_payments += payment.amount,
            ("NY", "withholding") => ny.withholding += payment.amount,
            ("NY", "estimated") => ny.estimated_payments += payment.amount,
            ("NY", "extension") => ny.extension_payments += payment.amount,
            _ => {}
        }
    }
    Ok((fed, ny))
}

async fn load_prior_inputs(
    pool: &PgPool,
    owner_id: &str,
    household: &TaxHousehold,
    tax_year: i32,
) -> TaxResult<(TaxInputs, TaxInputs)> {
    // Prefer the latest filed baseline year before tax_year; fall back to tax_year-1.
    let prior_year: Option<i32> = sqlx::query_scalar(
        "SELECT tax_year FROM tax_income_items WHERE owner_id=$1 AND household_id=$2 AND tax_year < $3
         ORDER BY tax_year DESC LIMIT 1",
    )
    .bind(owner_id)
    .bind(household.id)
    .bind(tax_year)
    .fetch_optional(pool)
    .await?;
    let dependents = household
        .taxpayer_profile
        .get("dependents")
        .and_then(|v| v.as_array())
        .map(|a| a.len() as i32)
        .unwrap_or(2);
    if let Some(year) = prior_year {
        let (fed, ny) = load_income_inputs(
            pool,
            owner_id,
            household.id,
            year,
            &household.filing_status,
            dependents,
        )
        .await?;
        let mut projected_fed = fed;
        let mut projected_ny = ny;
        projected_fed.tax_year = tax_year;
        projected_ny.tax_year = tax_year;
        Ok((projected_fed, projected_ny))
    } else {
        Ok((
            TaxInputs::new(tax_year, household.filing_status.clone(), dependents),
            TaxInputs::new(tax_year, household.filing_status.clone(), dependents),
        ))
    }
}

fn apply_assumptions(
    inputs: &mut TaxInputs,
    entries: &[Assumption],
    year: i32,
    band: &str,
    jurisdiction: &str,
) {
    let val = |key: &str, default: Decimal| -> Decimal {
        assumption_value(entries, year, key, band).unwrap_or(default)
    };
    inputs.wages = val("wages_tips", inputs.wages) + val("bonus", Decimal::ZERO);
    inputs.interest = val("interest_income", inputs.interest);
    inputs.ordinary_dividends = val("ordinary_dividends", inputs.ordinary_dividends);
    inputs.qualified_dividends =
        val("qualified_dividends", inputs.qualified_dividends).min(inputs.ordinary_dividends);
    inputs.capital_gains_net = val("capital_gains_net", inputs.capital_gains_net);
    inputs.realized_capital_gains = val("realized_capital_gains", inputs.realized_capital_gains);
    if let Some(k1) = assumption_value(entries, year, "k1_income", band) {
        let existing =
            inputs.partnership_ordinary + inputs.partnership_rental + inputs.partnership_other;
        if existing == Decimal::ZERO {
            inputs.partnership_ordinary = k1;
        } else if k1 != existing {
            inputs.partnership_ordinary = k1 - inputs.partnership_rental - inputs.partnership_other;
        }
    }
    inputs.partnership_ordinary = val("partnership_ordinary", inputs.partnership_ordinary);
    inputs.partnership_rental = val("partnership_rental", inputs.partnership_rental);
    inputs.partnership_other = val("partnership_other", inputs.partnership_other);
    inputs.other_income = val("other_income", inputs.other_income);
    inputs.adjustments = val("adjustments", inputs.adjustments);
    inputs.itemized_deductions = val("itemized_deductions", inputs.itemized_deductions);
    inputs.foreign_tax_paid = val("foreign_tax_paid", inputs.foreign_tax_paid);
    inputs.investment_interest_expense = val(
        "investment_interest_expense",
        inputs.investment_interest_expense,
    );
    inputs.dependent_care_expenses = val("dependent_care_expenses", inputs.dependent_care_expenses);
    inputs.state_additions = val("state_additions", inputs.state_additions);
    inputs.state_subtractions = val("state_subtractions", inputs.state_subtractions);
    if jurisdiction == "federal" {
        inputs.withholding = val("federal_withholding", inputs.withholding);
        inputs.estimated_payments = val("federal_estimated_payments", inputs.estimated_payments);
        inputs.extension_payments = val("federal_extension_payments", inputs.extension_payments);
    } else {
        inputs.withholding = val("ny_withholding", inputs.withholding);
        inputs.estimated_payments = val("ny_estimated_payments", inputs.estimated_payments);
        inputs.extension_payments = val("ny_extension_payments", inputs.extension_payments);
    }
}

fn quarterly_estimates(calc: &TaxCalculation, prior_year_tax: Decimal) -> (Value, Value) {
    let safe_threshold = (prior_year_tax * Decimal::new(90, 2)).round_dp(2);
    let projected_payments = calc.payments;
    let safe_status = if prior_year_tax == Decimal::ZERO {
        "not_applicable"
    } else if projected_payments >= safe_threshold {
        "met"
    } else {
        "below_safe_harbor"
    };
    let remaining = (calc.total_tax - calc.withholding).max(Decimal::ZERO);
    let per_quarter = (remaining / Decimal::from(4)).round_dp(2);
    let base_year = calc.tax_year;
    let due_dates = [
        format!("{base_year}-04-15"),
        format!("{base_year}-06-15"),
        format!("{base_year}-09-15"),
        format!("{}-01-15", base_year + 1),
    ];
    let mut q = Vec::new();
    for (index, due) in due_dates.iter().enumerate() {
        let paid = if index == 0 {
            calc.estimated_payments
        } else {
            Decimal::ZERO
        };
        q.push(json!({
            "jurisdiction": calc.jurisdiction,
            "quarter": index + 1,
            "due_date": due,
            "required_amount": format!("{per_quarter:.2}"),
            "paid_amount": format!("{paid:.2}"),
            "status": if paid >= per_quarter { "paid" } else { "unpaid" },
        }));
    }
    (
        Value::Array(q),
        json!({
            "status": safe_status,
            "threshold": format!("{safe_threshold:.2}"),
            "projected_payments": format!("{projected_payments:.2}"),
        }),
    )
}

fn expected_summary(calc: &TaxCalculation) -> Value {
    let j = calc.to_json();
    json!({
        "gross_income": j["gross_income"],
        "agi": j["agi"],
        "taxable_income": j["taxable_income"],
        "regular_tax": j["regular_tax"],
        "other_taxes": j["other_taxes"],
        "credits": j["credits"],
        "total_tax": j["total_tax"],
        "payments": j["payments"],
        "balance_due_or_refund": j["balance_due_or_refund"],
    })
}

#[derive(Debug, Clone, Copy)]
struct PaySlipTotals {
    count: i64,
    gross_pay: Decimal,
    federal_withholding: Decimal,
    state_withholding: Decimal,
}

async fn load_pay_slip_totals(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    tax_year: i32,
) -> TaxResult<Option<PaySlipTotals>> {
    let row: (i64, Decimal, Decimal, Decimal) = sqlx::query_as(
        r#"SELECT COUNT(DISTINCT CASE
                    WHEN f.field_key = 'pay_slip.gross_pay'
                      AND (f.status IN ('confirmed','corrected')
                           OR (f.status = 'extracted' AND f.requires_confirmation = FALSE))
                    THEN d.id END),
                  COALESCE(SUM(CASE
                    WHEN f.field_key = 'pay_slip.gross_pay'
                      AND (f.status IN ('confirmed','corrected')
                           OR (f.status = 'extracted' AND f.requires_confirmation = FALSE))
                    THEN COALESCE(f.confirmed_amount, f.amount, 0::numeric) ELSE 0::numeric END), 0::numeric),
                  COALESCE(SUM(CASE
                    WHEN f.field_key = 'pay_slip.federal_withholding'
                      AND (f.status IN ('confirmed','corrected')
                           OR (f.status = 'extracted' AND f.requires_confirmation = FALSE))
                    THEN COALESCE(f.confirmed_amount, f.amount, 0::numeric) ELSE 0::numeric END), 0::numeric),
                  COALESCE(SUM(CASE
                    WHEN f.field_key = 'pay_slip.state_withholding'
                      AND (f.status IN ('confirmed','corrected')
                           OR (f.status = 'extracted' AND f.requires_confirmation = FALSE))
                    THEN COALESCE(f.confirmed_amount, f.amount, 0::numeric) ELSE 0::numeric END), 0::numeric)
           FROM tax_documents d
           LEFT JOIN tax_extracted_fields f
             ON f.document_id = d.id AND f.owner_id = d.owner_id
           WHERE d.owner_id = $1 AND d.household_id = $2
             AND d.document_family = 'pay_slip' AND d.tax_year = $3
             AND d.is_out_of_scope = FALSE"#,
    )
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .fetch_one(pool)
    .await?;
    if row.0 == 0 {
        return Ok(None);
    }
    Ok(Some(PaySlipTotals {
        count: row.0,
        gross_pay: row.1,
        federal_withholding: row.2,
        state_withholding: row.3,
    }))
}

async fn compute_run(
    pool: &PgPool,
    owner_id: &str,
    _actor_id: &str,
    start_year: i32,
    assumptions: &[Assumption],
    previous_run: Option<&TaxForecastRun>,
) -> TaxResult<(Value, String, String, bool)> {
    if !(2000..=2100).contains(&start_year) {
        return Err(TaxError::Validation(
            "tax year outside 2000-2100".to_string(),
        ));
    }
    let household = crate::tax::intake::ensure_household(pool, owner_id).await?;
    let (mut prior_fed, mut prior_ny) =
        load_prior_inputs(pool, owner_id, &household, start_year).await?;
    let prior_year = start_year - 1;
    let mut prior_year_tax: Decimal = sqlx::query_scalar(
        "SELECT COALESCE((key_totals->>'total_tax')::numeric, 0) FROM tax_return_versions
         WHERE owner_id=$1 AND tax_year=$2 AND jurisdiction='federal' AND kind='filed_baseline'
         ORDER BY version_number DESC LIMIT 1",
    )
    .bind(owner_id)
    .bind(prior_year)
    .fetch_optional(pool)
    .await?
    .unwrap_or(Decimal::ZERO);
    let mut prior_year_ny_tax: Decimal = sqlx::query_scalar(
        "SELECT COALESCE((key_totals->>'total_tax')::numeric, 0) FROM tax_return_versions
         WHERE owner_id=$1 AND tax_year=$2 AND jurisdiction='NY' AND kind='filed_baseline'
         ORDER BY version_number DESC LIMIT 1",
    )
    .bind(owner_id)
    .bind(prior_year)
    .fetch_optional(pool)
    .await?
    .unwrap_or(Decimal::ZERO);
    if prior_year_tax == Decimal::ZERO {
        let mut prior = prior_fed.clone();
        prior.tax_year = prior_year;
        if let Ok(calc) = calculate("federal", &prior) {
            prior_year_tax = calc.total_tax;
        }
    }
    if prior_year_ny_tax == Decimal::ZERO {
        let mut prior = prior_ny.clone();
        prior.tax_year = prior_year;
        if let Ok(calc) = calculate("NY", &prior) {
            prior_year_ny_tax = calc.total_tax;
        }
    }
    let pay_slip_totals = load_pay_slip_totals(pool, owner_id, household.id, start_year).await?;
    if let Some(totals) = pay_slip_totals {
        prior_fed.wages = totals.gross_pay;
        prior_ny.wages = totals.gross_pay;
        prior_fed.withholding = totals.federal_withholding;
        prior_ny.withholding = totals.state_withholding;
    }
    let cf_fed = crate::tax::carryforward::load_carryforwards(
        pool,
        owner_id,
        household.id,
        "federal",
        start_year,
    )
    .await?;
    let cf_ny = crate::tax::carryforward::load_carryforwards(
        pool,
        owner_id,
        household.id,
        "NY",
        start_year,
    )
    .await?;
    let mut state_fed = state_from_rows(&cf_fed, start_year);
    let mut state_ny = state_from_rows(&cf_ny, start_year);

    let mut years = Vec::new();
    let mut safe_harbor = serde_json::Map::new();
    let mut prior_fed_tax = prior_year_tax;
    let mut prior_ny_tax = prior_year_ny_tax;
    let mut prev_fed_expected: Option<Decimal> = None;
    let mut prev_ny_expected: Option<Decimal> = None;
    let previous_run_first_fed = previous_run
        .and_then(|r| r.result.pointer("/years/0/federal/expected/total_tax"))
        .and_then(|v| v.as_str())
        .and_then(|s| Decimal::from_str(s).ok());
    let previous_run_first_ny = previous_run
        .and_then(|r| r.result.pointer("/years/0/ny/expected/total_tax"))
        .and_then(|v| v.as_str())
        .and_then(|s| Decimal::from_str(s).ok());

    let mut prior_fed_base = prior_fed;
    let mut prior_ny_base = prior_ny;
    for offset in 0..5 {
        let year = start_year + offset;
        let mut fed_base = prior_fed_base.clone();
        let mut ny_base = prior_ny_base.clone();
        fed_base.tax_year = year;
        ny_base.tax_year = year;
        if offset > 0 {
            fed_base.capital_gains_net = Decimal::ZERO;
            ny_base.capital_gains_net = Decimal::ZERO;
            fed_base.realized_capital_gains = Decimal::ZERO;
            ny_base.realized_capital_gains = Decimal::ZERO;
        }
        let cf_in = {
            let mut map = state_fed.remaining_by_type();
            for (k, v) in state_ny.remaining_by_type() {
                map.insert(format!("ny_{k}"), v);
            }
            map
        };
        let starting_fed_state = state_fed.clone();
        let starting_ny_state = state_ny.clone();
        let calc_fed = |band: &str| -> TaxResult<TaxCalculation> {
            let mut inputs = fed_base.clone();
            apply_assumptions(&mut inputs, assumptions, year, band, "federal");
            apply_assumptions(&mut inputs, assumptions, year, band, "NY");
            let mut state = starting_fed_state.clone();
            state.apply_to_inputs(&mut inputs);
            calculate("federal", &inputs)
        };
        let fed_expected = calc_fed("expected")?;
        let fed_low = calc_fed("low")?;
        let fed_high = calc_fed("high")?;
        let calc_ny = |band: &str| -> TaxResult<TaxCalculation> {
            let mut inputs = ny_base.clone();
            apply_assumptions(&mut inputs, assumptions, year, band, "federal");
            apply_assumptions(&mut inputs, assumptions, year, band, "NY");
            let mut state = starting_ny_state.clone();
            state.apply_to_inputs(&mut inputs);
            calculate("NY", &inputs)
        };
        let ny_expected = calc_ny("expected")?;
        let ny_low = calc_ny("low")?;
        let ny_high = calc_ny("high")?;

        // Consume carryforwards once for the expected scenario so they chain.
        let mut expected_fed_inputs = fed_base.clone();
        apply_assumptions(
            &mut expected_fed_inputs,
            assumptions,
            year,
            "expected",
            "federal",
        );
        apply_assumptions(
            &mut expected_fed_inputs,
            assumptions,
            year,
            "expected",
            "NY",
        );
        state_fed.apply_to_inputs(&mut expected_fed_inputs);
        let mut expected_ny_inputs = ny_base.clone();
        apply_assumptions(
            &mut expected_ny_inputs,
            assumptions,
            year,
            "expected",
            "federal",
        );
        apply_assumptions(&mut expected_ny_inputs, assumptions, year, "expected", "NY");
        state_ny.apply_to_inputs(&mut expected_ny_inputs);

        let (fed_quarters, fed_safe) = quarterly_estimates(&fed_expected, prior_fed_tax);
        let (ny_quarters, ny_safe) = quarterly_estimates(&ny_expected, prior_ny_tax);
        safe_harbor.insert(
            year.to_string(),
            json!({"federal": fed_safe, "ny": ny_safe}),
        );

        // Drivers: impact on federal expected tax of each assumed key.
        let mut drivers = Vec::new();
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for a in assumptions.iter().filter(|a| a.tax_year == year) {
            keys.insert(a.key.as_str());
        }
        for key in keys {
            if key == "bonus"
                || key.ends_with("withholding")
                || key.ends_with("payments")
                || matches!(
                    key,
                    "adjustments"
                        | "itemized_deductions"
                        | "dependent_care_expenses"
                        | "state_additions"
                        | "state_subtractions"
                        | "foreign_tax_paid"
                        | "investment_interest_expense"
                )
            {
                continue;
            }
            let mut mutated = expected_fed_inputs.clone();
            match key {
                "wages_tips" => mutated.wages = Decimal::ZERO,
                "interest_income" => mutated.interest = Decimal::ZERO,
                "ordinary_dividends" => mutated.ordinary_dividends = Decimal::ZERO,
                "qualified_dividends" => mutated.qualified_dividends = Decimal::ZERO,
                "capital_gains_net" => mutated.capital_gains_net = Decimal::ZERO,
                "k1_income" | "partnership_ordinary" => {
                    mutated.partnership_ordinary = Decimal::ZERO
                }
                "partnership_rental" => mutated.partnership_rental = Decimal::ZERO,
                "partnership_other" => mutated.partnership_other = Decimal::ZERO,
                "other_income" => mutated.other_income = Decimal::ZERO,
                _ => {}
            }
            let mutated_tax = calculate("federal", &mutated)
                .map(|c| c.total_tax)
                .unwrap_or(Decimal::ZERO);
            let impact = (fed_expected.total_tax - mutated_tax).abs();
            drivers.push(json!({
                "key": key,
                "label": humanize(key),
                "impact": format!("{impact:.2}"),
            }));
        }
        drivers.sort_by(|a, b| {
            let av = a
                .get("impact")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s).ok())
                .unwrap_or(Decimal::ZERO);
            let bv = b
                .get("impact")
                .and_then(|v| v.as_str())
                .and_then(|s| Decimal::from_str(s).ok())
                .unwrap_or(Decimal::ZERO);
            bv.cmp(&av)
        });
        drivers.truncate(5);

        let cf_out = {
            let mut map = state_fed.remaining_by_type();
            for (k, v) in state_ny.remaining_by_type() {
                map.insert(format!("ny_{k}"), v);
            }
            map
        };
        let cf_in_json = decimal_map_json(&cf_in);
        let cf_out_json = decimal_map_json(&cf_out);
        let fed_rule = rule_version(year, "federal")?;
        let ny_rule = rule_version(year, "NY")?;
        let vs_prior_year = if offset == 0 && prior_year_tax > Decimal::ZERO {
            Some(fed_expected.total_tax - prior_year_tax)
        } else {
            prev_fed_expected.map(|prev| fed_expected.total_tax - prev)
        };
        let vs_previous_run = if offset == 0 {
            previous_run_first_fed.map(|prev| fed_expected.total_tax - prev)
        } else {
            None
        };
        let _ = (&previous_run_first_ny, &prev_ny_expected);
        let driver_list = Value::Array(drivers);
        years.push(json!({
            "tax_year": year,
            "rule_version": fed_rule.version,
            "rule_provisional": fed_rule.provisional || ny_rule.provisional,
            "federal": {
                "expected": expected_summary(&fed_expected),
                "range": {
                    "low_tax": format!("{:.2}", fed_low.total_tax),
                    "expected_tax": format!("{:.2}", fed_expected.total_tax),
                    "high_tax": format!("{:.2}", fed_high.total_tax),
                },
                "effective_rate": format!("{:.6}", fed_expected.effective_rate),
                "marginal_rate": format!("{:.6}", fed_expected.marginal_rate),
                "drivers": driver_list,
            },
            "ny": {
                "expected": expected_summary(&ny_expected),
                "range": {
                    "low_tax": format!("{:.2}", ny_low.total_tax),
                    "expected_tax": format!("{:.2}", ny_expected.total_tax),
                    "high_tax": format!("{:.2}", ny_high.total_tax),
                },
                "effective_rate": format!("{:.6}", ny_expected.effective_rate),
                "marginal_rate": format!("{:.6}", ny_expected.marginal_rate),
                "drivers": [],
            },
            "quarterly_estimates": {
                "federal": fed_quarters,
                "ny": ny_quarters,
            },
            "carryforwards_in": cf_in_json,
            "carryforwards_out": cf_out_json,
            "variance": {
                "vs_prior_year": vs_prior_year.map(|v| format!("{v:.2}")),
                "vs_previous_run": vs_previous_run.map(|v| format!("{v:.2}")),
            },
        }));
        prev_fed_expected = Some(fed_expected.total_tax);
        prev_ny_expected = Some(ny_expected.total_tax);
        prior_fed_tax = fed_expected.total_tax;
        prior_ny_tax = ny_expected.total_tax;
        if offset < 4 {
            prior_fed_base = expected_fed_inputs;
            prior_ny_base = expected_ny_inputs;
        }
    }
    let mut uncertainties = Vec::new();
    let mut assumption_labels = Vec::new();
    for a in assumptions {
        uncertainties.push(json!({
            "key": a.key,
            "tax_year": a.tax_year,
            "label": humanize(&a.key),
            "note": a.note.clone().unwrap_or_else(|| format!("range {} .. {}", a.low, a.high)),
        }));
        assumption_labels.push(json!({
            "tax_year": a.tax_year,
            "key": a.key,
            "label": a.source,
        }));
    }
    let result = json!({
        "years": years,
        "safe_harbor": safe_harbor,
        "uncertainties": uncertainties,
        "assumption_labels": assumption_labels,
    });
    let fed_rule = rule_version(start_year, "federal")?;
    let fingerprint = {
        let mut hasher = Sha256::new();
        hasher.update(format!("{start_year}|5|{}", fed_rule.version).as_bytes());
        hasher.update(format!("{assumptions:?}").as_bytes());
        if let Some(totals) = pay_slip_totals {
            hasher.update(
                format!(
                    "|pay_slips|{}|{}|{}|{}",
                    totals.count,
                    totals.gross_pay,
                    totals.federal_withholding,
                    totals.state_withholding
                )
                .as_bytes(),
            );
        }
        hex::encode(hasher.finalize())
    };
    Ok((result, fingerprint, fed_rule.version, fed_rule.provisional))
}

fn decimal_map_json(map: &BTreeMap<String, Decimal>) -> Value {
    let mut object = serde_json::Map::new();
    for (k, v) in map {
        object.insert(k.clone(), json!(format!("{v:.2}")));
    }
    Value::Object(object)
}

fn humanize(key: &str) -> String {
    key.split('_')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn scenario_json(scenario: &TaxForecastScenario) -> Value {
    json!({
        "id": scenario.id,
        "tax_year": scenario.tax_year,
        "horizon_years": scenario.horizon_years,
        "name": scenario.name,
        "base_return_version_id": scenario.base_return_version_id,
        "status": scenario.status,
        "assumptions": scenario.assumptions,
        "created_by": scenario.created_by,
        "created_at": scenario.created_at,
        "updated_at": scenario.updated_at,
    })
}

fn run_json(run: &TaxForecastRun) -> Value {
    json!({
        "id": run.id,
        "scenario_id": run.scenario_id,
        "run_version": run.run_version,
        "horizon_start_year": run.horizon_start_year,
        "horizon_end_year": run.horizon_end_year,
        "rule_version": run.rule_version,
        "rule_provisional": run.rule_provisional,
        "input_fingerprint": run.input_fingerprint,
        "computed_at": run.computed_at,
        "result": run.result,
    })
}

async fn insert_run(
    pool: &PgPool,
    owner_id: &str,
    scenario_id: Uuid,
    start_year: i32,
    assumptions: &[Assumption],
    previous_run: Option<&TaxForecastRun>,
) -> TaxResult<TaxForecastRun> {
    let (result, fingerprint, rule_version, provisional) = compute_run(
        pool,
        owner_id,
        "tax-engine",
        start_year,
        assumptions,
        previous_run,
    )
    .await?;
    let run_version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(run_version), 0) + 1 FROM tax_forecast_runs WHERE scenario_id=$1",
    )
    .bind(scenario_id)
    .fetch_one(pool)
    .await?;
    let run = sqlx::query_as::<_, TaxForecastRun>(
        r#"INSERT INTO tax_forecast_runs
              (id, owner_id, scenario_id, run_version, horizon_start_year, horizon_end_year,
               rule_version, rule_provisional, input_fingerprint, result, computed_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NOW())
           RETURNING id, owner_id, scenario_id, run_version, horizon_start_year, horizon_end_year,
                     rule_version, rule_provisional, input_fingerprint, result, computed_at"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(scenario_id)
    .bind(run_version)
    .bind(start_year)
    .bind(start_year + 4)
    .bind(&rule_version)
    .bind(provisional)
    .bind(&fingerprint)
    .bind(&result)
    .fetch_one(pool)
    .await?;
    Ok(run)
}

/// Create a forecast scenario and its first run.
pub async fn create_scenario(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    request: &ForecastScenarioRequest,
) -> TaxResult<Value> {
    if request.name.trim().is_empty() {
        return Err(TaxError::Validation(
            "scenario name is required".to_string(),
        ));
    }
    if let Some(horizon) = request.horizon_years
        && horizon != 5
    {
        return Err(TaxError::Validation(
            "horizon_years must be exactly 5".to_string(),
        ));
    }
    let assumptions = parse_assumptions(request.tax_year, &request.assumptions)?;
    let household = crate::tax::intake::ensure_household(pool, owner_id).await?;
    if let Some(base) = request.base_return_version_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM tax_return_versions WHERE id=$1 AND owner_id=$2)",
        )
        .bind(base)
        .bind(owner_id)
        .fetch_one(pool)
        .await?;
        if !exists {
            return Err(TaxError::NotFound(
                "base return version not found".to_string(),
            ));
        }
    }
    let assumptions_json = Value::Array(
        assumptions
            .iter()
            .map(|a| {
                json!({
                    "tax_year": a.tax_year,
                    "key": a.key,
                    "low": format!("{:.2}", a.low),
                    "expected": format!("{:.2}", a.expected),
                    "high": format!("{:.2}", a.high),
                    "source": a.source,
                    "note": a.note,
                })
            })
            .collect(),
    );
    let scenario = sqlx::query_as::<_, TaxForecastScenario>(
        r#"INSERT INTO tax_forecast_scenarios
              (id, owner_id, household_id, tax_year, name, horizon_years, base_return_version_id,
               assumptions, status, created_by, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,5,$6,$7,'active',$8,NOW(),NOW())
           RETURNING id, owner_id, household_id, tax_year, name, horizon_years,
                     base_return_version_id, assumptions, status, created_by, created_at, updated_at"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(household.id)
    .bind(request.tax_year)
    .bind(request.name.trim())
    .bind(request.base_return_version_id)
    .bind(&assumptions_json)
    .bind(actor_id)
    .fetch_one(pool)
    .await
    .map_err(|error| {
        if let sqlx::Error::Database(db) = &error
            && (db.code().as_deref() == Some("23505")
                || db.constraint().is_some_and(|c| c.contains("unique")))
            {
                return TaxError::Conflict("scenario name already exists for this year".to_string());
            }
        TaxError::Database(error)
    })?;
    let run = insert_run(
        pool,
        owner_id,
        scenario.id,
        scenario.tax_year,
        &assumptions,
        None,
    )
    .await?;
    append_audit_event(
        pool,
        owner_id,
        Some(household.id),
        actor_id,
        "forecast_run",
        "forecast_run",
        Some(run.id),
        "Forecast scenario created",
        json!({"scenario_id": scenario.id, "run_version": run.run_version}),
    )
    .await?;
    Ok(json!({
        "scenario": scenario_json(&scenario),
        "latest_run": run_json(&run),
    }))
}

/// List scenarios with latest run summaries.
pub async fn list_scenarios(
    pool: &PgPool,
    owner_id: &str,
    tax_year: Option<i32>,
) -> TaxResult<Value> {
    let rows = sqlx::query_as::<_, TaxForecastScenario>(
        r#"SELECT id, owner_id, household_id, tax_year, name, horizon_years, base_return_version_id,
                  assumptions, status, created_by, created_at, updated_at
           FROM tax_forecast_scenarios
           WHERE owner_id=$1 AND ($2::int IS NULL OR tax_year=$2)
           ORDER BY created_at DESC"#,
    )
    .bind(owner_id)
    .bind(tax_year)
    .fetch_all(pool)
    .await?;
    let mut items = Vec::new();
    for scenario in rows {
        let run = sqlx::query_as::<_, TaxForecastRun>(
            r#"SELECT id, owner_id, scenario_id, run_version, horizon_start_year, horizon_end_year,
                      rule_version, rule_provisional, input_fingerprint, result, computed_at
               FROM tax_forecast_runs WHERE owner_id=$1 AND scenario_id=$2
               ORDER BY run_version DESC LIMIT 1"#,
        )
        .bind(owner_id)
        .bind(scenario.id)
        .fetch_optional(pool)
        .await?;
        items.push(json!({
            "scenario": scenario_json(&scenario),
            "latest_run": run.as_ref().map(run_json),
        }));
    }
    let total = items.len();
    Ok(json!({"items": items, "total": total, "limit": 50, "offset": 0}))
}

/// Get one scenario and run history.
pub async fn get_scenario(
    pool: &PgPool,
    owner_id: &str,
    scenario_id: Uuid,
    run_version: Option<i32>,
) -> TaxResult<Value> {
    let scenario = sqlx::query_as::<_, TaxForecastScenario>(
        r#"SELECT id, owner_id, household_id, tax_year, name, horizon_years, base_return_version_id,
                  assumptions, status, created_by, created_at, updated_at
           FROM tax_forecast_scenarios WHERE id=$1 AND owner_id=$2"#,
    )
    .bind(scenario_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| TaxError::NotFound("forecast scenario not found".to_string()))?;
    let runs = sqlx::query_as::<_, TaxForecastRun>(
        r#"SELECT id, owner_id, scenario_id, run_version, horizon_start_year, horizon_end_year,
                  rule_version, rule_provisional, input_fingerprint, result, computed_at
           FROM tax_forecast_runs
           WHERE owner_id=$1 AND scenario_id=$2 AND ($3::int IS NULL OR run_version=$3)
           ORDER BY run_version DESC"#,
    )
    .bind(owner_id)
    .bind(scenario_id)
    .bind(run_version)
    .fetch_all(pool)
    .await?;
    let latest = runs.first().map(run_json);
    Ok(json!({
        "scenario": scenario_json(&scenario),
        "latest_run": latest,
        "runs": runs.iter().map(run_json).collect::<Vec<_>>(),
    }))
}

/// Update a scenario and append a new run.
pub async fn update_scenario(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    scenario_id: Uuid,
    update: &ForecastScenarioUpdate,
) -> TaxResult<Value> {
    let scenario = sqlx::query_as::<_, TaxForecastScenario>(
        r#"SELECT id, owner_id, household_id, tax_year, name, horizon_years, base_return_version_id,
                  assumptions, status, created_by, created_at, updated_at
           FROM tax_forecast_scenarios WHERE id=$1 AND owner_id=$2"#,
    )
    .bind(scenario_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| TaxError::NotFound("forecast scenario not found".to_string()))?;
    if scenario.status == "archived" {
        return Err(TaxError::Conflict(
            "archived scenarios cannot be updated".to_string(),
        ));
    }
    let assumptions = match &update.assumptions {
        Some(raw) => parse_assumptions(scenario.tax_year, raw)?,
        None => parse_stored_assumptions(scenario.tax_year, &scenario.assumptions)?,
    };
    let name = update
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(&scenario.name)
        .to_string();
    let assumptions_json = Value::Array(
        assumptions
            .iter()
            .map(|a| {
                json!({
                    "tax_year": a.tax_year,
                    "key": a.key,
                    "low": format!("{:.2}", a.low),
                    "expected": format!("{:.2}", a.expected),
                    "high": format!("{:.2}", a.high),
                    "source": a.source,
                    "note": a.note,
                })
            })
            .collect(),
    );
    let updated = sqlx::query_as::<_, TaxForecastScenario>(
        r#"UPDATE tax_forecast_scenarios SET name=$3, assumptions=$4, updated_at=NOW()
           WHERE id=$1 AND owner_id=$2
           RETURNING id, owner_id, household_id, tax_year, name, horizon_years, base_return_version_id,
                     assumptions, status, created_by, created_at, updated_at"#,
    )
    .bind(scenario_id)
    .bind(owner_id)
    .bind(&name)
    .bind(&assumptions_json)
    .fetch_one(pool)
    .await
    .map_err(|error| {
        if let sqlx::Error::Database(db) = &error
            && (db.code().as_deref() == Some("23505")
                || db.constraint().is_some_and(|c| c.contains("unique")))
            {
                return TaxError::Conflict("scenario name already exists for this year".to_string());
            }
        TaxError::Database(error)
    })?;
    let previous_run = sqlx::query_as::<_, TaxForecastRun>(
        r#"SELECT id, owner_id, scenario_id, run_version, horizon_start_year, horizon_end_year,
                  rule_version, rule_provisional, input_fingerprint, result, computed_at
           FROM tax_forecast_runs WHERE owner_id=$1 AND scenario_id=$2
           ORDER BY run_version DESC LIMIT 1"#,
    )
    .bind(owner_id)
    .bind(scenario_id)
    .fetch_optional(pool)
    .await?;
    let run = insert_run(
        pool,
        owner_id,
        scenario_id,
        updated.tax_year,
        &assumptions,
        previous_run.as_ref(),
    )
    .await?;
    append_audit_event(
        pool,
        owner_id,
        Some(updated.household_id),
        actor_id,
        "forecast_run",
        "forecast_run",
        Some(run.id),
        "Forecast scenario updated",
        json!({"scenario_id": scenario_id, "run_version": run.run_version}),
    )
    .await?;
    Ok(json!({
        "scenario": scenario_json(&updated),
        "latest_run": run_json(&run),
        "runs": [run_json(&run)],
    }))
}

fn parse_stored_assumptions(start_year: i32, raw: &Value) -> TaxResult<Vec<Assumption>> {
    let arr = raw.as_array().cloned().unwrap_or_default();
    parse_assumptions(start_year, &arr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_assumption_ranges_and_years() {
        let bad_range = vec![json!({
            "tax_year": 2026, "key": "wages_tips", "low": "100", "expected": "50", "high": "200", "source": "assumption"
        })];
        assert!(parse_assumptions(2026, &bad_range).is_err());
        let bad_year = vec![json!({
            "tax_year": 2032, "key": "wages_tips", "low": "100", "expected": "150", "high": "200", "source": "assumption"
        })];
        assert!(parse_assumptions(2026, &bad_year).is_err());
        let ok = vec![json!({
            "tax_year": 2026, "key": "wages_tips", "low": "100", "expected": "150", "high": "200", "source": "assumption"
        })];
        let parsed = parse_assumptions(2026, &ok).expect("parse");
        assert_eq!(parsed.len(), 1);
    }

    #[tokio::test]
    async fn rejects_invalid_assumption_payloads() {
        let cases = [
            json!({"tax_year": 2031, "key": "wages_tips", "low": "1", "expected": "1", "high": "1"}),
            json!({"tax_year": 2026, "low": "1", "expected": "1", "high": "1"}),
            json!({"tax_year": 2026, "key": "bogus_key", "low": "1", "expected": "1", "high": "1"}),
            json!({"tax_year": 2026, "key": "wages_tips", "expected": "1", "high": "1"}),
            json!({"tax_year": 2026, "key": "wages_tips", "low": "bad", "expected": "1", "high": "1"}),
            json!({"tax_year": 2026, "key": "wages_tips", "low": true, "expected": "1", "high": "1"}),
            json!({"tax_year": 2026, "key": "wages_tips", "low": "2", "expected": "1", "high": "3"}),
            json!({"tax_year": 2026, "key": "wages_tips", "low": "-1", "expected": "1", "high": "3"}),
            json!({"tax_year": 2026, "key": "wages_tips", "low": "1", "expected": "1", "high": "1", "source": "guess"}),
        ];
        for case in cases {
            assert!(
                matches!(
                    parse_assumptions(2026, &[case]),
                    Err(TaxError::Validation(_))
                ),
                "expected validation error"
            );
        }
        let numeric = json!({
            "tax_year": 2026, "key": "wages_tips", "low": 100, "expected": 150, "high": 200,
            "source": "actual", "note": "verified"
        });
        let parsed = parse_assumptions(2026, &[numeric]).expect("numeric assumption");
        assert_eq!(parsed[0].low, Decimal::from(100));
        assert_eq!(parsed[0].note.as_deref(), Some("verified"));
        let stored = parse_stored_assumptions(
            2026,
            &json!([{"tax_year": 2026, "key": "wages_tips", "low": "1", "expected": "2", "high": "3"}]),
        )
        .expect("stored assumptions");
        assert_eq!(stored.len(), 1);
        assert!(
            parse_stored_assumptions(2026, &json!({}))
                .expect("default")
                .is_empty()
        );
    }

    #[test]
    fn apply_assumptions_adjusts_existing_k1_and_quarterly_statuses() {
        let mut inputs = TaxInputs::new(2026, "mfj", 0);
        inputs.partnership_ordinary = Decimal::from(100);
        inputs.partnership_rental = Decimal::from(20);
        inputs.partnership_other = Decimal::from(10);
        let assumption = Assumption {
            tax_year: 2026,
            key: "k1_income".to_string(),
            low: Decimal::from(150),
            expected: Decimal::from(150),
            high: Decimal::from(150),
            source: "assumption".to_string(),
            note: None,
        };
        apply_assumptions(&mut inputs, &[assumption], 2026, "expected", "federal");
        assert_eq!(inputs.partnership_ordinary, Decimal::from(120));

        let mut paid = TaxInputs::new(2026, "mfj", 0);
        paid.wages = Decimal::from(100_000);
        paid.withholding = Decimal::from(20_000);
        let paid_calc = calculate("federal", &paid).expect("calc");
        let (_, not_applicable) = quarterly_estimates(&paid_calc, Decimal::ZERO);
        assert_eq!(not_applicable["status"], "not_applicable");
        let (_, met) = quarterly_estimates(&paid_calc, Decimal::from(100));
        assert_eq!(met["status"], "met");

        let mut unpaid = TaxInputs::new(2026, "mfj", 0);
        unpaid.wages = Decimal::from(100_000);
        let unpaid_calc = calculate("federal", &unpaid).expect("calc");
        let (_, below) = quarterly_estimates(&unpaid_calc, Decimal::from(1_000_000));
        assert_eq!(below["status"], "below_safe_harbor");
        assert_eq!(humanize("wages__tips"), "Wages  Tips");
    }

    #[tokio::test]
    async fn rejects_out_of_range_years_and_invalid_scenario_names_before_db() {
        let pool = PgPool::connect_lazy("postgres://unused/unused").expect("lazy pool");
        let err = compute_run(&pool, "owner", "actor", 1999, &[], None)
            .await
            .expect_err("invalid year");
        assert!(matches!(err, TaxError::Validation(_)));

        let request = ForecastScenarioRequest {
            tax_year: 2026,
            name: "   ".to_string(),
            horizon_years: Some(5),
            base_return_version_id: None,
            assumptions: Vec::new(),
        };
        let err = create_scenario(&pool, "owner", "actor", &request)
            .await
            .expect_err("blank name");
        assert!(matches!(err, TaxError::Validation(_)));

        let bad_horizon = ForecastScenarioRequest {
            name: "Base".to_string(),
            horizon_years: Some(4),
            ..request
        };
        let err = create_scenario(&pool, "owner", "actor", &bad_horizon)
            .await
            .expect_err("bad horizon");
        assert!(matches!(err, TaxError::Validation(_)));
    }
}
