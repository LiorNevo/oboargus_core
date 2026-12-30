//! Carryforward extraction, usage, and multi-year roll-forward.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::tax::calc::TaxInputs;
use crate::tax::error::TaxResult;
use crate::tax::model::TaxCarryforward;

fn positive(value: Decimal) -> Decimal {
    if value > Decimal::ZERO {
        value
    } else {
        Decimal::ZERO
    }
}

/// One carryforward balance in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarryforwardEntry {
    pub carryforward_type: String,
    pub origin_tax_year: i32,
    pub amount_generated: Decimal,
    pub amount_used: Decimal,
    pub amount_remaining: Decimal,
    pub expires_after_year: Option<i32>,
    pub source_return_version_id: Option<Uuid>,
    pub note: Option<String>,
}

impl CarryforwardEntry {
    /// Build an entry with invariant `remaining = generated - used`.
    pub fn new(
        carryforward_type: impl Into<String>,
        origin_tax_year: i32,
        amount_generated: Decimal,
        expires_after_year: Option<i32>,
    ) -> Self {
        let remaining = positive(amount_generated);
        Self {
            carryforward_type: carryforward_type.into(),
            origin_tax_year,
            amount_generated: remaining,
            amount_used: Decimal::ZERO,
            amount_remaining: remaining,
            expires_after_year,
            source_return_version_id: None,
            note: None,
        }
    }

    /// Use up to `amount` from this entry and return the used amount.
    pub fn use_amount(&mut self, amount: Decimal) -> Decimal {
        let used = positive(amount).min(self.amount_remaining);
        self.amount_used += used;
        self.amount_remaining -= used;
        used
    }
}

/// Ordered ledger of carryforward entries.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CarryforwardState {
    pub entries: Vec<CarryforwardEntry>,
}

impl CarryforwardState {
    /// Sum of remaining balances by type.
    pub fn remaining_by_type(&self) -> BTreeMap<String, Decimal> {
        let mut map = BTreeMap::new();
        for entry in &self.entries {
            *map.entry(entry.carryforward_type.clone())
                .or_insert(Decimal::ZERO) += entry.amount_remaining;
        }
        map
    }

    /// Use `amount` from entries of `kind`, oldest origin year first.
    pub fn use_type(&mut self, kind: &str, amount: Decimal) -> Decimal {
        let mut remaining_to_use = positive(amount);
        let mut used_total = Decimal::ZERO;
        let mut order: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.carryforward_type == kind)
            .map(|(index, _)| index)
            .collect();
        order.sort_by_key(|index| self.entries[*index].origin_tax_year);
        for index in order {
            if remaining_to_use <= Decimal::ZERO {
                break;
            }
            let used = self.entries[index].use_amount(remaining_to_use);
            remaining_to_use -= used;
            used_total += used;
        }
        used_total
    }

    /// Convert to legacy TaxInputs carryforward fields for one year.
    pub fn apply_to_inputs(&mut self, inputs: &mut TaxInputs) -> BTreeMap<String, Decimal> {
        let before = self.remaining_by_type();
        // Capital loss absorbs positive net capital gains first.
        if inputs.capital_gains_net > Decimal::ZERO {
            let used = self.use_type("capital_loss", inputs.capital_gains_net);
            inputs.realized_capital_gains = inputs.capital_gains_net;
            inputs.capital_gains_net -= used;
        }
        // Suspended basis/at-risk losses absorb positive partnership income.
        let partnership_income = positive(
            inputs.partnership_ordinary + inputs.partnership_rental + inputs.partnership_other,
        );
        if partnership_income > Decimal::ZERO {
            let mut used = self.use_type("basis_loss", partnership_income);
            if used < partnership_income {
                used += self.use_type("at_risk_loss", partnership_income - used);
            }
            if used > Decimal::ZERO {
                // Reduce partnership ordinary first to preserve non-negativity.
                let reduction = used.min(inputs.partnership_ordinary.max(Decimal::ZERO));
                inputs.partnership_ordinary -= reduction;
                let rest = used - reduction;
                if rest > Decimal::ZERO {
                    let rental_reduction = rest.min(inputs.partnership_rental.max(Decimal::ZERO));
                    inputs.partnership_rental -= rental_reduction;
                    let remaining = rest - rental_reduction;
                    if remaining > Decimal::ZERO {
                        inputs.partnership_other -= remaining;
                    }
                }
            }
        }
        inputs.capital_loss_carryforward =
            before.get("capital_loss").copied().unwrap_or(Decimal::ZERO);
        inputs.foreign_tax_credit_carryforward = before
            .get("foreign_tax_credit")
            .copied()
            .unwrap_or(Decimal::ZERO);
        inputs.at_risk_basis_loss_carryforward =
            before.get("basis_loss").copied().unwrap_or(Decimal::ZERO)
                + before.get("at_risk_loss").copied().unwrap_or(Decimal::ZERO);
        before
    }
}

/// Build a ledger from persisted carryforward rows (dropping expired entries).
pub fn state_from_rows(rows: &[TaxCarryforward], tax_year: i32) -> CarryforwardState {
    let entries = rows
        .iter()
        .filter(|row| row.amount_remaining > Decimal::ZERO)
        .filter(|row| {
            row.expires_after_year
                .map(|expiry| tax_year <= expiry)
                .unwrap_or(true)
        })
        .map(|row| CarryforwardEntry {
            carryforward_type: row.carryforward_type.clone(),
            origin_tax_year: row.origin_tax_year,
            amount_generated: row.amount_generated,
            amount_used: row.amount_used,
            amount_remaining: row.amount_remaining,
            expires_after_year: row.expires_after_year,
            source_return_version_id: row.source_return_version_id,
            note: row.note.clone(),
        })
        .collect();
    CarryforwardState { entries }
}

/// Load active carryforwards for a household/jurisdiction.
pub async fn load_carryforwards(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    jurisdiction: &str,
    tax_year: i32,
) -> TaxResult<Vec<TaxCarryforward>> {
    let rows = sqlx::query_as::<_, TaxCarryforward>(
        r#"SELECT id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
                  source_return_version_id, amount_generated, amount_used, amount_remaining,
                  expires_after_year, note, created_at, updated_at
           FROM tax_carryforwards
           WHERE owner_id = $1 AND household_id = $2 AND jurisdiction = $3
             AND amount_remaining > 0
             AND origin_tax_year < $4
             AND (expires_after_year IS NULL OR expires_after_year >= $4)
           ORDER BY carryforward_type, origin_tax_year"#,
    )
    .bind(owner_id)
    .bind(household_id)
    .bind(jurisdiction)
    .bind(tax_year)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Insert or update a carryforward balance by type/origin year.
pub async fn upsert_carryforward(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    jurisdiction: &str,
    entry: &CarryforwardEntry,
) -> TaxResult<TaxCarryforward> {
    let existing: Option<TaxCarryforward> = sqlx::query_as(
        r#"SELECT id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
                  source_return_version_id, amount_generated, amount_used, amount_remaining,
                  expires_after_year, note, created_at, updated_at
           FROM tax_carryforwards
           WHERE owner_id = $1 AND household_id = $2 AND jurisdiction = $3
             AND carryforward_type = $4 AND origin_tax_year = $5"#,
    )
    .bind(owner_id)
    .bind(household_id)
    .bind(jurisdiction)
    .bind(&entry.carryforward_type)
    .bind(entry.origin_tax_year)
    .fetch_optional(pool)
    .await?;
    if let Some(mut row) = existing {
        row.amount_generated = entry.amount_generated;
        row.amount_used = entry.amount_used;
        row.amount_remaining = entry.amount_remaining;
        row.expires_after_year = entry.expires_after_year;
        row.source_return_version_id = entry.source_return_version_id;
        row.note = entry.note.clone();
        let updated = sqlx::query_as::<_, TaxCarryforward>(
            r#"UPDATE tax_carryforwards
               SET amount_generated = $2, amount_used = $3, amount_remaining = $4,
                   expires_after_year = $5, source_return_version_id = $6, note = $7,
                   updated_at = $8
               WHERE id = $1
               RETURNING id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
                         source_return_version_id, amount_generated, amount_used, amount_remaining,
                         expires_after_year, note, created_at, updated_at"#,
        )
        .bind(row.id)
        .bind(row.amount_generated)
        .bind(row.amount_used)
        .bind(row.amount_remaining)
        .bind(row.expires_after_year)
        .bind(row.source_return_version_id)
        .bind(&row.note)
        .bind(Utc::now())
        .fetch_one(pool)
        .await?;
        return Ok(updated);
    }
    let row = sqlx::query_as::<_, TaxCarryforward>(
        r#"INSERT INTO tax_carryforwards
              (id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
               source_return_version_id, amount_generated, amount_used, amount_remaining,
               expires_after_year, note, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,NOW(),NOW())
           RETURNING id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
                     source_return_version_id, amount_generated, amount_used, amount_remaining,
                     expires_after_year, note, created_at, updated_at"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(household_id)
    .bind(jurisdiction)
    .bind(&entry.carryforward_type)
    .bind(entry.origin_tax_year)
    .bind(entry.source_return_version_id)
    .bind(entry.amount_generated)
    .bind(entry.amount_used)
    .bind(entry.amount_remaining)
    .bind(entry.expires_after_year)
    .bind(&entry.note)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

#[allow(dead_code)]
fn _timestamp_type_anchor(_: DateTime<Utc>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capital_loss_consumes_gain_oldest_first() {
        let mut state = CarryforwardState::default();
        state.entries.push(CarryforwardEntry::new(
            "capital_loss",
            2023,
            Decimal::from(1000),
            None,
        ));
        state.entries.push(CarryforwardEntry::new(
            "capital_loss",
            2024,
            Decimal::from(500),
            None,
        ));
        let mut inputs = TaxInputs::new(2026, "mfj", 0);
        inputs.capital_gains_net = Decimal::from(1200);
        state.apply_to_inputs(&mut inputs);
        assert_eq!(inputs.capital_gains_net, Decimal::ZERO);
        assert_eq!(state.entries[0].amount_remaining, Decimal::ZERO);
        assert_eq!(state.entries[1].amount_remaining, Decimal::from(300));
    }

    #[test]
    fn basis_loss_offsets_partnership_income() {
        let mut state = CarryforwardState::default();
        state.entries.push(CarryforwardEntry::new(
            "basis_loss",
            2024,
            Decimal::from(400),
            None,
        ));
        let mut inputs = TaxInputs::new(2026, "mfj", 0);
        inputs.partnership_ordinary = Decimal::from(1000);
        state.apply_to_inputs(&mut inputs);
        assert_eq!(inputs.partnership_ordinary, Decimal::from(600));
    }

    #[test]
    fn use_type_stops_after_amount_consumed() {
        let mut state = CarryforwardState {
            entries: vec![
                CarryforwardEntry::new("capital_loss", 2022, Decimal::from(100), None),
                CarryforwardEntry::new("capital_loss", 2023, Decimal::from(100), None),
            ],
        };
        assert_eq!(
            state.use_type("capital_loss", Decimal::from(100)),
            Decimal::from(100)
        );
        assert_eq!(state.entries[0].amount_remaining, Decimal::ZERO);
        assert_eq!(state.entries[1].amount_remaining, Decimal::from(100));
        assert_eq!(state.use_type("missing", Decimal::from(10)), Decimal::ZERO);
    }

    #[test]
    fn apply_to_inputs_reduces_rental_and_other_partnership_income() {
        let mut state = CarryforwardState {
            entries: vec![
                CarryforwardEntry::new("basis_loss", 2022, Decimal::from(100), None),
                CarryforwardEntry::new("at_risk_loss", 2023, Decimal::from(100), None),
            ],
        };
        let mut inputs = TaxInputs::new(2026, "mfj", 0);
        inputs.partnership_ordinary = Decimal::from(20);
        inputs.partnership_rental = Decimal::from(50);
        inputs.partnership_other = Decimal::from(100);
        inputs.capital_gains_net = Decimal::from(30);
        let before = state.apply_to_inputs(&mut inputs);
        assert_eq!(before["basis_loss"], Decimal::from(100));
        assert_eq!(inputs.partnership_ordinary, Decimal::ZERO);
        assert_eq!(inputs.partnership_rental, Decimal::ZERO);
        assert_eq!(inputs.partnership_other, Decimal::ZERO);
        assert_eq!(inputs.capital_loss_carryforward, Decimal::ZERO);
        assert_eq!(inputs.at_risk_basis_loss_carryforward, Decimal::from(200));
    }

    #[test]
    fn state_from_rows_drops_zero_and_expired_balances() {
        let now = Utc::now();
        let row = |kind: &str, expiry: Option<i32>, remaining: Decimal| TaxCarryforward {
            id: Uuid::new_v4(),
            owner_id: "owner".to_string(),
            household_id: Uuid::nil(),
            jurisdiction: "federal".to_string(),
            carryforward_type: kind.to_string(),
            origin_tax_year: 2022,
            source_return_version_id: None,
            amount_generated: remaining,
            amount_used: Decimal::ZERO,
            amount_remaining: remaining,
            expires_after_year: expiry,
            note: None,
            created_at: now,
            updated_at: now,
        };
        let rows = vec![
            row("capital_loss", Some(2024), Decimal::from(10)),
            row("capital_loss", None, Decimal::ZERO),
            row("foreign_tax_credit", Some(2030), Decimal::from(5)),
            row("foreign_tax_credit", None, Decimal::from(7)),
        ];
        let state = state_from_rows(&rows, 2025);
        assert_eq!(state.entries.len(), 2);
        let totals = state.remaining_by_type();
        assert_eq!(totals["foreign_tax_credit"], Decimal::from(12));
    }
}
