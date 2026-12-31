//! Federal rule parameters for tax year 2026.

use super::FederalParams;

/// Parameters for tax year 2026.
pub fn params() -> FederalParams {
    FederalParams {
        year: 2026,
        version: "us-federal-2026.0-provisional",
        provisional: true,
        standard_mfj: 32200,
        standard_single: 16100,
        standard_hoh: 24150,
        brackets_mfj: &[
            (24400, 1000),
            (99000, 1200),
            (211000, 2200),
            (402000, 2400),
            (510000, 3200),
            (765000, 3500),
            (1000000000000, 3700),
        ],
        brackets_single: &[
            (12200, 1000),
            (49500, 1200),
            (105500, 2200),
            (201000, 2400),
            (255000, 3200),
            (638000, 3500),
            (1000000000000, 3700),
        ],
        niit_threshold_mfj: 250000,
        niit_threshold_single: 200000,
        medicare_threshold_mfj: 250000,
        medicare_threshold_single: 200000,
        child_credit_per_child: 2000,
        dependent_care_limit_mfj: 6000,
        salt_cap: 10000,
        ltcg_zero_mfj: 98900,
        ltcg_15_mfj: 613700,
        ltcg_zero_single: 49450,
        ltcg_15_single: 545500,
    }
}
