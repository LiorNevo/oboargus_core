//! US tax forecasting and return preparation domain (spec 051).

pub mod audit;
pub mod calc;
pub mod carryforward;
pub mod efile;
pub mod error;
pub mod extract;
pub mod forecast;
pub mod intake;
pub mod members;
pub mod model;
pub mod ocr;
pub mod package;
pub mod prepare;
pub mod review;
pub mod rules;
pub mod validate;

pub use error::{TaxError, TaxResult};
