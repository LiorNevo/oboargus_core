//! Federal rule parameters for tax year 2021.

use super::FederalParams;

/// Parameters for tax year 2021.
pub fn params() -> FederalParams {
    FederalParams {
        year: 2021,
        version: "us-federal-2021.1",
        provisional: false,
        standard_mfj: 25100,
        standard_single: 12550,
        standard_hoh: 18800,
        brackets_mfj: &[
            (19900, 1000),
            (81050, 1200),
            (172750, 2200),
            (329850, 2400),
            (418850, 3200),
            (628300, 3500),
            (1000000000000, 3700),
        ],
        brackets_single: &[
            (9950, 1000),
            (40525, 1200),
            (86375, 2200),
            (164925, 2400),
            (209425, 3200),
            (523600, 3500),
            (1000000000000, 3700),
        ],
        niit_threshold_mfj: 250000,
        niit_threshold_single: 200000,
        medicare_threshold_mfj: 250000,
        medicare_threshold_single: 200000,
        child_credit_per_child: 2000,
        dependent_care_limit_mfj: 6000,
        salt_cap: 10000,
        ltcg_zero_mfj: 80800,
        ltcg_15_mfj: 501600,
        ltcg_zero_single: 40400,
        ltcg_15_single: 445850,
    }
}
