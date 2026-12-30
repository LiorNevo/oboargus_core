//! New York rule parameters for tax year 2026.

use super::NewYorkParams;

/// Parameters for tax year 2026.
pub fn params() -> NewYorkParams {
    NewYorkParams {
        year: 2026,
        version: "us-ny-2026.0-provisional",
        provisional: true,
        standard_mfj: 16500,
        standard_single: 8250,
        dependent_exemption: 1000,
        brackets_mfj: &[
            (17150, 400),
            (23600, 450),
            (27900, 525),
            (161550, 550),
            (323200, 600),
            (2155350, 685),
            (1000000000000, 968),
        ],
        brackets_single: &[
            (8500, 400),
            (11700, 450),
            (13900, 525),
            (80650, 550),
            (215400, 600),
            (1077550, 685),
            (1000000000000, 968),
        ],
        child_care_credit_percent: 50,
        empire_state_child_credit: 330,
        dependent_care_limit_mfj: 6000,
    }
}
