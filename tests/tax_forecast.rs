//! Five-year tax forecast scenario tests.

use rust_decimal::Decimal;
use serde_json::json;

use obolargus_core::tax::forecast::{
    ForecastScenarioRequest, ForecastScenarioUpdate, create_scenario, get_scenario, list_scenarios,
    parse_assumptions, update_scenario,
};
use obolargus_core::tax::intake::upload_pay_slip;

#[path = "tax_support/mod.rs"]
mod support;
use support::{add_carryforward, add_income, add_payment, pool, runtime, unique_owner};

#[test]
fn assumptions_validate_ranges_years_and_keys() {
    let ok = parse_assumptions(
        2026,
        &[json!({
            "tax_year": 2026,
            "key": "wages_tips",
            "low": "100",
            "expected": "150",
            "high": "200",
            "source": "assumption"
        })],
    )
    .expect("valid");
    assert_eq!(ok.len(), 1);
    assert!(parse_assumptions(
        2026,
        &[json!({"tax_year": 2032, "key": "wages_tips", "low": "1", "expected": "2", "high": "3", "source": "assumption"})]
    )
    .is_err());
    assert!(parse_assumptions(
        2026,
        &[json!({"tax_year": 2026, "key": "unknown_key", "low": "1", "expected": "2", "high": "3", "source": "assumption"})]
    )
    .is_err());
    assert!(parse_assumptions(
        2026,
        &[json!({"tax_year": 2026, "key": "wages_tips", "low": "5", "expected": "2", "high": "3", "source": "assumption"})]
    )
    .is_err());
    assert!(parse_assumptions(
        2026,
        &[json!({"tax_year": 2026, "key": "wages_tips", "low": "-1", "expected": "2", "high": "3", "source": "assumption"})]
    )
    .is_err());
}

#[tokio::test]
async fn five_year_forecast_chain_versions_and_carryforwards() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    add_income(
        &pool,
        &owner,
        2025,
        "federal",
        "wages",
        Decimal::from(300_000),
        "Example Employer",
    )
    .await;
    add_income(
        &pool,
        &owner,
        2025,
        "federal",
        "interest",
        Decimal::from(5_000),
        "Example Broker",
    )
    .await;
    add_payment(
        &pool,
        &owner,
        2026,
        "federal",
        "withholding",
        Decimal::from(20_000),
    )
    .await;
    add_payment(
        &pool,
        &owner,
        2026,
        "NY",
        "withholding",
        Decimal::from(10_000),
    )
    .await;
    add_carryforward(
        &pool,
        &owner,
        "federal",
        "capital_loss",
        2024,
        Decimal::from(500),
    )
    .await;

    let request = ForecastScenarioRequest {
        tax_year: 2026,
        name: "Base plan".to_string(),
        horizon_years: None,
        base_return_version_id: None,
        assumptions: vec![
            json!({"tax_year": 2026, "key": "wages_tips", "low": "500000", "expected": "600000", "high": "700000", "source": "assumption"}),
            json!({"tax_year": 2026, "key": "k1_income", "low": "50000", "expected": "100000", "high": "150000", "source": "assumption"}),
            json!({"tax_year": 2026, "key": "capital_gains_net", "low": "0", "expected": "1000", "high": "2000", "source": "assumption"}),
            json!({"tax_year": 2029, "key": "capital_gains_net", "low": "0", "expected": "250000", "high": "250000", "source": "assumption"}),
        ],
    };
    let created = create_scenario(&pool, &owner, &owner, &request)
        .await
        .expect("create");
    let years = created["latest_run"]["result"]["years"]
        .as_array()
        .expect("years");
    assert_eq!(years.len(), 5);
    assert_eq!(created["latest_run"]["horizon_start_year"], 2026);
    assert_eq!(created["latest_run"]["horizon_end_year"], 2030);
    assert_eq!(created["latest_run"]["rule_provisional"], true);
    assert_eq!(years[0]["tax_year"], 2026);
    assert!(
        years
            .iter()
            .all(|y| y["federal"]["range"]["low_tax"].is_string())
    );
    assert!(
        years
            .iter()
            .all(|y| y["ny"]["expected"]["total_tax"].is_string())
    );
    // Carryforward enters 2026 and is consumed by the 2026 gain.
    assert_eq!(years[0]["carryforwards_in"]["capital_loss"], "500.00");
    assert_eq!(years[0]["carryforwards_out"]["capital_loss"], "0.00");
    // Quarterly estimates and safe harbor exist.
    assert_eq!(
        years[0]["quarterly_estimates"]["federal"]
            .as_array()
            .map(Vec::len),
        Some(4)
    );
    assert!(
        created["latest_run"]["result"]["safe_harbor"]["2026"]["federal"]["status"].is_string()
    );
    assert!(
        created["latest_run"]["result"]["assumption_labels"]
            .as_array()
            .is_some()
    );

    // Duplicate name conflicts.
    let duplicate = create_scenario(&pool, &owner, &owner, &request).await;
    assert!(duplicate.is_err());

    // Non-five-year horizon rejected.
    let bad_horizon = ForecastScenarioRequest {
        horizon_years: Some(3),
        ..request.clone()
    };
    assert!(
        create_scenario(&pool, &owner, &owner, &bad_horizon)
            .await
            .is_err()
    );

    // Update appends immutable run.
    let updated = update_scenario(
        &pool,
        &owner,
        &owner,
        created["scenario"]["id"].as_str().unwrap().parse().unwrap(),
        &ForecastScenarioUpdate {
            name: Some("Upside case".to_string()),
            assumptions: Some(vec![json!({
                "tax_year": 2026,
                "key": "wages_tips",
                "low": "600000",
                "expected": "750000",
                "high": "900000",
                "source": "assumption"
            })]),
        },
    )
    .await
    .expect("update");
    assert_eq!(updated["latest_run"]["run_version"], 2);
    assert!(
        updated["latest_run"]["result"]["years"][0]["federal"]["expected"]["total_tax"]
            != years[0]["federal"]["expected"]["total_tax"]
    );

    let detail = get_scenario(
        &pool,
        &owner,
        created["scenario"]["id"].as_str().unwrap().parse().unwrap(),
        None,
    )
    .await
    .expect("get");
    assert_eq!(detail["runs"].as_array().map(Vec::len), Some(2));
    let list = list_scenarios(&pool, &owner, Some(2026))
        .await
        .expect("list");
    assert_eq!(list["total"], 1);
}

#[tokio::test]
async fn pay_slip_upload_feeds_current_year_forecast_inputs() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let rt = runtime(None);
    let slip = b"Employer: Example Employer\nPay Date: 12/31/2026\nGross Pay: 10,000.00\nNet Pay: 7,500.00\nFederal Income Tax Withheld: 1,500.00\nState Income Tax Withheld: 500.00\n";
    let (_, created) = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "taxpayer",
        "2026-pay-slip.txt",
        slip,
    )
    .await
    .expect("upload pay slip");
    assert!(created);
    let request = ForecastScenarioRequest {
        tax_year: 2026,
        name: "Pay slip actuals".to_string(),
        horizon_years: None,
        base_return_version_id: None,
        assumptions: Vec::new(),
    };
    let scenario = create_scenario(&pool, &owner, &owner, &request)
        .await
        .expect("create scenario");
    let year = &scenario["latest_run"]["result"]["years"][0];
    assert_eq!(year["federal"]["expected"]["gross_income"], "10000.00");
    assert_eq!(year["federal"]["expected"]["payments"], "1500.00");
    assert_eq!(year["ny"]["expected"]["gross_income"], "10000.00");
    assert_eq!(year["ny"]["expected"]["payments"], "500.00");

    // A later slip is picked up when the scenario is updated and appended.
    let second = b"Employer: Example Employer\nPay Date: 12/31/2026\nGross Pay: 2,500.00\nFederal Income Tax Withheld: 300.00\nState Income Tax Withheld: 100.00\n";
    upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "spouse",
        "2026-12-31-pay-slip-spouse.txt",
        second,
    )
    .await
    .expect("upload second slip");
    let updated = update_scenario(
        &pool,
        &owner,
        &owner,
        scenario["scenario"]["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap(),
        &ForecastScenarioUpdate {
            name: None,
            assumptions: None,
        },
    )
    .await
    .expect("update scenario");
    let updated_year = &updated["latest_run"]["result"]["years"][0];
    assert_eq!(
        updated_year["federal"]["expected"]["gross_income"],
        "12500.00"
    );
    assert_eq!(updated_year["federal"]["expected"]["payments"], "1800.00");
    assert_eq!(updated_year["ny"]["expected"]["payments"], "600.00");
}
