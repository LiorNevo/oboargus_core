//! BX Wealth parser fixtures.

use obolargus_core::bx_wealth::parse::capital_call::parse_page as parse_capital_call;
use obolargus_core::bx_wealth::parse::distribution::parse_page as parse_distribution;
use obolargus_core::bx_wealth::parse::investor_statement::parse_page as parse_investor;

#[test]
fn capital_call_fixture_parses_fund_and_total() {
    let text = "Capital CallFEBRUARY 12, 2026\nDue on February 23, 2026\n\
                Real Estate BREP X Altus Affordable Housing Portfolio 8/13/2025 2025 Annual Period - - 220.46 220.46 - 220.46\n\
                Total Amount Due By 2/23/2026 $14,094.10";
    let parsed = parse_capital_call(text).unwrap();
    assert_eq!(parsed.contributions.len(), 1);
    assert_eq!(parsed.contributions[0].fund_code, "BREP X");
    assert!(parsed.total_amount_due.is_some());
}

#[test]
fn distribution_fixture_parses_net_and_withholding() {
    let text = "FEBRUARY 25, 2026\n\
                Blackstone Real Estate Holdings (Offshore) X-ESC L.P. Count Last Mile Logistics Portfolio 9.17 9.19 - - - 18.36 - - - (1.00) - 17.36";
    let rows = parse_distribution(text).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fund_code, "BREP X");
    assert_eq!(rows[0].withholdings.len(), 1);
}

#[test]
fn investor_statement_fixture_parses_fund_value() {
    let text = "As of September 30, 2026\n\
                Real Estate BREP X - - 49,922 49,922 968 - 48,954 65,700 - 65,700";
    let rows = parse_investor(text).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fund_code, "BREP X");
    assert_eq!(rows[0].total_unrealized_value.to_string(), "65700");
}

#[test]
fn tax_fixture_parses_key_totals_and_lines() {
    use obolargus_core::bx_wealth::parse::tax::parse_page as parse_tax;
    let parsed = parse_tax(
        "Box 1 Ordinary business income (loss) 1,234\n\
         Box 9a Net long-term capital gain (loss) 56\n\
         Total distributive share 1,290",
    )
    .unwrap();
    assert_eq!(parsed.key_totals.len(), 3);
    assert_eq!(parsed.line_items.len(), 3);
    assert_eq!(parsed.form_type, "K-1");
}

#[test]
fn bx_equity_fixture_parses_units_value_and_distributions() {
    use obolargus_core::bx_wealth::parse::bx_equity::parse_page as parse_equity;
    let parsed = parse_equity(
        "BX Equity Statement - As of October 1, 2026\n\
         Total BX Units  3,808 1,259 (536) 723 2,282 267 2,549\n\
         Value @ $120/share $273,840 $32,040 $305,880\n\
         Common Units 2/17/2026  $ 1.49 218 - 162 380 1,474 1,854  $ 2,762.46",
    )
    .unwrap();
    assert_eq!(parsed.total_awards_settled.to_string(), "2549");
    assert_eq!(parsed.value_per_unit.to_string(), "120");
    assert_eq!(parsed.total_value.to_string(), "305880");
    assert_eq!(parsed.distributions.len(), 1);
}

#[test]
fn bx_distribution_account_summary_parses_units_rate_and_sources() {
    use obolargus_core::bx_wealth::extract::{DocumentText, TextPage};
    use obolargus_core::bx_wealth::parse::bx_distribution::parse;

    let text = "Blackstone Distributions Summary - February 12, 2024\n\
                Delivered Common Stock in Brokerage 65\n\
                Undelivered Common Units Entitled to Distributions 784\n\
                Total Common Units Entitled to Distributions 849\n\
                Distribution per Unit $0.94\n\
                Gross Common Distribution $798.06\n\
                Net Common Distribution $798.06\n\
                Net Distribution Payment Sources\n\
                Wire Payments  $ -\n\
                Merrill Lynch Brokerage Payment 61.10\n\
                Payroll Payments (1) 736.96\n\
                Net Distribution $798.06";
    let document = DocumentText {
        pages: vec![TextPage {
            page: 1,
            text: text.to_string(),
        }],
    };
    let parsed = parse(&document).expect("bx account summary");
    assert_eq!(
        parsed.effective_date,
        chrono::NaiveDate::from_ymd_opt(2024, 2, 12)
    );
    assert_eq!(parsed.delivered_units.to_string(), "65");
    assert_eq!(parsed.undelivered_units.to_string(), "784");
    assert_eq!(parsed.total_units.to_string(), "849");
    assert_eq!(parsed.distribution_per_unit.to_string(), "0.94");
    assert_eq!(parsed.gross_amount.to_string(), "798.06");
    assert_eq!(parsed.net_amount.to_string(), "798.06");
    assert_eq!(parsed.payment_sources.len(), 3);
    assert_eq!(parsed.payment_sources[0].0, "Wire Payments");
    assert_eq!(parsed.payment_sources[2].1.to_string(), "736.96");
}
