//! What a meter measures, whichever source it comes from.

use serde::Serialize;

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Reading {
    pub channel: i16,
    pub power_w: f64,
    /// Accumulated imported energy.
    pub total_wh: f64,
    /// Apparent power. Not every model provides it.
    pub apparent_va: Option<f64>,
    pub voltage: Option<f64>,
}
