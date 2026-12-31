//! Federal rule parameters for tax year 2025.

use super::FederalParams;

/// Parameters for tax year 2025.
pub fn params() -> FederalParams {
    FederalParams {
        year: 2025,
        version: "us-federal-2025.1",
        provisional: false,
        standard_mfj: 31500,
        standard_single: 15750,
        standard_hoh: 23625,
        brackets_mfj: &[
            (23850, 1000),
            (96950, 1200),
            (206700, 2200),
            (394600, 2400),
            (501050, 3200),
            (751600, 3500),
            (1000000000000, 3700),
        ],
        brackets_single: &[
            (11925, 1000),
            (48475, 1200),
            (103350, 2200),
            (197300, 2400),
            (250525, 3200),
            (626350, 3500),
            (1000000000000, 3700),
        ],
        niit_threshold_mfj: 250000,
        niit_threshold_single: 200000,
        medicare_threshold_mfj: 250000,
        medicare_threshold_single: 200000,
        child_credit_per_child: 2000,
        dependent_care_limit_mfj: 6000,
        salt_cap: 10000,
        ltcg_zero_mfj: 96700,
        ltcg_15_mfj: 600050,
        ltcg_zero_single: 48350,
        ltcg_15_single: 533400,
    }
}
