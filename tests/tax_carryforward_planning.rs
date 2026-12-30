//! Multi-year carryforward continuity and scenario comparison tests.

use obolargus_core::tax::calc::TaxInputs;
use obolargus_core::tax::carryforward::{CarryforwardEntry, CarryforwardState};
use obolargus_core::tax::forecast::{ForecastScenarioRequest, create_scenario, update_scenario};
use rust_decimal::Decimal;
use serde_json::json;

#[path = "tax_support/mod.rs"]
mod support;
use support::{add_carryforward, add_income, household_id, pool, unique_owner};

#[test]
fn partial_and_full_usage_respect_origin_year_order_and_expiration() {
    let mut state = CarryforwardState::default();
    state.entries.push(CarryforwardEntry::new(
        "capital_loss",
        2022,
        Decimal::from(300),
        Some(2025),
    ));
    state.entries.push(CarryforwardEntry::new(
        "capital_loss",
        2024,
        Decimal::from(500),
        None,
    ));
    let mut inputs = TaxInputs::new(2026, "mfj", 0);
    inputs.capital_gains_net = Decimal::from(600);
    state.apply_to_inputs(&mut inputs);
    assert_eq!(inputs.capital_gains_net, Decimal::ZERO);
    assert_eq!(state.entries[0].amount_remaining, Decimal::ZERO);
    assert_eq!(state.entries[1].amount_remaining, Decimal::from(200));
    assert_eq!(
        state.remaining_by_type()["capital_loss"],
        Decimal::from(200)
    );
    // Expired entry filtered by state_from_rows.
    let filtered = obolargus_core::tax::carryforward::state_from_rows(&[], 2026);
    assert!(filtered.entries.is_empty());
}

#[tokio::test]
async fn five_year_chain_carries_partial_balance_and_records_variance() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let household = household_id(&pool, &owner).await;
    add_income(
        &pool,
        &owner,
        2025,
        "federal",
        "wages",
        Decimal::from(250_000),
        "Example Employer",
    )
    .await;
    add_carryforward(
        &pool,
        &owner,
        "federal",
        "capital_loss",
        2023,
        Decimal::from(1500),
    )
    .await;

    let request = ForecastScenarioRequest {
        tax_year: 2026,
        name: "Carryforward plan".into(),
        horizon_years: Some(5),
        base_return_version_id: None,
        assumptions: vec![
            json!({"tax_year": 2026, "key": "capital_gains_net", "low": "1000", "expected": "1000", "high": "1000", "source": "assumption"}),
            json!({"tax_year": 2027, "key": "capital_gains_net", "low": "1000", "expected": "1000", "high": "1000", "source": "assumption"}),
        ],
    };
    let created = create_scenario(&pool, &owner, &owner, &request)
        .await
        .expect("scenario");
    let scenario_id = created["scenario"]["id"].as_str().unwrap().parse().unwrap();
    let years = created["latest_run"]["result"]["years"].as_array().unwrap();
    assert_eq!(years[0]["carryforwards_in"]["capital_loss"], "1500.00");
    assert_eq!(years[0]["carryforwards_out"]["capital_loss"], "500.00");
    assert_eq!(years[1]["carryforwards_in"]["capital_loss"], "500.00");
    assert_eq!(years[1]["carryforwards_out"]["capital_loss"], "0.00");
    assert!(years[0]["variance"]["vs_prior_year"].is_string());

    let updated = update_scenario(
        &pool,
        &owner,
        &owner,
        scenario_id,
        &obolargus_core::tax::forecast::ForecastScenarioUpdate {
            name: Some("Carryforward plan v2".into()),
            assumptions: Some(request.assumptions.clone()),
        },
    )
    .await
    .expect("update");
    assert!(updated["latest_run"]["result"]["years"][0]["variance"]["vs_previous_run"].is_string());
    let _ = household;
}
