//! Deterministic seed package generation from an approved dataset.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::bx_wealth::corpus::hash_file;
use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::id::{BX_WEALTH_OWNER_SENTINEL, BxId};
use crate::bx_wealth::migrations::package::{
    DocumentEntry, EncryptionInfo, Manifest, ManifestFile, create_private_dir, encrypt,
    private_file, sha256_hex,
};
use crate::bx_wealth::sql_literal;
use crate::bx_wealth::staging::{
    StagedDocument, StagedRecord, list_seed_documents, list_seed_records,
};

/// Maximum plaintext document bytes per generated seed chunk.
pub const DOCUMENT_CHUNK_BYTES: usize = 4 * 1024 * 1024;

type ApprovedRow = (
    Uuid,
    String,
    i32,
    String,
    Value,
    Value,
    DateTime<Utc>,
    String,
);

/// Generate a migration package from an approved dataset.
pub async fn generate_package(
    pool: &PgPool,
    dataset_id: Uuid,
    out_dir: &Path,
    recipient: &str,
    package_version: &str,
) -> Result<Manifest, BxWealthError> {
    let approved: Option<ApprovedRow> = sqlx::query_as(
        r#"SELECT id, owner_id, version, corpus_fingerprint, record_counts,
                      totals, approved_at, approved_by
               FROM bx_approved_datasets
               WHERE id = $1 AND dataset_kind = 'bootstrap'"#,
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await?;
    let Some((id, _owner, version, fingerprint, counts, totals, approved_at, approved_by)) =
        approved
    else {
        return Err(BxWealthError::DatasetNotApproved(format!(
            "dataset {dataset_id} is not approved"
        )));
    };
    let documents = list_seed_documents(pool, dataset_id).await?;
    let records = list_seed_records(pool, dataset_id).await?;

    let package_root = out_dir.join(package_version);
    let seed_dir = package_root.join("seed");
    let schema_dir = package_root.join("schema");
    create_private_dir(&package_root)?;
    create_private_dir(&seed_dir)?;
    create_private_dir(&schema_dir)?;
    create_private_dir(&seed_dir.join("documents"))?;

    let schema_bytes = copy_schema(&schema_dir)?;
    let mut files = vec![ManifestFile {
        ordinal: 0,
        kind: "schema".to_string(),
        path: "schema/0021_bx_wealth_schema.sql".to_string(),
        plaintext_sha256: sha256_hex(&schema_bytes),
        ciphertext_sha256: None,
        size_bytes: schema_bytes.len() as u64,
    }];

    let mut seed_sql = String::new();
    seed_sql.push_str("-- BX Wealth seed header\n");
    seed_sql.push_str(&format!(
        "INSERT INTO bx_approved_datasets (id, owner_id, version, corpus_fingerprint, record_counts, totals, approved_at, approved_by) \
         VALUES ({}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
        sql_literal::uuid(id),
        sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
        version,
        sql_literal::text(&fingerprint),
        sql_literal::jsonb(&counts),
        sql_literal::jsonb(&totals),
        sql_literal::text(&approved_at.to_rfc3339()),
        sql_literal::text(&approved_by),
    ));
    emit_funds(&mut seed_sql, &records);
    emit_portfolios(&mut seed_sql, &records);
    emit_assets(&mut seed_sql, &records);
    emit_documents(&mut seed_sql, dataset_id, &documents);
    emit_taxes(&mut seed_sql, dataset_id, &records);
    emit_capital_calls(&mut seed_sql, dataset_id, &records, approved_at);
    emit_contributions(&mut seed_sql, dataset_id, &records, approved_at);
    emit_distributions(&mut seed_sql, dataset_id, &records, approved_at);
    emit_distribution_withholdings(&mut seed_sql, &records);
    emit_valuations(&mut seed_sql, dataset_id, &records, approved_at);
    emit_bx_equity(&mut seed_sql, dataset_id, &records, approved_at);
    emit_reconciliations(&mut seed_sql, dataset_id, &records);

    let seed_file = write_seed_file(
        &seed_dir.join("0001_seed.sql"),
        "seed/0001_seed.sql.age",
        1,
        "seed",
        seed_sql.as_bytes(),
        recipient,
    )?;
    files.push(seed_file);

    let mut document_entries = Vec::new();
    for (index, document) in documents.iter().enumerate() {
        let path = Path::new(&document.organized_relative_path);
        let absolute = resolve_corpus_path(pool, dataset_id, path).await?;
        let bytes = fs::read(&absolute)?;
        let actual = sha256_hex(&bytes);
        if actual != document.sha256 {
            return Err(BxWealthError::ChecksumMismatch {
                subject: document.document_key.clone(),
                expected: document.sha256.clone(),
                actual,
            });
        }
        if bytes.len() as i64 != document.size_bytes {
            return Err(BxWealthError::ChecksumMismatch {
                subject: document.document_key.clone(),
                expected: document.size_bytes.to_string(),
                actual: bytes.len().to_string(),
            });
        }
        let document_uuid = BxId::from_natural_key(&document.document_key).as_uuid();
        let mut chunks = Vec::new();
        let mut emitted = 0usize;
        for (part, chunk) in bytes.chunks(DOCUMENT_CHUNK_BYTES).enumerate() {
            let sql = if part == 0 {
                format!(
                    "INSERT INTO bx_document_content (document_id, content, sha256, size_bytes, mime_type) \
                     VALUES ({}, {}, {}, {}, {}) ON CONFLICT (document_id) DO NOTHING;\n",
                    sql_literal::uuid(document_uuid),
                    sql_literal::bytea_base64(chunk),
                    sql_literal::text(&document.sha256),
                    bytes.len(),
                    sql_literal::text(&document.mime_type),
                )
            } else {
                format!(
                    "UPDATE bx_document_content SET content = content || {} \
                     WHERE document_id = {};\n",
                    sql_literal::bytea_base64(chunk),
                    sql_literal::uuid(document_uuid),
                )
            };
            emitted += chunk.len();
            let stem = format!("documents/{:04}_part{:02}", index + 1, part + 1);
            let relative = format!("seed/{stem}.sql.age");
            let file = write_seed_file(
                &seed_dir.join(format!("{stem}.sql")),
                &relative,
                10_000 + index as i32 * 100 + part as i32,
                "seed",
                sql.as_bytes(),
                recipient,
            )?;
            files.push(file.clone());
            chunks.push(file);
        }
        if emitted != bytes.len() {
            return Err(BxWealthError::ChecksumMismatch {
                subject: document.document_key.clone(),
                expected: bytes.len().to_string(),
                actual: emitted.to_string(),
            });
        }
        document_entries.push(DocumentEntry {
            document_key: document.document_key.clone(),
            sha256: document.sha256.clone(),
            size_bytes: document.size_bytes as u64,
            mime_type: document.mime_type.clone(),
            chunks,
        });
    }

    let manifest = Manifest {
        format_version: 1,
        package_version: package_version.to_string(),
        dataset_id,
        dataset_version: version,
        corpus_fingerprint: fingerprint,
        approved_at,
        approved_by,
        bootstrap_adapter_version: "1.0.0".to_string(),
        schema_version: "0021".to_string(),
        owner_sentinel: BX_WEALTH_OWNER_SENTINEL.to_string(),
        encryption: EncryptionInfo {
            format: "age".to_string(),
            recipient: recipient.to_string(),
        },
        counts,
        totals,
        files,
        documents: document_entries,
    };
    manifest.write_json(&package_root.join("manifest.json"))?;
    write_package_readme(&package_root)?;
    record_generation(pool, &manifest).await?;
    Ok(manifest)
}

async fn record_generation(pool: &PgPool, manifest: &Manifest) -> Result<(), BxWealthError> {
    let set_id =
        BxId::from_natural_key(&format!("migration-set:{}", manifest.package_version)).as_uuid();
    sqlx::query(
        r#"INSERT INTO bx_migration_sets
              (id, owner_id, dataset_id, package_version, schema_version,
               corpus_fingerprint, status, manifest, generated_at)
           VALUES ($1, $2, $3, $4, $5, $6, 'generated', $7, $8)
           ON CONFLICT (id) DO UPDATE
           SET manifest = EXCLUDED.manifest, status = 'generated',
               generated_at = EXCLUDED.generated_at"#,
    )
    .bind(set_id)
    .bind(&manifest.owner_sentinel)
    .bind(manifest.dataset_id)
    .bind(&manifest.package_version)
    .bind(&manifest.schema_version)
    .bind(&manifest.corpus_fingerprint)
    .bind(serde_json::to_value(manifest)?)
    .bind(manifest.approved_at)
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM bx_migration_files WHERE migration_set_id = $1")
        .bind(set_id)
        .execute(pool)
        .await?;
    for file in &manifest.files {
        sqlx::query(
            r#"INSERT INTO bx_migration_files
                  (migration_set_id, ordinal, kind, relative_path,
                   plaintext_sha256, ciphertext_sha256, size_bytes, status)
               VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending')"#,
        )
        .bind(set_id)
        .bind(file.ordinal)
        .bind(&file.kind)
        .bind(&file.path)
        .bind(&file.plaintext_sha256)
        .bind(&file.ciphertext_sha256)
        .bind(file.size_bytes as i64)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn copy_schema(schema_dir: &Path) -> Result<Vec<u8>, BxWealthError> {
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations/0021_bx_wealth_schema.sql");
    let bytes = fs::read(&source)?;
    let path = schema_dir.join("0021_bx_wealth_schema.sql");
    fs::write(&path, &bytes)?;
    private_file(&path)?;
    Ok(bytes)
}

fn write_package_readme(package_root: &Path) -> Result<(), BxWealthError> {
    let readme_path = package_root.join("README.md");
    fs::write(
        &readme_path,
        "# BX Wealth migration package\n\n\
         Apply with `obolargus-cli bx-wealth migrations apply --package <this-dir> --identity <age-key>`.\n\n\
         The schema copy is canonical; seed files are age-encrypted. Do not commit this directory.\n",
    )?;
    private_file(&readme_path)?;
    Ok(())
}

async fn resolve_corpus_path(
    pool: &PgPool,
    dataset_id: Uuid,
    relative: &Path,
) -> Result<PathBuf, BxWealthError> {
    // Prefer the root recorded when the dataset was imported. The environment
    // fallback keeps older packages (and the CLI default) working.
    let recorded: Option<String> = sqlx::query_scalar(
        "SELECT r.corpus_root FROM bx_import_runs r
         JOIN bx_staged_datasets d ON d.import_run_id = r.id
         WHERE d.id = $1",
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await?;
    let root = recorded
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("BX_WEALTH_CORPUS_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("BX Wealth"));
    Ok(root.join(relative))
}

fn write_seed_file(
    plaintext_path: &Path,
    relative: &str,
    ordinal: i32,
    kind: &str,
    plaintext: &[u8],
    recipient: &str,
) -> Result<ManifestFile, BxWealthError> {
    let encrypted = encrypt(plaintext, recipient)?;
    if let Some(parent) = plaintext_path.parent() {
        create_private_dir(parent)?;
    }
    let encrypted_path = PathBuf::from(format!("{}.age", plaintext_path.display()));
    fs::write(&encrypted_path, &encrypted)?;
    private_file(&encrypted_path)?;
    Ok(ManifestFile {
        ordinal,
        kind: kind.to_string(),
        path: relative.to_string(),
        plaintext_sha256: sha256_hex(plaintext),
        ciphertext_sha256: Some(sha256_hex(&encrypted)),
        size_bytes: plaintext.len() as u64,
    })
}

fn emit_funds(sql: &mut String, records: &[StagedRecord]) {
    for record in records.iter().filter(|record| record.record_type == "fund") {
        let payload = &record.payload;
        let code = text(payload, "short_code");
        let id = BxId::from_natural_key(&format!("fund:{code}"));
        let _ = writeln!(
            sql,
            "INSERT INTO bx_funds (id, owner_id, short_code, legal_name, strategy, currency, status) \
             VALUES ({}, {}, {}, {}, {}, 'USD', {}) ON CONFLICT (id) DO NOTHING;",
            sql_literal::uuid(id.as_uuid()),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::text(code),
            sql_literal::text(text(payload, "legal_name")),
            sql_literal::text(text(payload, "strategy")),
            sql_literal::text(
                payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("active")
            ),
        );
    }
}

fn emit_portfolios(sql: &mut String, records: &[StagedRecord]) {
    let mut nodes: Vec<&StagedRecord> = records
        .iter()
        .filter(|record| record.record_type == "portfolio_node")
        .collect();
    nodes.sort_by_key(|record| {
        let kind = record
            .payload
            .get("node_kind")
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "root" => 0,
            "strategy" => 1,
            "fund" => 2,
            "corporate_equity" => 3,
            _ => 4,
        }
    });
    for record in nodes {
        let payload = &record.payload;
        let key = text(payload, "key");
        let name = text(payload, "name");
        let node_kind = text(payload, "node_kind");
        let strategy = payload.get("strategy").and_then(Value::as_str);
        let fund_code = payload.get("fund_code").and_then(Value::as_str);
        let parent_key = parent_key(key, strategy);
        let parent_id = parent_key
            .as_deref()
            .map(|key| BxId::from_natural_key(key).as_uuid())
            .map(sql_literal::uuid)
            .unwrap_or_else(|| "NULL".to_string());
        let _ = writeln!(
            sql,
            "INSERT INTO portfolios (id, name, purpose, created_by, parent_id) \
             VALUES ({}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(key).as_uuid()),
            sql_literal::text(name),
            sql_literal::text(name),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            parent_id,
        );
        let fund_id = fund_code
            .map(|code| BxId::from_natural_key(&format!("fund:{code}")).as_uuid())
            .map(sql_literal::uuid)
            .unwrap_or_else(|| "NULL".to_string());
        let _ = writeln!(
            sql,
            "INSERT INTO bx_wealth_portfolios (portfolio_id, owner_id, node_kind, strategy, fund_id, sort_order, status) \
             VALUES ({}, {}, {}, {}, {}, 0, 'active') ON CONFLICT (portfolio_id) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(key).as_uuid()),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::text(node_kind),
            sql_literal::text_opt(strategy),
            fund_id,
        );
    }
}

fn parent_key(key: &str, strategy: Option<&str>) -> Option<String> {
    if key == "portfolio:root" {
        return None;
    }
    if key == "portfolio:bx-units" || key.starts_with("portfolio:strategy:") {
        return Some("portfolio:root".to_string());
    }
    if key.starts_with("portfolio:fund:")
        && let Some(strategy) = strategy
    {
        return Some(format!("portfolio:strategy:{}", strategy.replace('_', "-")));
    }
    None
}

fn emit_assets(sql: &mut String, records: &[StagedRecord]) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "asset")
    {
        let payload = &record.payload;
        let key = text(payload, "asset_key");
        let kind = text(payload, "asset_kind");
        let display = payload
            .get("fund_code")
            .and_then(Value::as_str)
            .map(|code| format!("{code} LP Interest"))
            .unwrap_or_else(|| "BX Units".to_string());
        let asset_type = if kind == "bx_units" {
            "stock"
        } else {
            "private_equity_fund_interest"
        };
        let _ = writeln!(
            sql,
            "INSERT INTO assets (id, asset_type, display_name, currency) \
             VALUES ({}, {}, {}, 'USD') ON CONFLICT (id) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(key).as_uuid()),
            sql_literal::text(asset_type),
            sql_literal::text(&display),
        );
        let fund_id = payload
            .get("fund_code")
            .and_then(Value::as_str)
            .map(|code| BxId::from_natural_key(&format!("fund:{code}")).as_uuid())
            .map(sql_literal::uuid)
            .unwrap_or_else(|| "NULL".to_string());
        let _ = writeln!(
            sql,
            "INSERT INTO bx_wealth_assets (asset_id, owner_id, asset_kind, fund_id) \
             VALUES ({}, {}, {}, {}) ON CONFLICT (asset_id) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(key).as_uuid()),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::text(kind),
            fund_id,
        );
        if kind == "bx_units" {
            let _ = writeln!(
                sql,
                "INSERT INTO asset_identifiers (id, asset_id, scheme, value) \
                 VALUES ({}, {}, 'TICKER:XNYS', 'BX') ON CONFLICT DO NOTHING;",
                sql_literal::uuid(
                    BxId::from_natural_key("asset-identifier:bx-units:ticker").as_uuid()
                ),
                sql_literal::uuid(BxId::from_natural_key(key).as_uuid()),
            );
        }
    }
}

fn emit_documents(sql: &mut String, dataset_id: Uuid, documents: &[StagedDocument]) {
    for document in documents {
        let id = BxId::from_natural_key(&document.document_key).as_uuid();
        let family = document.document_family.as_str();
        let fund_id = document
            .fund_id
            .map(sql_literal::uuid)
            .unwrap_or_else(|| "NULL".to_string());
        let _ = writeln!(
            sql,
            "INSERT INTO bx_documents (id, owner_id, dataset_id, document_key, report_key, revision, original_filename, canonical_filename, original_relative_path, organized_relative_path, sha256, size_bytes, mime_type, document_family, document_date, period_start, period_end, tax_year, fund_id, jurisdiction, variant, rendition_group, parent_document_id, classification_confidence, page_count) \
             VALUES ({}, {}, (SELECT id FROM bx_approved_datasets WHERE id = {}), {}, {}, 1, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, NULL, {}, {}) ON CONFLICT (id) DO NOTHING;",
            sql_literal::uuid(id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::uuid(dataset_id),
            sql_literal::text(&document.document_key),
            sql_literal::text(&document.report_key),
            sql_literal::text(&document.original_filename),
            sql_literal::text(&document.canonical_filename),
            sql_literal::text(&document.original_relative_path),
            sql_literal::text(&document.organized_relative_path),
            sql_literal::text(&document.sha256),
            document.size_bytes,
            sql_literal::text(&document.mime_type),
            sql_literal::text(family),
            sql_literal::date_opt(document.document_date),
            sql_literal::date_opt(document.period_start),
            sql_literal::date_opt(document.period_end),
            document
                .tax_year
                .map(|year| year.to_string())
                .unwrap_or_else(|| "NULL".to_string()),
            fund_id,
            sql_literal::text_opt(document.jurisdiction.as_deref()),
            sql_literal::text_opt(document.variant.as_deref()),
            sql_literal::text_opt(document.rendition_group.as_deref()),
            sql_literal::decimal_opt(document.classification_confidence),
            document
                .page_count
                .map(|count| count.to_string())
                .unwrap_or_else(|| "NULL".to_string()),
        );
    }
}

fn emit_taxes(sql: &mut String, dataset_id: Uuid, records: &[StagedRecord]) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "tax_record")
    {
        let payload = &record.payload;
        let natural_key = record.natural_key.as_str();
        let fund_id = payload
            .get("fund_code")
            .and_then(Value::as_str)
            .map(|code| {
                sql_literal::uuid(BxId::from_natural_key(&format!("fund:{code}")).as_uuid())
            })
            .unwrap_or_else(|| "NULL".to_string());
        let key_totals = payload
            .get("key_totals")
            .cloned()
            .map(|value| sql_literal::jsonb(&value))
            .unwrap_or_else(|| "'{}'::jsonb".to_string());
        let _ = writeln!(
            sql,
            "INSERT INTO bx_tax_records (id, dataset_id, owner_id, tax_year, fund_id, document_type, jurisdiction, form_type, partner_reference, key_totals, source_document_id, source_page, natural_key) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            payload
                .get("tax_year")
                .and_then(Value::as_i64)
                .unwrap_or(1970),
            fund_id,
            sql_literal::text(text(payload, "document_type")),
            sql_literal::text_opt(payload.get("jurisdiction").and_then(Value::as_str)),
            sql_literal::text(text(payload, "form_type")),
            sql_literal::text_opt(payload.get("partner_reference").and_then(Value::as_str)),
            key_totals,
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
        );
    }
    for record in records
        .iter()
        .filter(|record| record.record_type == "tax_line_item")
    {
        let payload = &record.payload;
        let natural_key = record.natural_key.as_str();
        let tax_record_id = BxId::from_natural_key(text(payload, "tax_record_key")).as_uuid();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_tax_line_items (id, tax_record_id, line_id, line_box, line_description, country_code, amount, sort_order) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(tax_record_id),
            sql_literal::text(text(payload, "line_id")),
            sql_literal::text_opt(payload.get("line_box").and_then(Value::as_str)),
            sql_literal::text(text(payload, "line_description")),
            sql_literal::text_opt(payload.get("country_code").and_then(Value::as_str)),
            amount(payload, "amount"),
            payload
                .get("sort_order")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        );
    }
}

fn emit_capital_calls(
    sql: &mut String,
    dataset_id: Uuid,
    records: &[StagedRecord],
    knowledge_at: DateTime<Utc>,
) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "capital_call")
    {
        let payload = &record.payload;
        let natural_key = record.natural_key.as_str();
        let fund_id = payload
            .get("fund_code")
            .and_then(Value::as_str)
            .map(|code| {
                sql_literal::uuid(BxId::from_natural_key(&format!("fund:{code}")).as_uuid())
            })
            .unwrap_or_else(|| "NULL".to_string());
        let _ = writeln!(
            sql,
            "INSERT INTO bx_capital_calls (id, dataset_id, owner_id, fund_id, notice_date, due_date, currency, carried_interest, mandatory_investment, optional_side_by_side, total_capital_investment, financing_amount, total_amount_due, source_document_id, source_page, natural_key, knowledge_at) \
             VALUES ({}, {}, {}, {}, {}, {}, 'USD', {}, {}, {}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            fund_id,
            sql_literal::date_opt(date(payload, "notice_date")).replace("NULL", "'1970-01-01'"),
            sql_literal::date_opt(date(payload, "due_date")).replace("NULL", "'1970-01-01'"),
            amount(payload, "carried_interest"),
            amount(payload, "mandatory_investment"),
            amount(payload, "optional_side_by_side"),
            amount(payload, "total_capital_investment"),
            amount(payload, "financing_amount"),
            amount(payload, "total_amount_due"),
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
            sql_literal::text(&knowledge_at.to_rfc3339()),
        );
    }
}

fn emit_contributions(
    sql: &mut String,
    dataset_id: Uuid,
    records: &[StagedRecord],
    knowledge_at: DateTime<Utc>,
) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "contribution")
    {
        let payload = &record.payload;
        let natural_key = record.natural_key.as_str();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_contributions (id, dataset_id, owner_id, capital_call_id, fund_id, portfolio_id, investment_key, investment_name, investment_date, election_period, source_line, effective_date, amount, amount_type, currency, source_document_id, source_page, natural_key, knowledge_at) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, 'USD', {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            payload
                .get("capital_call_key")
                .and_then(Value::as_str)
                .map(|key| sql_literal::uuid(BxId::from_natural_key(key).as_uuid()))
                .unwrap_or_else(|| "NULL".to_string()),
            payload
                .get("fund_code")
                .and_then(Value::as_str)
                .map(|code| sql_literal::uuid(
                    BxId::from_natural_key(&format!("fund:{code}")).as_uuid()
                ))
                .unwrap_or_else(|| "NULL".to_string()),
            sql_literal::uuid(BxId::from_natural_key(text(payload, "portfolio_key")).as_uuid()),
            sql_literal::text(text(payload, "investment_key")),
            sql_literal::text(text(payload, "investment_name")),
            sql_literal::date_opt(date(payload, "investment_date")),
            sql_literal::text_opt(payload.get("election_period").and_then(Value::as_str)),
            sql_literal::text_opt(payload.get("source_line").and_then(Value::as_str)),
            sql_literal::date_opt(date(payload, "effective_date")).replace("NULL", "'1970-01-01'"),
            sql_literal::text(payload.get("amount").and_then(Value::as_str).unwrap_or("0")),
            sql_literal::text(text(payload, "amount_type")),
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
            sql_literal::text(&knowledge_at.to_rfc3339()),
        );
    }
}

fn emit_distributions(
    sql: &mut String,
    dataset_id: Uuid,
    records: &[StagedRecord],
    knowledge_at: DateTime<Utc>,
) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "distribution")
    {
        let payload = &record.payload;
        let fund = text(payload, "fund_code");
        let natural_key = record.natural_key.as_str();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_distributions (id, dataset_id, owner_id, fund_id, portfolio_id, investment_key, investment_name, effective_date, return_of_capital, gain_on_investment, current_income, gross_performance_fees, performance_fee_adjustments, subtotal_gross_distribution, holdback, firm_pending_third_party_loans, third_party_loan, ptet_withholding, other_withholding, total_net_distribution, currency, source_document_id, source_page, natural_key, knowledge_at) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, 'USD', {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::uuid(BxId::from_natural_key(&format!("fund:{fund}")).as_uuid()),
            sql_literal::uuid(BxId::from_natural_key(text(payload, "portfolio_key")).as_uuid()),
            sql_literal::text(text(payload, "investment_key")),
            sql_literal::text(text(payload, "investment_name")),
            sql_literal::date_opt(date(payload, "effective_date")).replace("NULL", "'1970-01-01'"),
            amount(payload, "return_of_capital"),
            amount(payload, "gain_on_investment"),
            amount(payload, "current_income"),
            amount(payload, "gross_performance_fees"),
            amount(payload, "performance_fee_adjustments"),
            amount(payload, "subtotal_gross_distribution"),
            amount(payload, "holdback"),
            amount(payload, "firm_pending_third_party_loans"),
            amount(payload, "third_party_loan"),
            amount(payload, "ptet_withholding"),
            amount(payload, "other_withholding"),
            amount(payload, "total_net_distribution"),
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
            sql_literal::text(&knowledge_at.to_rfc3339()),
        );
    }
}

fn emit_valuations(
    sql: &mut String,
    dataset_id: Uuid,
    records: &[StagedRecord],
    knowledge_at: DateTime<Utc>,
) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "valuation")
    {
        let payload = &record.payload;
        let fund = text(payload, "fund_code");
        let natural_key = record.natural_key.as_str();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_valuation_snapshots (id, dataset_id, owner_id, fund_id, portfolio_id, as_of_date, carried_interest, mandatory_commitment, optional_side_by_side, total_remaining_invested_capital, firm_pending_third_party_loans, third_party_loan, total_net_invested, unrealized_invested_capital, unrealized_carried_interest, total_unrealized_value, currency, source_document_id, source_page, natural_key, knowledge_at) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, 'USD', {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::uuid(BxId::from_natural_key(&format!("fund:{fund}")).as_uuid()),
            sql_literal::uuid(BxId::from_natural_key(text(payload, "portfolio_key")).as_uuid()),
            sql_literal::date_opt(date(payload, "as_of_date")).replace("NULL", "'1970-01-01'"),
            amount(payload, "carried_interest"),
            amount(payload, "mandatory_commitment"),
            amount(payload, "optional_side_by_side"),
            amount(payload, "total_remaining_invested_capital"),
            amount(payload, "firm_pending_third_party_loans"),
            amount(payload, "third_party_loan"),
            amount(payload, "total_net_invested"),
            amount(payload, "unrealized_invested_capital"),
            amount(payload, "unrealized_carried_interest"),
            amount(payload, "total_unrealized_value"),
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
            sql_literal::text(&knowledge_at.to_rfc3339()),
        );
    }
}

fn emit_reconciliations(sql: &mut String, dataset_id: Uuid, records: &[StagedRecord]) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "reconciliation")
    {
        let payload = &record.payload;
        let source_document = payload
            .get("source_document_key")
            .and_then(Value::as_str)
            .map(|key| sql_literal::uuid(BxId::from_natural_key(key).as_uuid()))
            .unwrap_or_else(|| "NULL".to_string());
        let _ = writeln!(
            sql,
            "INSERT INTO bx_reconciliations (id, dataset_id, subject_type, subject_key, expected, actual, difference, tolerance, status, source_document_id, source_document_key, source_page, details) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (dataset_id, subject_type, subject_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(&record.natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(text(payload, "subject_type")),
            sql_literal::text(text(payload, "subject_key")),
            amount(payload, "expected"),
            amount(payload, "actual"),
            amount(payload, "difference"),
            amount(payload, "tolerance"),
            sql_literal::text(
                payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("pass")
            ),
            source_document,
            sql_literal::text_opt(payload.get("source_document_key").and_then(Value::as_str)),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            payload
                .get("details")
                .cloned()
                .map(|value| sql_literal::jsonb(&value))
                .unwrap_or_else(|| "'{}'::jsonb".to_string()),
        );
    }
}

fn emit_bx_equity(
    sql: &mut String,
    dataset_id: Uuid,
    records: &[StagedRecord],
    knowledge_at: DateTime<Utc>,
) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "bx_equity_snapshot")
    {
        let payload = &record.payload;
        let natural_key = record.natural_key.as_str();
        let portfolio_id = BxId::from_natural_key(text(payload, "portfolio_key")).as_uuid();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_bx_equity_snapshots (id, dataset_id, owner_id, portfolio_id, as_of_date, units_granted, gross_withheld_for_taxes, net_units, unvested_units, vested_restricted_units, total_awards_settled, value_per_unit, total_value, currency, source_document_id, source_page, natural_key, knowledge_at) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, 'USD', {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::uuid(portfolio_id),
            sql_literal::date_opt(date(payload, "as_of_date")).replace("NULL", "'1970-01-01'"),
            amount(payload, "units_granted"),
            amount(payload, "gross_withheld_for_taxes"),
            amount(payload, "net_units"),
            amount(payload, "unvested_units"),
            amount(payload, "vested_restricted_units"),
            amount(payload, "total_awards_settled"),
            amount(payload, "value_per_unit"),
            amount(payload, "total_value"),
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
            sql_literal::text(&knowledge_at.to_rfc3339()),
        );
    }
    for record in records
        .iter()
        .filter(|record| record.record_type == "bx_equity_award")
    {
        let payload = &record.payload;
        let natural_key = record.natural_key.as_str();
        let snapshot_id = BxId::from_natural_key(text(payload, "snapshot_key")).as_uuid();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_bx_equity_awards (id, snapshot_id, award_name, award_date, units_granted, gross_withheld_for_taxes, net_units, unvested_units, vested_units, vested_restricted_units, total_awards_settled, sort_order) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (snapshot_id, award_name) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(snapshot_id),
            sql_literal::text(text(payload, "award_name")),
            sql_literal::date_opt(date(payload, "award_date")),
            amount(payload, "units_granted"),
            amount(payload, "gross_withheld_for_taxes"),
            amount(payload, "net_units"),
            amount(payload, "unvested_units"),
            amount(payload, "vested_units"),
            amount(payload, "vested_restricted_units"),
            amount(payload, "total_awards_settled"),
            payload
                .get("sort_order")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        );
    }
    for record in records
        .iter()
        .filter(|record| record.record_type == "bx_equity_distribution")
    {
        let payload = &record.payload;
        let natural_key = record.natural_key.as_str();
        let portfolio_id = BxId::from_natural_key(text(payload, "portfolio_key")).as_uuid();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_bx_equity_distributions (id, dataset_id, owner_id, portfolio_id, effective_date, units_entitled, distribution_per_unit, gross_amount, net_amount, payment_source, currency, source_document_id, source_page, natural_key, knowledge_at) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, 'USD', {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::uuid(dataset_id),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::uuid(portfolio_id),
            sql_literal::date_opt(date(payload, "effective_date")).replace("NULL", "'1970-01-01'"),
            amount(payload, "units_entitled"),
            amount(payload, "distribution_per_unit"),
            amount(payload, "gross_amount"),
            amount(payload, "net_amount"),
            sql_literal::text_opt(payload.get("payment_source").and_then(Value::as_str)),
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
            sql_literal::text(&knowledge_at.to_rfc3339()),
        );
    }
}

fn emit_distribution_withholdings(sql: &mut String, records: &[StagedRecord]) {
    for record in records
        .iter()
        .filter(|record| record.record_type == "distribution_withholding")
    {
        let payload = &record.payload;
        let distribution_key = text(payload, "distribution_key");
        let natural_key = record.natural_key.as_str();
        let _ = writeln!(
            sql,
            "INSERT INTO bx_distribution_withholdings (id, owner_id, distribution_id, jurisdiction, withholding_type, amount, source_document_id, source_page, natural_key) \
             VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (owner_id, natural_key) DO NOTHING;",
            sql_literal::uuid(BxId::from_natural_key(natural_key).as_uuid()),
            sql_literal::text(BX_WEALTH_OWNER_SENTINEL),
            sql_literal::uuid(BxId::from_natural_key(distribution_key).as_uuid()),
            sql_literal::text(text(payload, "jurisdiction")),
            sql_literal::text(text(payload, "withholding_type")),
            amount(payload, "amount"),
            sql_literal::uuid(
                BxId::from_natural_key(text(payload, "source_document_key")).as_uuid()
            ),
            payload
                .get("source_page")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            sql_literal::text(natural_key),
        );
    }
}

fn text<'a>(payload: &'a Value, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or("")
}

fn date(payload: &Value, key: &str) -> Option<NaiveDate> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
}

fn amount(payload: &Value, key: &str) -> String {
    payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|value| Decimal::from_str(value).ok())
        .map(sql_literal::decimal)
        .unwrap_or_else(|| "0".to_string())
}

#[allow(dead_code)]
fn _hash_file(path: &Path) -> Result<String, BxWealthError> {
    hash_file(path)
}
