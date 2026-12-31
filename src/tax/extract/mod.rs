//! Document classification and per-family tax extractions.

pub mod extensions;
pub mod filed_return;
pub mod income_1099;
pub mod k1;
pub mod k1_summary;
pub mod pay_slip;
pub mod w2;

use std::io::Cursor;
use std::str::FromStr;

use calamine::{Data, Reader, open_workbook_auto_from_rs};
use regex::Regex;
use rust_decimal::Decimal;

use crate::tax::model::{DocumentClassification, ExtractedValue, mask_identifier};

/// One K-1 allocation extracted from a document.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct K1AllocationDraft {
    pub entity_name: String,
    pub entity_ein_masked: Option<String>,
    pub fund_code: Option<String>,
    pub box_code: String,
    pub line_description: Option<String>,
    pub country_code: Option<String>,
    pub passive_classification: Option<String>,
    pub amount: Option<Decimal>,
    pub text_value: Option<String>,
    pub source_page: Option<i32>,
    pub source_cell: Option<String>,
}

/// Complete extraction outcome for one document.
#[derive(Debug, Clone, Default)]
pub struct ExtractOutcome {
    pub classification: DocumentClassification,
    pub fields: Vec<ExtractedValue>,
    pub k1_allocations: Vec<K1AllocationDraft>,
}

/// Extract spreadsheet sheets from workbook bytes.
pub fn spreadsheet_sheets(bytes: &[u8]) -> Vec<crate::bx_wealth::extract::SheetRows> {
    let mut out = Vec::new();
    let Ok(mut workbook) = open_workbook_auto_from_rs(Cursor::new(bytes)) else {
        return out;
    };
    let names = workbook.sheet_names().to_vec();
    for name in names {
        let rows = match workbook.worksheet_range(&name) {
            Ok(range) => range
                .rows()
                .map(|row| {
                    row.iter()
                        .map(|cell| match cell {
                            Data::Empty => String::new(),
                            other => other.to_string(),
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>(),
            Err(_) => Vec::new(),
        };
        out.push(crate::bx_wealth::extract::SheetRows { name, rows });
    }
    out
}

/// Classify one tax archive document.
pub fn classify(filename: &str, text: &str, mime: &str) -> DocumentClassification {
    let lower_name = filename.to_lowercase();
    let lower_text = text.to_lowercase();
    let tax_year = detect_year(filename, text);
    let is_image = mime.starts_with("image/");
    let has_text = !text.trim().is_empty();
    let is_israeli = lower_text.contains("דוח")
        || lower_text.contains("הצהרה")
        || lower_text.contains("עוסק")
        || lower_name.contains("israel");
    let pre_baseline = tax_year.is_some_and(|year| year < 2021);
    if is_israeli || pre_baseline {
        return DocumentClassification {
            tax_year,
            jurisdiction: if is_israeli {
                Some("other".to_string())
            } else {
                None
            },
            document_family: "out_of_scope".to_string(),
            document_subtype: None,
            issuer_name: None,
            issuer_id_masked: None,
            is_out_of_scope: true,
            extraction_method: "none".to_string(),
            extraction_status: "extracted".to_string(),
        };
    }

    let is_summary = lower_name.contains("k-1 summary")
        || lower_name.contains("k1 summary")
        || lower_name.contains("k-1_summary");
    let is_k1 = lower_name.contains("schedule k-1")
        || lower_name.contains("schedule_k-1")
        || lower_name.contains("k-1")
        || lower_name.contains("k1");
    let (family, subtype) = if is_summary {
        ("k1_summary", Some("K-1 summary workbook".to_string()))
    } else if lower_name.contains("ptet") || lower_text.contains("ptet summary") {
        ("ptet_summary", Some("PTET summary".to_string()))
    } else if is_k1 {
        ("k1", Some("Schedule K-1".to_string()))
    } else if lower_name.contains("pay slip")
        || lower_name.contains("payslip")
        || lower_name.contains("paystub")
        || lower_name.contains("pay stub")
        || lower_name.contains("pay statement")
        || lower_text.contains("pay slip")
        || lower_text.contains("payslip")
        || lower_text.contains("paystub")
        || lower_text.contains("pay stub")
        || lower_text.contains("earnings statement")
        || lower_text.contains("pay statement")
        || (lower_text.contains("gross pay")
            && (lower_text.contains("net pay")
                || lower_text.contains("pay date")
                || lower_text.contains("pay period")))
    {
        ("pay_slip", Some("Pay slip".to_string()))
    } else if lower_name.contains("w-2")
        || lower_name.contains("w2")
        || lower_name.contains("w2 earnings")
        || lower_text.contains("wage and tax statement")
        || lower_text.contains("wages, tips")
    {
        ("w2", Some("Form W-2".to_string()))
    } else if lower_name.contains("1099")
        || lower_text.contains("1099 composite")
        || lower_text.contains("1099-div")
        || lower_text.contains("1099-int")
        || lower_text.contains("1099-b")
    {
        ("1099_composite", Some("1099 composite".to_string()))
    } else if lower_name.contains("1095-c") || lower_name.contains("1095c") {
        ("form_1095c", Some("Form 1095-C".to_string()))
    } else if lower_name.contains("529") || lower_text.contains("529 plan") {
        ("form_529", Some("529 statement".to_string()))
    } else if lower_name.contains("4868")
        || lower_name.contains("extension")
        || lower_text.contains("application for automatic extension")
        || lower_text.contains("personal income tax extension")
    {
        ("extension", Some("Extension".to_string()))
    } else if lower_name.contains("payment")
        && (lower_name.contains("irs") || lower_name.contains("confirm"))
        || lower_text.contains("payment has been submitted")
        || lower_text.contains("confirmation number")
    {
        (
            "payment_confirmation",
            Some("Payment confirmation".to_string()),
        )
    } else if lower_name.contains("dependent care")
        || lower_name.contains("day camp")
        || lower_name.contains("after school")
        || lower_name.contains("camp")
        || lower_name.contains("brightwheel")
        || lower_name.contains("difference card")
    {
        ("dependent_care", Some("Dependent care receipt".to_string()))
    } else if lower_name.contains("1040")
        || lower_name.contains("it-201")
        || lower_name.contains("it201")
        || lower_name.contains("taxreturn")
        || lower_name.contains("tax return")
        || lower_name.contains("return") && lower_text.contains("form 1040")
    {
        let jurisdiction = if lower_name.contains("it-201")
            || lower_name.contains("it201")
            || lower_text.contains("new york")
        {
            Some("NY".to_string())
        } else {
            Some("federal".to_string())
        };
        (
            "filed_return",
            Some(if jurisdiction.as_deref() == Some("NY") {
                "IT-201".to_string()
            } else {
                "Form 1040".to_string()
            }),
        )
    } else if lower_name.contains("schedule")
        || lower_name.contains("form ")
        || lower_text.contains("schedule b")
        || lower_text.contains("schedule d")
    {
        ("form_schedule", Some("Form/schedule".to_string()))
    } else if lower_name.contains("notice") || lower_name.contains("letter") {
        ("correspondence", Some("Correspondence".to_string()))
    } else {
        ("other", None)
    };

    let extraction_method = if has_text || mime == "application/pdf" && !is_image {
        "text".to_string()
    } else if is_image {
        "ocr".to_string()
    } else {
        "none".to_string()
    };
    let extraction_status = if has_text {
        "extracted".to_string()
    } else if is_image {
        "ocr_pending".to_string()
    } else {
        "pending".to_string()
    };
    DocumentClassification {
        tax_year,
        jurisdiction: Some("federal".to_string()),
        document_family: family.to_string(),
        document_subtype: subtype,
        issuer_name: None,
        issuer_id_masked: None,
        is_out_of_scope: false,
        extraction_method,
        extraction_status,
    }
}

/// Detect a four-digit tax year, preferring filename and explicit labels.
pub fn detect_year(filename: &str, text: &str) -> Option<i32> {
    let filename_lower = filename.to_lowercase();
    if let Some(year) = Regex::new(r"(?i)(?:tax[ _-]?year[ _-]?|for the year[^0-9]{0,30}|w-?2[ _-]?|k-?1[ _-]?|schedule k-?1[^0-9]{0,80}|_(202[0-9])_)").ok().and_then(|re| {
        re.captures(&filename_lower)
            .and_then(|c| c.get(1).and_then(|m| m.as_str().parse::<i32>().ok()))
    })
        && (2000..=2100).contains(&year) {
            return Some(year);
        }
    let year_re = Regex::new(r"\b(20\d{2})\b").ok()?;
    // Prefer explicit "tax year" labels in text.
    let lower = text.to_lowercase();
    for pattern in ["tax year", "for the year", "for tax year"] {
        if let Some(pos) = lower.find(pattern) {
            let window = &text[pos..text.len().min(pos + 80)];
            if let Some(captures) = year_re.captures(window)
                && let Some(year) = captures.get(1).and_then(|m| m.as_str().parse::<i32>().ok())
                && (2010..=2030).contains(&year)
            {
                return Some(year);
            }
        }
    }
    year_re
        .captures_iter(filename)
        .chain(year_re.captures_iter(text))
        .filter_map(|c| c.get(1).and_then(|m| m.as_str().parse::<i32>().ok()))
        .find(|year| (2010..=2030).contains(year))
}

/// Extract fields and K-1 allocations for a classified document.
pub fn extract_outcome(
    filename: &str,
    text: &str,
    sheets: &[crate::bx_wealth::extract::SheetRows],
    mime: &str,
    extraction_method_override: Option<&str>,
) -> ExtractOutcome {
    extract_outcome_with_family(
        filename,
        text,
        sheets,
        mime,
        extraction_method_override,
        None,
    )
}

/// Extract fields, optionally forcing a known document family (for example a
/// browser pay-slip upload whose file name may be generic).
pub fn extract_outcome_with_family(
    filename: &str,
    text: &str,
    sheets: &[crate::bx_wealth::extract::SheetRows],
    mime: &str,
    extraction_method_override: Option<&str>,
    forced_family: Option<&str>,
) -> ExtractOutcome {
    let mut classification = classify(filename, text, mime);
    if let Some(family) = forced_family {
        classification.document_family = family.to_string();
        classification.is_out_of_scope = false;
        classification.document_subtype = match family {
            "pay_slip" => Some("Pay slip".to_string()),
            _ => classification.document_subtype,
        };
    }
    if let Some(method) = extraction_method_override {
        classification.extraction_method = method.to_string();
    }
    let is_ocr =
        classification.extraction_method == "ocr" || extraction_method_override == Some("ocr");
    let mut outcome = ExtractOutcome {
        classification: classification.clone(),
        fields: Vec::new(),
        k1_allocations: Vec::new(),
    };
    if classification.is_out_of_scope {
        return outcome;
    }
    let tax_year = classification.tax_year.unwrap_or(2025);
    let fields = match classification.document_family.as_str() {
        "filed_return" => filed_return::extract(filename, text, tax_year),
        "form_schedule" => filed_return::extract(filename, text, tax_year),
        "w2" => w2::extract(text, tax_year),
        "pay_slip" => pay_slip::extract(text),
        "1099_composite" => income_1099::extract(text, tax_year),
        "k1" => {
            let (fields, allocations) = k1::extract(text, tax_year);
            outcome.k1_allocations.extend(allocations);
            fields
        }
        "k1_summary" | "ptet_summary" => {
            let (fields, allocations) = k1_summary::extract(text, sheets, tax_year);
            outcome.k1_allocations.extend(allocations);
            fields
        }
        "extension" | "payment_confirmation" => extensions::extract(filename, text, tax_year),
        _ => Vec::new(),
    };
    outcome.fields = fields
        .into_iter()
        .map(|mut field| {
            if is_ocr {
                field.extraction_method = "ocr".to_string();
                field.requires_confirmation = true;
                field.confidence = Some(field.confidence.unwrap_or(Decimal::new(80, 2)));
            }
            field
        })
        .collect();
    if is_ocr {
        outcome.classification.extraction_method = "ocr".to_string();
        if !outcome.fields.is_empty() {
            outcome.classification.extraction_status = "ocr_extracted".to_string();
        } else if extraction_method_override.is_some() {
            outcome.classification.extraction_status = "needs_review".to_string();
        }
    }
    if !outcome.fields.is_empty() {
        outcome.classification.extraction_status = if is_ocr {
            "ocr_extracted".to_string()
        } else {
            "extracted".to_string()
        };
    } else if classification.extraction_method == "text" {
        outcome.classification.extraction_status = "needs_review".to_string();
    }
    if outcome.classification.document_family == "pay_slip"
        && outcome.classification.tax_year.is_none()
    {
        outcome.classification.tax_year = pay_slip::tax_year_from_fields(&outcome.fields);
    }
    // Extract issuer/entity identifiers where present.
    if outcome.classification.issuer_name.is_none()
        && outcome.classification.document_family == "pay_slip"
    {
        outcome.classification.issuer_name = outcome
            .fields
            .iter()
            .find(|field| field.field_key == "pay_slip.employer")
            .map(|field| field.value.clone());
    }
    if outcome.classification.issuer_name.is_none() {
        outcome.classification.issuer_name = extract_employer_or_payer(text);
    }
    if outcome.classification.issuer_id_masked.is_none() {
        outcome.classification.issuer_id_masked =
            extract_ein(text).map(|value| mask_identifier(&value));
    }
    outcome
}

/// Parse an amount string into a Decimal, handling $, commas, parentheses and negatives.
pub fn parse_amount(value: &str) -> Option<Decimal> {
    let normalized = crate::bx_wealth::extract::text::monetary_value(value)?;
    let cleaned = normalized.trim().trim_end_matches('.').trim_matches('"');
    if cleaned.is_empty() || cleaned == "-" {
        return None;
    }
    Decimal::from_str(cleaned).ok()
}

/// Extract all amount-like tokens from a line.
pub fn amount_tokens(line: &str) -> Vec<Decimal> {
    let Ok(re) = Regex::new(r"\(?\$?-?[\d,]+(?:\.\d+)?\)?") else {
        return Vec::new();
    };
    re.find_iter(line)
        .filter_map(|m| {
            let token = m.as_str();
            // Ignore bare years.
            if token.len() == 4
                && token.chars().all(|c| c.is_ascii_digit())
                && (token.starts_with("20") || token.starts_with("19"))
            {
                return None;
            }
            parse_amount(token)
        })
        .collect()
}

/// Find the amount associated with one of `labels` (same line or next line).
pub fn find_amount(text: &str, labels: &[&str]) -> Option<Decimal> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let lower_labels: Vec<String> = labels.iter().map(|l| l.to_lowercase()).collect();
    for (index, line) in lines.iter().enumerate() {
        let lower = line.to_lowercase();
        for label in &lower_labels {
            if let Some(pos) = lower.find(label) {
                let after = &line[pos + label.len()..];
                let tokens = amount_tokens(after);
                if let Some(value) = tokens.last().copied() {
                    return Some(value);
                }
                // Handle values placed before labels in PDF columns.
                let before = &line[..pos];
                let before_tokens = amount_tokens(before);
                if let Some(value) = before_tokens.last().copied() {
                    return Some(value);
                }
                if let Some(next) = lines.get(index + 1)
                    && let Some(value) = amount_tokens(next).last().copied()
                {
                    return Some(value);
                }
            }
        }
    }
    None
}

/// Find all amounts on lines containing a label.
pub fn find_all_amounts(text: &str, label: &str) -> Vec<Decimal> {
    let lower_label = label.to_lowercase();
    text.lines()
        .filter(|line| line.to_lowercase().contains(&lower_label))
        .flat_map(amount_tokens)
        .collect()
}

fn extract_employer_or_payer(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if let Some(rest) = lower.strip_prefix("employer:") {
            let _ = rest;
            if let Some(colon) = trimmed.find(':') {
                let value = trimmed[colon + 1..].trim();
                if !value.is_empty() {
                    return Some(value.chars().take(120).collect());
                }
            }
        }
        if lower.contains("payer:")
            && let Some(colon) = trimmed.find(':')
        {
            let value = trimmed[colon + 1..].trim();
            if !value.is_empty() {
                return Some(value.chars().take(120).collect());
            }
        }
        if lower.contains("blackstone administrative")
            || lower.contains("the leffell school")
            || lower.contains("charles schwab")
            || lower.contains("merrill")
        {
            return Some(trimmed.chars().take(120).collect());
        }
    }
    None
}

/// Extract a raw EIN (formatted `12-3456789` or digits) from text.
pub fn extract_ein(text: &str) -> Option<String> {
    let re = Regex::new(r"\b\d{2}-\d{7}\b").ok()?;
    re.find(text).map(|m| m.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_w2_and_detects_year() {
        let c = classify(
            "Lior W2.pdf",
            "Form W-2 Wage and Tax Statement 2025",
            "application/pdf",
        );
        assert_eq!(c.document_family, "w2");
        assert_eq!(c.tax_year, Some(2025));
        assert!(!c.is_out_of_scope);
    }

    #[test]
    fn classifies_israeli_and_old_documents_out_of_scope() {
        let israeli = classify("דוח 2025.pdf", "הצהרה", "application/pdf");
        assert_eq!(israeli.document_family, "out_of_scope");
        assert!(israeli.is_out_of_scope);
        let old = classify("2019_TaxReturn.pdf", "Form 1040 2019", "application/pdf");
        assert!(old.is_out_of_scope);
        assert_eq!(old.document_family, "out_of_scope");
    }

    #[test]
    fn classifies_form_schedule() {
        let c = classify(
            "Schedule B 2025.pdf",
            "SCHEDULE B Interest",
            "application/pdf",
        );
        assert_eq!(c.document_family, "form_schedule");
    }

    #[test]
    fn parses_display_amounts() {
        assert_eq!(parse_amount("$593,423"), Some(Decimal::from(593_423)));
        assert_eq!(parse_amount("(1,250.50)"), Some(Decimal::new(-125050, 2)));
        assert_eq!(parse_amount("-"), None);
    }

    mod coverage_tests {
        use super::*;
        use crate::bx_wealth::extract::SheetRows;
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        fn xlsx_fixture() -> Vec<u8> {
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let files = [
                (
                    "[Content_Types].xml",
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
                ),
                (
                    "_rels/.rels",
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
                ),
                (
                    "xl/workbook.xml",
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="Federal" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
                ),
                (
                    "xl/_rels/workbook.xml.rels",
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
                ),
                (
                    "xl/worksheets/sheet1.xml",
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Box 1</t></is></c><c r="B1"><v>123.45</v></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>Total</t></is></c><c r="B2"><v>456.78</v></c></row>
</sheetData>
</worksheet>"#,
                ),
            ];
            for (name, content) in files {
                zip.start_file(name, options).expect("start file");
                zip.write_all(content.as_bytes()).expect("write file");
            }
            zip.finish().expect("finish").into_inner()
        }

        #[test]
        fn classifies_remaining_families_and_detects_years() {
            let cases = [
                (
                    "2025 PTET summary.pdf",
                    "",
                    "application/pdf",
                    "ptet_summary",
                ),
                ("2025 1095-C.pdf", "", "application/pdf", "form_1095c"),
                ("2025 529 statement.pdf", "", "application/pdf", "form_529"),
                (
                    "IRS payment confirmation.pdf",
                    "",
                    "application/pdf",
                    "payment_confirmation",
                ),
                (
                    "note.txt",
                    "Payment has been submitted\nConfirmation number: 123",
                    "text/plain",
                    "payment_confirmation",
                ),
                (
                    "2025 day camp receipt.png",
                    "",
                    "image/png",
                    "dependent_care",
                ),
                (
                    "IRS notice 2025.pdf",
                    "",
                    "application/pdf",
                    "correspondence",
                ),
                ("mystery 2025.pdf", "mystery", "application/pdf", "other"),
                (
                    "2025 Form 8995-A.pdf",
                    "Form 8995-A",
                    "application/pdf",
                    "form_schedule",
                ),
            ];
            for (name, text, mime, family) in cases {
                let classification = classify(name, text, mime);
                assert_eq!(classification.document_family, family, "{name}");
            }
            let image = classify("2025 day camp receipt.png", "", "image/png");
            assert_eq!(image.extraction_method, "ocr");
            assert_eq!(image.extraction_status, "ocr_pending");

            assert_eq!(detect_year("return_2025_data.pdf", ""), Some(2025));
            assert_eq!(detect_year("document.pdf", "Tax year 2024"), Some(2024));
            assert_eq!(detect_year("document.pdf", "no year"), None);
        }

        #[test]
        fn extract_outcome_covers_dispatch_statuses_and_issuer_metadata() {
            let schedule = extract_outcome(
                "2025 Form 8995-A.pdf",
                "Adjusted gross income: 100.00",
                &[],
                "application/pdf",
                None,
            );
            assert_eq!(schedule.classification.document_family, "form_schedule");
            assert!(!schedule.fields.is_empty());

            let other = extract_outcome("notes.txt", "Just some notes", &[], "text/plain", None);
            assert_eq!(other.classification.document_family, "other");
            assert!(other.fields.is_empty());
            assert_eq!(other.classification.extraction_status, "needs_review");

            let ocr_empty = extract_outcome("2025 W2.png", "", &[], "image/png", Some("ocr"));
            assert_eq!(ocr_empty.classification.extraction_status, "needs_review");

            let issuer = extract_outcome(
                "2025 W2.txt",
                "Employer: Acme Corp\nEIN: 12-3456789\nWages, tips, other comp: 1000.00",
                &[],
                "text/plain",
                None,
            );
            assert_eq!(
                issuer.classification.issuer_name.as_deref(),
                Some("Acme Corp")
            );
            assert_eq!(
                issuer.classification.issuer_id_masked.as_deref(),
                Some("****6789")
            );
        }

        #[test]
        fn amount_helpers_cover_before_next_line_and_year_filtering() {
            assert_eq!(parse_amount(" - "), None);
            assert_eq!(parse_amount("\"\""), None);
            assert_eq!(
                amount_tokens("2025 19 2024 100.50"),
                vec![Decimal::from(19), Decimal::new(10050, 2)]
            );
            assert_eq!(amount_tokens("no numbers"), Vec::<Decimal>::new());
            assert_eq!(
                find_amount("1,234.56 Total tax\n", &["total tax"]),
                Some(Decimal::new(123456, 2))
            );
            assert_eq!(
                find_amount("Total tax\n2,500.00\n", &["total tax"]),
                Some(Decimal::from(2500))
            );
            assert_eq!(find_amount("Total tax 2025\n", &["total tax"]), None);
            assert_eq!(find_amount("nothing", &["missing"]), None);
            assert_eq!(
                find_all_amounts("Total tax 100\nTotal tax 200\nOther 300", "total tax"),
                vec![Decimal::from(100), Decimal::from(200)]
            );
            assert_eq!(
                extract_employer_or_payer("Employer:\nPayer: Acme Payer\n"),
                Some("Acme Payer".to_string())
            );
            assert_eq!(
                extract_employer_or_payer("Blackstone Administrative Services"),
                Some("Blackstone Administrative Services".to_string())
            );
            assert_eq!(extract_employer_or_payer("nothing"), None);
            assert_eq!(
                extract_ein("EIN: 12-3456789"),
                Some("12-3456789".to_string())
            );
            assert_eq!(extract_ein("none"), None);
        }

        #[test]
        fn spreadsheet_sheets_reads_valid_workbooks_and_ignores_invalid_ones() {
            let sheets = spreadsheet_sheets(&xlsx_fixture());
            assert_eq!(sheets.len(), 1);
            assert_eq!(sheets[0].name, "Federal");
            assert!(
                sheets[0]
                    .rows
                    .iter()
                    .any(|row| row.contains(&"Box 1".to_string()))
            );
            assert!(spreadsheet_sheets(b"not a workbook").is_empty());
            let empty_sheet = SheetRows {
                name: "Empty".to_string(),
                rows: vec![vec!["a".to_string()]],
            };
            assert_eq!(empty_sheet.rows.len(), 1);
        }

        #[test]
        fn classifies_pay_slips_and_forces_upload_family() {
            let named = classify(
                "2026 Pay Slip.pdf",
                "Pay Date: 12/31/2026\nGross Pay: 100.00\nNet Pay: 80.00",
                "application/pdf",
            );
            assert_eq!(named.document_family, "pay_slip");
            assert_eq!(named.document_subtype.as_deref(), Some("Pay slip"));
            let text_detected = classify(
                "document.pdf",
                "Earnings Statement\nPay Date 12/31/2026\nGross Pay 100\nNet Pay 80",
                "application/pdf",
            );
            assert_eq!(text_detected.document_family, "pay_slip");
            let generic = extract_outcome_with_family(
                "document.txt",
                "Employer: Acme\nPay Date: 12/31/2026\nGross Pay: 100.00",
                &[],
                "text/plain",
                None,
                Some("pay_slip"),
            );
            assert_eq!(generic.classification.document_family, "pay_slip");
            assert_eq!(generic.classification.tax_year, Some(2026));
            assert_eq!(generic.classification.issuer_name.as_deref(), Some("Acme"));
            assert!(
                generic
                    .fields
                    .iter()
                    .any(|field| field.field_key == "pay_slip.gross_pay")
            );
        }
    }
}
