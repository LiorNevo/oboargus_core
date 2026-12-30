//! Shared support for tax Postgres integration tests.

#![allow(dead_code)]

use std::sync::Arc;

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::imports::storage::StorageConfig;
use obolargus_core::tax::intake::{TaxRuntime, ensure_household};
use obolargus_core::tax::ocr::FakeOcrEngine;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    Some(pool)
}

pub fn storage() -> StorageConfig {
    let (identity, recipient) = package::keygen();
    StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec![
            "application/pdf".to_string(),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string(),
            "application/vnd.ms-excel".to_string(),
            "text/csv".to_string(),
            "text/plain".to_string(),
            "image/png".to_string(),
            "image/jpeg".to_string(),
        ],
        ..StorageConfig::default()
    }
}

pub fn runtime(ocr_text: Option<&str>) -> TaxRuntime {
    let ocr = match ocr_text {
        Some(text) => Arc::new(FakeOcrEngine::with_text(text)),
        None => Arc::new(FakeOcrEngine::default()),
    };
    TaxRuntime {
        storage: storage(),
        ocr,
    }
}

pub fn unique_owner() -> String {
    format!("tax-test-{}", Uuid::new_v4())
}

pub async fn household_id(pool: &PgPool, owner: &str) -> Uuid {
    ensure_household(pool, owner).await.expect("household").id
}

pub async fn add_income(
    pool: &PgPool,
    owner: &str,
    tax_year: i32,
    jurisdiction: &str,
    category: &str,
    amount: Decimal,
    payer: &str,
) {
    let household = household_id(pool, owner).await;
    sqlx::query(
        r#"INSERT INTO tax_income_items
              (id, owner_id, household_id, tax_year, jurisdiction, category, payer_or_entity,
               amount, currency, occurrence, source_kind, status, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'USD',0,'extracted','active',NOW(),NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(household)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(category)
    .bind(payer)
    .bind(amount)
    .execute(pool)
    .await
    .expect("insert income");
}

pub async fn add_payment(
    pool: &PgPool,
    owner: &str,
    tax_year: i32,
    jurisdiction: &str,
    payment_type: &str,
    amount: Decimal,
) {
    let household = household_id(pool, owner).await;
    sqlx::query(
        r#"INSERT INTO tax_payments
              (id, owner_id, household_id, tax_year, jurisdiction, payment_type, payer_or_source,
               amount, status, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,'test employer',$7,'active',NOW(),NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(household)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(payment_type)
    .bind(amount)
    .execute(pool)
    .await
    .expect("insert payment");
}

pub async fn add_carryforward(
    pool: &PgPool,
    owner: &str,
    jurisdiction: &str,
    kind: &str,
    origin_year: i32,
    amount: Decimal,
) {
    let household = household_id(pool, owner).await;
    sqlx::query(
        r#"INSERT INTO tax_carryforwards
              (id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
               amount_generated, amount_used, amount_remaining, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,0,$7,NOW(),NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(household)
    .bind(jurisdiction)
    .bind(kind)
    .bind(origin_year)
    .bind(amount)
    .execute(pool)
    .await
    .expect("insert carryforward");
}
