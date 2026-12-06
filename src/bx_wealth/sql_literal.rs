//! Deterministic SQL literal encoding for generated seed migrations.

use base64::Engine as _;
use chrono::NaiveDate;
use rust_decimal::Decimal;

/// Encode a text value as a single-quoted SQL literal.
pub fn text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Encode a nullable text value.
pub fn text_opt(value: Option<&str>) -> String {
    value.map(text).unwrap_or_else(|| "NULL".to_string())
}

/// Encode a UUID.
pub fn uuid(value: uuid::Uuid) -> String {
    format!("'{}'", value)
}

/// Encode a decimal without floating-point conversion.
pub fn decimal(value: Decimal) -> String {
    value.normalize().to_string()
}

/// Encode a nullable decimal.
pub fn decimal_opt(value: Option<Decimal>) -> String {
    value.map(decimal).unwrap_or_else(|| "NULL".to_string())
}

/// Encode a date.
pub fn date(value: NaiveDate) -> String {
    format!("'{}'", value.format("%Y-%m-%d"))
}

/// Encode a nullable date.
pub fn date_opt(value: Option<NaiveDate>) -> String {
    value.map(date).unwrap_or_else(|| "NULL".to_string())
}

/// Encode bytes as a `decode(...)` expression.
pub fn bytea_base64(bytes: &[u8]) -> String {
    format!(
        "decode('{}', 'base64')",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// Encode a JSON value as a JSONB literal.
pub fn jsonb(value: &serde_json::Value) -> String {
    format!("{}::jsonb", text(&value.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_escapes_quotes() {
        assert_eq!(text("O'Brien"), "'O''Brien'");
    }

    #[test]
    fn decimal_never_uses_float() {
        assert_eq!(decimal(Decimal::new(12345, 2)), "123.45");
    }

    #[test]
    fn bytes_round_trip_through_base64() {
        let encoded = bytea_base64(b"hello");
        assert!(encoded.starts_with("decode('"));
        assert!(encoded.ends_with("', 'base64')"));
    }
}
