//! Form W-2 extractor.

use regex::Regex;
use rust_decimal::Decimal;

use crate::tax::extract::{find_amount, parse_amount};
use crate::tax::model::{ExtractedValue, mask_identifier};

/// Extract W-2 boxes and employer metadata.
pub fn extract(text: &str, _tax_year: i32) -> Vec<ExtractedValue> {
    let mut fields = Vec::new();
    let amount_fields: [(&str, &str, &[&str]); 10] = [
        (
            "w2.box1_wages",
            "Box 1 wages, tips, other compensation",
            &["Wages, tips, other comp", "Box 1", "Gross Wages"],
        ),
        (
            "w2.box2_federal_withheld",
            "Box 2 federal income tax withheld",
            &["Federal income tax withheld", "Box 2"],
        ),
        (
            "w2.box3_ss_wages",
            "Box 3 social security wages",
            &["Social security wages", "Box 3"],
        ),
        (
            "w2.box4_ss_tax",
            "Box 4 social security tax withheld",
            &["Social security tax withheld", "Box 4"],
        ),
        (
            "w2.box5_medicare_wages",
            "Box 5 Medicare wages",
            &["Medicare wages", "Box 5"],
        ),
        (
            "w2.box6_medicare_tax",
            "Box 6 Medicare tax withheld",
            &["Medicare tax withheld", "Box 6"],
        ),
        (
            "w2.box16_state_wages",
            "Box 16 state wages",
            &["State wages", "Box 16"],
        ),
        (
            "w2.box17_state_withheld",
            "Box 17 state income tax",
            &["State income tax", "Box 17"],
        ),
        (
            "w2.box10_dependent_care",
            "Box 10 dependent care benefits",
            &["Dependent care benefits", "Box 10"],
        ),
        (
            "w2.box12_d",
            "Box 12D deferred compensation",
            &["Box 12D", "12D"],
        ),
    ];
    for (key, label, labels) in amount_fields {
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
    if let Some(employer) = text.lines().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.to_lowercase().starts_with("employer:") {
            trimmed
                .split_once(':')
                .map(|(_, value)| value.trim().to_string())
        } else {
            None
        }
    }) && !employer.is_empty()
    {
        fields.push(ExtractedValue::text(
            "w2.employer",
            "Employer",
            employer,
            None,
            Some(1),
        ));
    }
    if let Some(ein) = Regex::new(r"\b\d{2}-\d{7}\b")
        .ok()
        .and_then(|re| re.find(text))
        .map(|m| m.as_str().to_string())
    {
        fields.push(ExtractedValue::text(
            "w2.ein_masked",
            "Employer EIN (masked)",
            mask_identifier(&ein),
            None,
            Some(1),
        ));
    }
    if let Ok(re) = Regex::new(r"(?i)\b(NY|New York|CA|NJ|CT|FL|TX|IL|MA)\b")
        && let Some(state) = re.find(text).map(|m| m.as_str().to_string())
    {
        fields.push(ExtractedValue::text(
            "w2.state",
            "Work state",
            state,
            None,
            Some(1),
        ));
    }
    // Preserve explicitly labeled box amounts like "Box 16: 463985".
    if let Ok(re) = Regex::new(r"(?i)Box\s*(\d+[A-Za-z]?)\s*[:=]\s*([$()0-9,.\-]+)") {
        for capture in re.captures_iter(text) {
            if let (Some(box_code), Some(raw)) = (capture.get(1), capture.get(2))
                && let Some(amount) = parse_amount(raw.as_str())
            {
                let box_code = box_code.as_str().to_uppercase();
                let key = format!("w2.box{box_code}");
                if !fields.iter().any(|f| f.field_key == key) {
                    fields.push(ExtractedValue::text(
                        key,
                        format!("Box {box_code}"),
                        format!("{amount:.2}"),
                        Some(amount),
                        Some(1),
                    ));
                }
            }
        }
    }
    let _: Option<Decimal> = None;
    fields
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn extracts_generic_labeled_boxes_and_metadata() {
        let fields = extract(
            "Employer: Example Employer\nEIN: 12-3456789\nState: NY\nBox 1: 100,000.00\nBox 18: $500\nBox 19: 200\nBox 20: (not numeric)\n",
            2025,
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "w2.box1_wages" && f.value == "100000.00")
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "w2.box18" && f.value == "500.00")
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "w2.box19" && f.value == "200.00")
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "w2.employer" && f.value == "Example Employer")
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "w2.ein_masked" && f.value == "****6789")
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "w2.state" && f.value == "NY")
        );

        let minimal = extract("Box 18: 100\nBox 18: 100\n", 2025);
        assert_eq!(
            minimal.iter().filter(|f| f.field_key == "w2.box18").count(),
            1
        );
    }
}
