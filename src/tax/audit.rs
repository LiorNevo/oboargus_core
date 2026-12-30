//! Append-only tax audit trail.

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::tax::error::TaxResult;
use crate::tax::model::TaxAuditEvent;

/// Append one audit event. Summaries and metadata must never include full
/// taxpayer identifiers.
#[allow(clippy::too_many_arguments)]
pub async fn append_audit_event(
    pool: &PgPool,
    owner_id: &str,
    household_id: Option<Uuid>,
    actor_owner_id: &str,
    event_type: &str,
    entity_type: &str,
    entity_id: Option<Uuid>,
    summary: &str,
    metadata: Value,
) -> TaxResult<TaxAuditEvent> {
    let bounded_summary: String = summary.chars().take(500).collect();
    let safe_metadata = sanitize_metadata(metadata);
    let id = Uuid::new_v4();
    let event = sqlx::query_as::<_, TaxAuditEvent>(
        r#"INSERT INTO tax_audit_events
              (id, owner_id, household_id, actor_owner_id, event_type, entity_type,
               entity_id, summary, metadata, created_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NOW())
           RETURNING id, owner_id, household_id, actor_owner_id, event_type, entity_type,
                     entity_id, summary, metadata, created_at"#,
    )
    .bind(id)
    .bind(owner_id)
    .bind(household_id)
    .bind(actor_owner_id)
    .bind(event_type)
    .bind(entity_type)
    .bind(entity_id)
    .bind(&bounded_summary)
    .bind(&safe_metadata)
    .fetch_one(pool)
    .await?;
    Ok(event)
}

/// Strip common full-identifier keys from audit metadata defensively.
pub fn sanitize_metadata(mut value: Value) -> Value {
    const SENSITIVE: &[&str] = &[
        "ssn",
        "itin",
        "account_number",
        "routing_number",
        "ein",
        "taxpayer_id",
        "full_ssn",
    ];
    fn scrub(value: &mut Value, sensitive: &[&str]) {
        match value {
            Value::Object(map) => {
                for key in map.keys().cloned().collect::<Vec<_>>() {
                    if sensitive.iter().any(|s| key.eq_ignore_ascii_case(s)) {
                        map.remove(&key);
                    } else if let Some(child) = map.get_mut(&key) {
                        scrub(child, sensitive);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    scrub(item, sensitive);
                }
            }
            _ => {}
        }
    }
    scrub(&mut value, SENSITIVE);
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitizes_sensitive_keys() {
        let cleaned = sanitize_metadata(json!({
            "ssn": "670-84-9259",
            "nested": {"account_number": "123456", "count": 2}
        }));
        assert!(cleaned.get("ssn").is_none());
        assert!(cleaned["nested"].get("account_number").is_none());
        assert_eq!(cleaned["nested"]["count"], 2);
    }

    #[test]
    fn sanitizes_nested_arrays_and_scalar_values() {
        let cleaned = sanitize_metadata(json!({
            "items": [
                {"SSN": "123-45-6789", "keep": 1},
                {"deep": [{"ITIN": "999", "ok": true}]},
                "plain"
            ],
            "scalar": 7,
            "account_number": "123"
        }));
        assert!(cleaned.get("account_number").is_none());
        assert_eq!(cleaned["items"][0]["keep"], 1);
        assert!(cleaned["items"][0].get("SSN").is_none());
        assert_eq!(cleaned["items"][1]["deep"][0]["ok"], true);
        assert!(cleaned["items"][1]["deep"][0].get("ITIN").is_none());
        assert_eq!(cleaned["scalar"], 7);
        assert_eq!(sanitize_metadata(json!("text")), json!("text"));
    }
}
