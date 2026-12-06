//! Shared helpers for BX Wealth integration tests.
//!
//! Include this file with `#[path = "bx_wealth_common.rs"] mod common;`.

#![allow(dead_code)]

use std::path::PathBuf;

/// Returns the fixture directory.
pub fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bx_wealth")
}

/// Returns the optional real-corpus path from `BX_WEALTH_TEST_CORPUS`.
pub fn real_corpus() -> Option<PathBuf> {
    std::env::var_os("BX_WEALTH_TEST_CORPUS").map(PathBuf::from)
}
