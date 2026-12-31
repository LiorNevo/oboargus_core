//! Federal rule parameters for tax year 2024.

use super::FederalParams;

/// Parameters for tax year 2024.
pub fn params() -> FederalParams {
    FederalParams {
        year: 2024,
        version: "us-federal-2024.1",
        provisional: false,
        standard_mfj: 29200,
        standard_single: 14600,
        standard_hoh: 21900,
        brackets_mfj: &[
            (23200, 1000),
            (94300, 1200),
            (201050, 2200),
            (383900, 2400),
            (487450, 3200),
            (731200, 3500),
            (1000000000000, 3700),
        ],
        brackets_single: &[
            (11600, 1000),
            (47150, 1200),
            (100525, 2200),
            (191950, 2400),
            (243725, 3200),
            (609350, 3500),
            (1000000000000, 3700),
        ],
        niit_threshold_mfj: 250000,
        niit_threshold_single: 200000,
        medicare_threshold_mfj: 250000,
        medicare_threshold_single: 200000,
        child_credit_per_child: 2000,
        dependent_care_limit_mfj: 6000,
        salt_cap: 10000,
        ltcg_zero_mfj: 94050,
        ltcg_15_mfj: 583750,
        ltcg_zero_single: 47025,
        ltcg_15_single: 518900,
    }
}
