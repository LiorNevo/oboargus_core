//! Federal rule parameters for tax year 2022.

use super::FederalParams;

/// Parameters for tax year 2022.
pub fn params() -> FederalParams {
    FederalParams {
        year: 2022,
        version: "us-federal-2022.1",
        provisional: false,
        standard_mfj: 25900,
        standard_single: 12950,
        standard_hoh: 19400,
        brackets_mfj: &[
            (20550, 1000),
            (83550, 1200),
            (178150, 2200),
            (340100, 2400),
            (431900, 3200),
            (647850, 3500),
            (1000000000000, 3700),
        ],
        brackets_single: &[
            (10275, 1000),
            (41775, 1200),
            (89075, 2200),
            (170050, 2400),
            (215950, 3200),
            (539900, 3500),
            (1000000000000, 3700),
        ],
        niit_threshold_mfj: 250000,
        niit_threshold_single: 200000,
        medicare_threshold_mfj: 250000,
        medicare_threshold_single: 200000,
        child_credit_per_child: 2000,
        dependent_care_limit_mfj: 6000,
        salt_cap: 10000,
        ltcg_zero_mfj: 83350,
        ltcg_15_mfj: 517200,
        ltcg_zero_single: 41675,
        ltcg_15_single: 459750,
    }
}
