//! Brokerage 1099 composite extractor.

use rust_decimal::Decimal;

use crate::tax::extract::find_amount;
use crate::tax::model::ExtractedValue;

/// Extract 1099 interest, dividends, capital gains, withholding and payer.
pub fn extract(text: &str, _tax_year: i32) -> Vec<ExtractedValue> {
    let mut fields = Vec::new();
    let specs: [(&str, &str, &[&str]); 8] = [
        (
            "1099.interest",
            "Interest income",
            &["Interest income", "Taxable interest"],
        ),
        (
            "1099.ordinary_dividends",
            "Ordinary dividends",
            &["Ordinary dividends", "Total ordinary dividends"],
        ),
        (
            "1099.qualified_dividends",
            "Qualified dividends",
            &["Qualified dividends"],
        ),
        (
            "1099.capital_gains",
            "Capital gain distributions",
            &[
                "Capital gain distributions",
                "Long-term capital gain",
                "Net long-term capital gain",
            ],
        ),
        (
            "1099.foreign_tax",
            "Foreign tax paid",
            &["Foreign tax paid", "Foreign taxes paid"],
        ),
        (
            "1099.federal_withheld",
            "Federal income tax withheld",
            &["Federal income tax withheld"],
        ),
        (
            "1099.state_withheld",
            "State income tax withheld",
            &["State income tax withheld"],
        ),
        (
            "1099.capital_loss",
            "Capital loss",
            &["Capital loss", "Net short-term capital gain/loss"],
        ),
    ];
    for (key, label, labels) in specs {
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
    if let Some(payer) = text.lines().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.to_lowercase().starts_with("payer:") {
            trimmed.split_once(':').map(|(_, v)| v.trim().to_string())
        } else {
            None
        }
    }) && !payer.is_empty()
    {
        fields.push(ExtractedValue::text(
            "1099.payer",
            "Payer",
            payer,
            None,
            Some(1),
        ));
    }
    let _: Option<Decimal> = None;
    fields
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn extracts_payer_and_all_amount_fields() {
        let fields = extract(
            "Payer: Example Broker\nInterest income: 1,000.00\nOrdinary dividends: 500\nQualified dividends: 400\nCapital gain distributions: 25\nForeign tax paid: 10\nFederal income tax withheld: 100\nState income tax withheld: 50\nCapital loss: -20",
            2025,
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "1099.payer" && f.value == "Example Broker")
        );
        assert_eq!(fields.len(), 9);

        let empty_payer = extract("Payer:\nInterest income: 10", 2025);
        assert!(empty_payer.iter().all(|f| f.field_key != "1099.payer"));
        assert!(extract("nothing", 2025).is_empty());
    }
}
