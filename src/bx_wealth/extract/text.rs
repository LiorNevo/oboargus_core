//! Shared text normalization for extracted pages and spreadsheet rows.

/// Split a text block into trimmed, non-empty lines.
pub fn meaningful_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Collapse whitespace in a cell or line.
pub fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Join a spreadsheet row with a stable separator for line-based parsers.
pub fn row_line(row: &[String]) -> String {
    row.iter()
        .map(|cell| collapse_whitespace(cell))
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Parse a displayed monetary value into a decimal string.
///
/// Handles `$`, commas, parentheses for negatives, and surrounding whitespace.
pub fn monetary_value(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return None;
    }
    let negative = trimmed.starts_with('(') && trimmed.ends_with(')');
    let cleaned = trimmed
        .trim_matches(['(', ')'])
        .replace(['$', ','], "")
        .replace(' ', "");
    if cleaned.is_empty() {
        return None;
    }
    Some(if negative {
        format!("-{cleaned}")
    } else {
        cleaned
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monetary_values_handle_display_formatting() {
        assert_eq!(monetary_value("$1,234.56").as_deref(), Some("1234.56"));
        assert_eq!(monetary_value("(7.50)").as_deref(), Some("-7.50"));
        assert_eq!(monetary_value("-"), None);
    }

    #[test]
    fn lines_drop_blank_edges() {
        assert_eq!(
            meaningful_lines("  a \n\n b  "),
            vec!["a".to_string(), "b".to_string()]
        );
    }
}
