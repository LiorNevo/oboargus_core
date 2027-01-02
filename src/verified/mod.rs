//! Verus-verified slices of the shared domain crate.
//!
//! The first slice covers the inclusive day walk used by range market-data
//! loads, where an off-by-one changes which dates are synced.

use vstd::prelude::*;

verus! {

/// Offsets `0..count`, one per inclusive day of a date range.
pub fn day_offsets(count: u64) -> (offsets: Vec<u64>)
    ensures
        offsets@.len() == count as int,
        forall|index: int| 0 <= index < offsets@.len() ==> offsets@[index] == index as u64,
{
    let mut offsets: Vec<u64> = Vec::new();
    let mut index: u64 = 0;
    while index < count
        invariant
            index <= count,
            offsets@.len() == index as int,
            forall|position: int|
                0 <= position < offsets@.len() ==> offsets@[position] == position as u64,
        decreases count - index,
    {
        offsets.push(index);
        index += 1;
    }
    offsets
}

/// Whether a holdings share in basis points is within `0..=100` and leaves a
/// non-negative realized share after the 20-point realized offset.
pub fn valid_share_basis_points(share_bp: u64) -> (valid: bool)
    ensures
        valid == (20 <= share_bp && share_bp <= 100),
{
    if share_bp < 20 {
        false
    } else {
        share_bp <= 100
    }
}

/// Whether an ASCII code is allowed in an MCP tool name: lowercase letter,
/// digit, or underscore.
#[allow(clippy::manual_range_contains)]
pub fn valid_mcp_tool_name_code(code: u64) -> (valid: bool)
    ensures
        valid == ((97 <= code && code <= 122)
            || (48 <= code && code <= 57)
            || code == 95),
{
    (97 <= code && code <= 122) || (48 <= code && code <= 57) || code == 95
}

/// Whether a document search result limit is within the documented 1..=20
/// bounds (FR-007 of spec 050).
#[allow(clippy::manual_range_contains)]
pub fn valid_search_limit(limit: u64) -> (valid: bool)
    ensures
        valid == (1 <= limit && limit <= 20),
{
    1 <= limit && limit <= 20
}

/// Whether an embedding vector has at least one dimension.
pub fn valid_embedding_dimensions(dimensions: u64) -> (valid: bool)
    ensures
        valid == (dimensions > 0),
{
    dimensions > 0
}

/// Whether a root ordinal is within the three fixed portfolio tree roots.
pub fn valid_portfolio_root_ordinal(ordinal: u64) -> (valid: bool)
    ensures
        valid == (ordinal < 3),
{
    ordinal < 3
}

/// Whether a trimmed portfolio name has a character count in `1..=200`.
#[allow(clippy::manual_range_contains)]
pub fn valid_portfolio_name_length(length: u64) -> (valid: bool)
    ensures
        valid == (1 <= length && length <= 200),
{
    1 <= length && length <= 200
}

/// Whether a tax forecast horizon has the fixed five-year length (spec 051).
pub fn valid_tax_forecast_horizon(years: u64) -> (valid: bool)
    ensures
        valid == (years == 5),
{
    years == 5
}

/// Whether a tax calendar year is within the supported `2000..=2100` range.
#[allow(clippy::manual_range_contains)]
pub fn valid_tax_year(year: i64) -> (valid: bool)
    ensures
        valid == (2000 <= year && year <= 2100),
{
    2000 <= year && year <= 2100
}

/// Whether a tax archive scan limit is in `1..=500` documents.
#[allow(clippy::manual_range_contains)]
pub fn valid_tax_archive_limit(limit: u64) -> (valid: bool)
    ensures
        valid == (1 <= limit && limit <= 500),
{
    1 <= limit && limit <= 500
}

/// Whether pay-slip period day bounds form a valid inclusive span in one year.
#[allow(clippy::manual_range_contains)]
pub fn valid_pay_slip_period(start_day: u64, end_day: u64) -> (valid: bool)
    ensures
        valid == (1 <= start_day && start_day <= end_day && end_day <= 366),
{
    1 <= start_day && start_day <= end_day && end_day <= 366
}

/// Whether a Unicode scalar value is the NUL character stripped before
/// storing extracted document text in PostgreSQL.
#[allow(clippy::manual_range_contains)]
pub fn is_nul_char(code: u32) -> (is_nul: bool)
    ensures
        is_nul == (code == 0),
{
    code == 0
}

/// Whether a TD Bank CSV row index refers to a data row after the header.
pub fn valid_td_bank_data_row(row_index: u64) -> (valid: bool)
    ensures
        valid == (row_index >= 1),
{
    row_index >= 1
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_contiguous_and_cover_the_span() {
        assert_eq!(day_offsets(0), Vec::<u64>::new());
        assert_eq!(day_offsets(1), vec![0]);
        assert_eq!(day_offsets(4), vec![0, 1, 2, 3]);
    }

    #[test]
    fn mcp_tool_name_codes_are_restricted_to_snake_case() {
        for code in [
            b'a' as u64,
            b'z' as u64,
            b'0' as u64,
            b'9' as u64,
            b'_' as u64,
        ] {
            assert!(valid_mcp_tool_name_code(code));
        }
        for code in [
            b'A' as u64,
            b'-' as u64,
            b'.' as u64,
            b' ' as u64,
            b'/' as u64,
        ] {
            assert!(!valid_mcp_tool_name_code(code));
        }
    }

    #[test]
    fn allocation_share_bounds_hold() {
        assert!(!valid_share_basis_points(19));
        assert!(valid_share_basis_points(20));
        assert!(valid_share_basis_points(100));
        assert!(!valid_share_basis_points(101));
    }

    #[test]
    fn embedding_dimensions_must_be_positive() {
        assert!(!valid_embedding_dimensions(0));
        assert!(valid_embedding_dimensions(1));
    }

    #[test]
    fn portfolio_tree_bounds_hold() {
        assert!(valid_portfolio_root_ordinal(0));
        assert!(valid_portfolio_root_ordinal(2));
        assert!(!valid_portfolio_root_ordinal(3));
        assert!(!valid_portfolio_name_length(0));
        assert!(valid_portfolio_name_length(1));
        assert!(valid_portfolio_name_length(200));
        assert!(!valid_portfolio_name_length(201));
    }

    #[test]
    fn nul_character_filter_matches_only_zero() {
        assert!(is_nul_char(0));
        assert!(!is_nul_char(b'A' as u32));
        assert!(!is_nul_char(0x20));
    }

    #[test]
    fn td_bank_data_rows_start_after_the_header() {
        assert!(!valid_td_bank_data_row(0));
        assert!(valid_td_bank_data_row(1));
        assert!(valid_td_bank_data_row(1104));
    }

    #[test]
    fn tax_bounds_hold() {
        assert!(valid_tax_forecast_horizon(5));
        assert!(!valid_tax_forecast_horizon(4));
        assert!(valid_tax_year(2000));
        assert!(valid_tax_year(2100));
        assert!(!valid_tax_year(1999));
        assert!(!valid_tax_year(2101));
        assert!(!valid_tax_archive_limit(0));
        assert!(valid_tax_archive_limit(1));
        assert!(valid_tax_archive_limit(500));
        assert!(!valid_tax_archive_limit(501));
        assert!(!valid_pay_slip_period(0, 10));
        assert!(valid_pay_slip_period(1, 1));
        assert!(valid_pay_slip_period(1, 366));
        assert!(!valid_pay_slip_period(10, 9));
        assert!(!valid_pay_slip_period(1, 367));
    }
}
