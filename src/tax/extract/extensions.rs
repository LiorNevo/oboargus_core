//! Extension and payment confirmation extractor.

use crate::tax::extract::find_amount;
use crate::tax::model::ExtractedValue;

/// Extract extension estimates and payment confirmation details.
pub fn extract(filename: &str, text: &str, _tax_year: i32) -> Vec<ExtractedValue> {
    let lower = format!("{} {}", filename, text).to_lowercase();
    let mut fields = Vec::new();
    if lower.contains("4868") || lower.contains("extension") {
        for (key, label, labels) in [
            (
                "extension.total_tax",
                "Estimated total tax liability",
                ["Estimate of total tax liability", "Total tax liability"].as_slice(),
            ),
            (
                "extension.payments",
                "Total payments",
                ["Total 2025 payments", "Total payments"].as_slice(),
            ),
            (
                "extension.balance_due",
                "Balance due",
                ["Balance due"].as_slice(),
            ),
            (
                "extension.amount_paid",
                "Amount you're paying",
                ["Amount you're paying"].as_slice(),
            ),
        ] {
            if let Some(amount) = find_amount(text, labels) {
                fields.push(ExtractedValue::text(
                    key,
                    label,
                    format!("{amount:.2}"),
                    Some(amount),
                    Some(1),
                ));
            }
        }
    }
    if lower.contains("payment has been submitted")
        || lower.contains("payment confirmation")
        || lower.contains("confirmation number")
    {
        if let Some(amount) = find_amount(text, &["Total amount", "Amount", "Payment amount"]) {
            fields.push(ExtractedValue::text(
                "payment.amount",
                "Payment amount",
                format!("{amount:.2}"),
                Some(amount),
                Some(1),
            ));
        }
        if let Some(date) = text.lines().find_map(|line| {
            let trimmed = line.trim();
            if trimmed.to_lowercase().starts_with("date:") {
                trimmed.split_once(':').map(|(_, v)| v.trim().to_string())
            } else {
                None
            }
        }) {
            fields.push(ExtractedValue::text(
                "payment.date",
                "Payment date",
                date,
                None,
                Some(1),
            ));
        }
    }
    fields
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use rust_decimal::Decimal;

    #[test]
    fn extracts_extension_and_payment_confirmation_metadata() {
        let extension = extract(
            "2025 Form 4868.pdf",
            "Estimate of total tax liability: 12,345.00\nTotal 2025 payments: $10,000\nBalance due: 2,345.00\nAmount you're paying: 2,345.00",
            2025,
        );
        assert_eq!(extension.len(), 4);
        assert!(
            extension
                .iter()
                .any(|f| f.field_key == "extension.balance_due")
        );

        let payment = extract(
            "payment confirmation.txt",
            "Payment has been submitted\nTotal amount: $2,345.00\nDate: 2025-04-15",
            2025,
        );
        assert!(
            payment
                .iter()
                .any(|f| f.field_key == "payment.amount" && f.amount == Some(Decimal::from(2345)))
        );
        assert!(
            payment
                .iter()
                .any(|f| f.field_key == "payment.date" && f.value == "2025-04-15")
        );

        let no_amount = extract(
            "payment confirmation.txt",
            "Payment has been submitted",
            2025,
        );
        assert!(no_amount.is_empty());
        let no_fields = extract("random.txt", "nothing", 2025);
        assert!(no_fields.is_empty());
    }
}
