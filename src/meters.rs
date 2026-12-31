//! What a meter measures, whichever source it comes from.

use serde::Serialize;
use utoipa::ToSchema;

/// What a clamp can measure.
pub const APPLIANCES: &[&str] = &[
    "washer",
    "dryer",
    "dishwasher",
    "oven",
    "hob",
    "microwave",
    "hair_dryer",
    "fridge",
    "water_heater",
    "air",
    "computer",
    "other",
];

#[derive(Debug, Default, Clone, PartialEq, Serialize, ToSchema)]
pub struct Reading {
    pub channel: i16,
    pub power_w: f64,
    /// Accumulated imported energy.
    pub total_wh: f64,
    /// Apparent power. Not every model provides it.
    pub apparent_va: Option<f64>,
    pub voltage: Option<f64>,
}

/// Whether two identifiers are of the same device. Some first-generation Shelly only use the end of the MAC.
pub fn same_device(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    let mac = |x: &str| x.len() >= 6 && x.bytes().all(|c| c.is_ascii_hexdigit());
    a == b || (mac(&a) && mac(&b) && (a.ends_with(&b) || b.ends_with(&a)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_may_be_named_by_the_end_of_its_mac() {
        assert!(same_device("AABBCCDDEEFF", "aabbccddeeff"));
        assert!(same_device("ddeeff", "aabbccddeeff"));
        assert!(!same_device("aabbccddee00", "aabbccddeeff"));
        assert!(!same_device("ff", "aabbccddeeff"));
        assert!(!same_device("", "aabbccddeeff"));
        assert!(!same_device("contador-000001", "000001"));
        assert!(same_device("Contador-1", "contador-1"));
    }
}
