//! Canonical BX Wealth fund registry and alias resolution.
//!
//! The corpus names the same vehicle several ways (short code, legal name,
//! ESC/offshore/CYM vehicle). The parser resolves every reference through this
//! registry and reports an unknown fund instead of guessing.

/// One canonical fund definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FundDefinition {
    /// Short display code, e.g. `BREP X`.
    pub short_code: &'static str,
    /// Full legal partnership name.
    pub legal_name: &'static str,
    /// Strategy slug.
    pub strategy: &'static str,
    /// Known legal/vehicle aliases.
    pub aliases: &'static [&'static str],
}

/// The 15 active funds from the 2026-09-30 investor statement.
pub const FUNDS: &[FundDefinition] = &[
    FundDefinition {
        short_code: "BREP Asia III",
        legal_name: "Blackstone Real Estate Partners Asia III",
        strategy: "real_estate",
        aliases: &[
            "Blackstone Real Estate Holdings Asia III - ESC L.P.",
            "BREPA III",
        ],
    },
    FundDefinition {
        short_code: "BREP Europe VI",
        legal_name: "Blackstone Real Estate Partners Europe VI",
        strategy: "real_estate",
        aliases: &[
            "Blackstone Real Estate Holdings Europe VI ESC L.P.",
            "BREPE VI",
        ],
    },
    FundDefinition {
        short_code: "BREP Europe VII",
        legal_name: "Blackstone Real Estate Partners Europe VII",
        strategy: "real_estate",
        aliases: &[
            "Blackstone Real Estate Holdings Europe VII ESC L.P.",
            "BREPE VII",
        ],
    },
    FundDefinition {
        short_code: "BREP X",
        legal_name: "Blackstone Real Estate Partners X",
        strategy: "real_estate",
        aliases: &[
            "Blackstone Real Estate Holdings X-ESC L.P.",
            "Blackstone Real Estate Holdings (Offshore) X-ESC L.P.",
            "BREP X-ESC L.P.",
        ],
    },
    FundDefinition {
        short_code: "BCP Asia II",
        legal_name: "Blackstone Capital Partners Asia II",
        strategy: "private_equity",
        aliases: &[
            "Blackstone Asia Family Investment Partnership II - ESC CYM LP",
            "BCP Asia II L.P.",
        ],
    },
    FundDefinition {
        short_code: "BCP VIII",
        legal_name: "Blackstone Capital Partners VIII",
        strategy: "private_equity",
        aliases: &[
            "Blackstone Family Investment Partnership VIII - ESC L.P.",
            "BCP VIII L.P.",
        ],
    },
    FundDefinition {
        short_code: "BCP IX",
        legal_name: "Blackstone Capital Partners IX",
        strategy: "private_equity",
        aliases: &[
            "Blackstone Family Investment Partnership IX - ESC L.P.",
            "BCP IX L.P.",
        ],
    },
    FundDefinition {
        short_code: "BEP III",
        legal_name: "Blackstone Energy Partners III",
        strategy: "private_equity",
        aliases: &[
            "Blackstone Energy Family Investment Partnership III - ESC LP",
            "Blackstone Energy  Family Investment Partnership CYM III - ESC LP",
            "BEP III L.P.",
        ],
    },
    FundDefinition {
        short_code: "BETP IV",
        legal_name: "Blackstone Energy Transition Partners IV",
        strategy: "private_equity",
        aliases: &[
            "Blackstone Energy Transition Family Investment Partnership IV - ESC LP",
            "Blackstone Energy Transition Family Investment Partnership IV CYM - ESC LP",
            "BETP IV L.P.",
        ],
    },
    FundDefinition {
        short_code: "Core Equity II",
        legal_name: "Blackstone Core Equity Partners II",
        strategy: "private_equity",
        aliases: &["BCEP II", "Core Equity II L.P."],
    },
    FundDefinition {
        short_code: "BTOF IV",
        legal_name: "Blackstone Tactical Opportunities Fund IV",
        strategy: "tactical_opportunities",
        aliases: &[
            "Blackstone Family Tactical Opportunities Investment Partnership IV ESC LP",
            "Blackstone Family Tactical Opportunities Investment Partnership IV ESC AIV LP",
            "Blackstone Family Tactical Opportunities Investment Partnership IV ESC CYM AIV-F LP",
            "BTOF IV L.P.",
        ],
    },
    FundDefinition {
        short_code: "BXG",
        legal_name: "Blackstone Growth",
        strategy: "growth_equity",
        aliases: &[
            "Blackstone Family Investment Partnership Growth - ESC LP",
            "BXG L.P.",
        ],
    },
    FundDefinition {
        short_code: "BXG II",
        legal_name: "Blackstone Growth II",
        strategy: "growth_equity",
        aliases: &[
            "Blackstone Family Investment Partnership Growth II - ESC LP",
            "BXG II L.P.",
        ],
    },
    FundDefinition {
        short_code: "BXLS V",
        legal_name: "Blackstone Life Sciences V",
        strategy: "life_sciences",
        aliases: &["BXLS Family Investment Partnership CYM V - ESC LP"],
    },
    FundDefinition {
        short_code: "BXLS VI",
        legal_name: "Blackstone Life Sciences VI",
        strategy: "life_sciences",
        aliases: &["BXLS Family Investment Partnership CYM VI - ESC LP"],
    },
];

/// Normalize a fund reference for comparison.
pub fn normalize_fund_reference(value: &str) -> String {
    let without_punctuation: String = value
        .to_lowercase()
        .chars()
        .filter(|character| *character != '.' && *character != ',')
        .collect();
    without_punctuation
        .replace(['(', ')', '-', '_', '/'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Resolve a fund reference by short code, legal name, or alias.
pub fn resolve_fund(reference: &str) -> Option<&'static FundDefinition> {
    let target = normalize_fund_reference(reference);
    FUNDS.iter().find(|fund| {
        normalize_fund_reference(fund.short_code) == target
            || normalize_fund_reference(fund.legal_name) == target
            || fund
                .aliases
                .iter()
                .any(|alias| normalize_fund_reference(alias) == target)
    })
}

/// Resolve a fund reference found inside a longer filename or text block.
///
/// Longer aliases are checked first so `BXG II` wins over `BXG`.
pub fn resolve_fund_in_text(text: &str) -> Option<&'static FundDefinition> {
    let haystack = normalize_fund_reference(text);
    let mut candidates: Vec<(&'static FundDefinition, String)> = Vec::new();
    for fund in FUNDS {
        for reference in std::iter::once(fund.short_code)
            .chain(std::iter::once(fund.legal_name))
            .chain(fund.aliases.iter().copied())
        {
            candidates.push((fund, normalize_fund_reference(reference)));
        }
    }
    candidates.sort_by_key(|(_, reference)| std::cmp::Reverse(reference.len()));
    candidates
        .into_iter()
        .find(|(_, reference)| !reference.is_empty() && haystack.contains(reference))
        .map(|(fund, _)| fund)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_short_codes_and_aliases() {
        assert_eq!(resolve_fund("BREP X").unwrap().short_code, "BREP X");
        assert_eq!(
            resolve_fund("Blackstone Real Estate Holdings X-ESC L.P.")
                .unwrap()
                .short_code,
            "BREP X"
        );
        assert_eq!(
            resolve_fund("Blackstone Family Investment Partnership IX - ESC L.P.")
                .unwrap()
                .short_code,
            "BCP IX"
        );
    }

    #[test]
    fn unknown_funds_are_reported() {
        assert!(resolve_fund("Not A Real Fund").is_none());
    }

    #[test]
    fn resolves_funds_inside_longer_filenames() {
        assert_eq!(
            resolve_fund_in_text("02-25-26 BREP X - Distribution_M21944143.pdf")
                .unwrap()
                .short_code,
            "BREP X"
        );
        assert_eq!(
            resolve_fund_in_text(
                "2025_Schedule K-1_Blackstone Family Investment Partnership IX - ESC LP.pdf"
            )
            .unwrap()
            .short_code,
            "BCP IX"
        );
    }

    #[test]
    fn catalog_has_the_fifteen_active_funds() {
        assert_eq!(FUNDS.len(), 15);
    }
}
