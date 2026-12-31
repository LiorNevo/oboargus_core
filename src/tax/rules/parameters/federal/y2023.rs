//! Federal rule parameters for tax year 2023.

use super::FederalParams;

/// Parameters for tax year 2023.
pub fn params() -> FederalParams {
    FederalParams {
        year: 2023,
        version: "us-federal-2023.1",
        provisional: false,
        standard_mfj: 27700,
        standard_single: 13850,
        standard_hoh: 20800,
        brackets_mfj: &[
            (22000, 1000),
            (89450, 1200),
            (190750, 2200),
            (364200, 2400),
            (462500, 3200),
            (693750, 3500),
            (1000000000000, 3700),
        ],
        brackets_single: &[
            (11000, 1000),
            (44725, 1200),
            (95375, 2200),
            (182100, 2400),
            (231250, 3200),
            (578125, 3500),
            (1000000000000, 3700),
        ],
        niit_threshold_mfj: 250000,
        niit_threshold_single: 200000,
        medicare_threshold_mfj: 250000,
        medicare_threshold_single: 200000,
        child_credit_per_child: 2000,
        dependent_care_limit_mfj: 6000,
        salt_cap: 10000,
        ltcg_zero_mfj: 89250,
        ltcg_15_mfj: 553850,
        ltcg_zero_single: 44625,
        ltcg_15_single: 492300,
    }
}
