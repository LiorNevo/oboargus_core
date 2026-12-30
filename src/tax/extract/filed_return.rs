//! Filed return extractor for Form 1040 and New York Form IT-201.

use rust_decimal::Decimal;

use crate::tax::extract::find_amount;
use crate::tax::model::ExtractedValue;

fn value(
    field_key: &str,
    label: &str,
    amount: Option<Decimal>,
    page: i32,
) -> Option<ExtractedValue> {
    let amount = amount?;
    Some(ExtractedValue::text(
        field_key,
        label,
        format!("{amount:.2}"),
        Some(amount),
        Some(page),
    ))
}

fn text_value(field_key: &str, label: &str, value: String) -> Option<ExtractedValue> {
    if value.trim().is_empty() {
        None
    } else {
        Some(ExtractedValue::text(field_key, label, value, None, Some(1)))
    }
}

/// Extract key lines from a filed 1040 / IT-201 document.
pub fn extract(filename: &str, text: &str, tax_year: i32) -> Vec<ExtractedValue> {
    let lower_text = text.to_lowercase();
    let lower_name = filename.to_lowercase();
    let is_ny = lower_name.contains("it-201")
        || lower_name.contains("it201")
        || lower_text.contains("new york state")
        || lower_text.contains("it-201");
    let mut fields = Vec::new();
    let page = 1;

    fields.extend(value(
        if is_ny {
            "it201.agi"
        } else {
            "1040.line11_agi"
        },
        "Adjusted gross income",
        find_amount(text, &["Adjusted gross income", "AGI"]),
        page,
    ));
    fields.extend(value(
        if is_ny {
            "it201.taxable_income"
        } else {
            "1040.line15_taxable_income"
        },
        "Taxable income",
        find_amount(text, &["Taxable income"]),
        page,
    ));
    let total_tax = find_amount(text, &["Total tax", "Tax liability"]);
    fields.extend(value(
        if is_ny {
            "it201.total_tax"
        } else {
            "1040.line24_total_tax"
        },
        "Total tax",
        total_tax,
        page,
    ));
    let payments = find_amount(
        text,
        if is_ny {
            &["Total payments", "Total New York State tax withheld"]
        } else {
            &["Total payments", "Total Federal payments"]
        },
    );
    fields.extend(value(
        if is_ny {
            "it201.total_payments"
        } else {
            "1040.line33_total_payments"
        },
        "Total payments",
        payments,
        page,
    ));
    let withheld = find_amount(
        text,
        &[
            "Federal income tax withheld",
            "Income tax withheld",
            "NY State tax withheld",
        ],
    );
    fields.extend(value(
        if is_ny {
            "it201.withholding"
        } else {
            "1040.line25a_withholding"
        },
        "Income tax withheld",
        withheld,
        page,
    ));
    let refund = find_amount(text, &["Refund amount", "Refund", "Amount overpaid"]);
    fields.extend(value(
        if is_ny {
            "it201.refund"
        } else {
            "1040.line34_refund"
        },
        "Refund",
        refund,
        page,
    ));
    let owed = find_amount(
        text,
        &["Amount you owe", "Amount due", "Balance due", "Tax due"],
    );
    fields.extend(value(
        if is_ny {
            "it201.amount_owed"
        } else {
            "1040.line37_amount_owed"
        },
        "Amount you owe",
        owed,
        page,
    ));

    let filing_status =
        if lower_text.contains("married filing jointly") || lower_text.contains("mfj") {
            Some("mfj")
        } else if lower_text.contains("head of household") || lower_text.contains("hoh") {
            Some("hoh")
        } else if lower_text.contains("married filing separately") || lower_text.contains("mfs") {
            Some("mfs")
        } else if lower_text.contains("single") {
            Some("single")
        } else {
            None
        };
    if let Some(status) = filing_status {
        fields.extend(text_value(
            if is_ny {
                "it201.filing_status"
            } else {
                "1040.filing_status"
            },
            "Filing status",
            status.to_string(),
        ));
    }

    let software = if lower_text.contains("turbotax") || lower_text.contains("intuit") {
        Some("TurboTax")
    } else if lower_text.contains("block advisors")
        || lower_text.contains("h&r block")
        || lower_text.contains("hrb tax group")
    {
        Some("H&R Block / Block Advisors")
    } else if lower_text.contains("taxslayer") {
        Some("TaxSlayer")
    } else if lower_text.contains("self-prepared") || lower_text.contains("self prepared") {
        Some("Self-Prepared")
    } else {
        None
    };
    if let Some(software) = software {
        fields.extend(text_value(
            "return.preparer_software",
            "Preparer software",
            software.to_string(),
        ));
    }
    if let Some(preparer) = text.lines().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.to_lowercase().starts_with("preparer:") {
            trimmed.split_once(':').map(|(_, v)| v.trim().to_string())
        } else {
            None
        }
    }) {
        fields.extend(text_value(
            "return.preparer_name",
            "Preparer name",
            preparer,
        ));
    }

    // Forms/schedules present.
    let mut forms = Vec::new();
    for (needle, code) in [
        ("form 1040", "1040"),
        ("schedule 1", "Schedule1"),
        ("schedule 2", "Schedule2"),
        ("schedule 3", "Schedule3"),
        ("schedule b", "ScheduleB"),
        ("schedule d", "ScheduleD"),
        ("schedule e", "ScheduleE"),
        ("form 8949", "8949"),
        ("form 1116", "1116"),
        ("form 2441", "2441"),
        ("schedule 8812", "8812"),
        ("form 8959", "8959"),
        ("form 8960", "8960"),
        ("form 8995", "8995A"),
        ("form 8582", "8582"),
        ("form 4952", "4952"),
        ("form 6198", "6198"),
        ("it-201", "IT201"),
        ("it-225", "IT225"),
    ] {
        if lower_text.contains(needle) && !forms.contains(&code.to_string()) {
            forms.push(code.to_string());
        }
    }
    if !forms.is_empty() {
        fields.extend(text_value(
            "return.forms_present",
            "Forms present",
            forms.join(","),
        ));
    }
    let _ = tax_year;
    fields
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn extracts_filing_status_software_forms_and_ny_return_values() {
        let ny = extract(
            "2025 IT-201.pdf",
            "New York State return\nFiling status: single\nTaxpayer used TurboTax\nPreparer: Jane Doe\nAdjusted gross income: 100.00\nTaxable income: 80.00\nTotal tax: 10.00\nTotal payments: 12.00\nRefund amount: 2.00\nIT-201 IT-225",
            2025,
        );
        assert!(
            ny.iter()
                .any(|f| f.field_key == "it201.filing_status" && f.value == "single")
        );
        assert!(
            ny.iter()
                .any(|f| f.field_key == "return.preparer_software" && f.value == "TurboTax")
        );
        assert!(
            ny.iter()
                .any(|f| f.field_key == "return.preparer_name" && f.value == "Jane Doe")
        );
        assert!(ny.iter().any(|f| f.field_key == "return.forms_present"));

        let hoh = extract(
            "2025 Return.txt",
            "Form 1040\nHead of household\nPrepared with TaxSlayer\nAmount you owe: 500.00",
            2025,
        );
        assert!(hoh.iter().any(|f| f.value == "hoh"));
        assert!(hoh.iter().any(|f| f.value == "TaxSlayer"));
        assert!(hoh.iter().any(|f| f.field_key == "1040.line37_amount_owed"));

        let mfs = extract(
            "2025 Return.txt",
            "Married filing separately\nSelf-prepared\nForm 1040 Schedule B Form 6198",
            2025,
        );
        assert!(mfs.iter().any(|f| f.value == "mfs"));
        assert!(mfs.iter().any(|f| f.value == "Self-Prepared"));
        assert!(mfs.iter().any(|f| f.field_key == "return.forms_present"));

        let blank = extract("2025 Return.pdf", "Form 1040", 2025);
        assert!(blank.iter().all(|f| f.field_key != "1040.filing_status"));
    }
}
