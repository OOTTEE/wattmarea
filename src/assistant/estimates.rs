//! Usage of the recognized appliances, without exceeding what was measured.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;

use super::{
    fridge,
    known::{self, Hours, Known},
};
use crate::{
    energy::{Device, DeviceHour, HourCost, Total},
    usage::{self, HourPrices},
};

/// Appliances recognized by the assistant, with their usage in each hour.
/// `measured` is what each excluded clamp measures; it is used to avoid counting too much.
pub(super) fn share_out(
    recognized: Vec<Known>,
    fridge: Hours,
    house: &[HourCost],
    measured: &[DeviceHour],
    prices: &HourPrices,
) -> Vec<(Known, Vec<HourCost>)> {
    let mut list: Vec<(Known, Hours)> = recognized
        .into_iter()
        .map(|k| {
            let h = k.hours();
            (k, h)
        })
        .collect();
    if !fridge.is_empty() {
        let kind = fridge::KIND.into();
        list.push((Known { kind, meter: None, uses: 0, spans: Vec::new() }, fridge));
    }
    if list.is_empty() {
        return Vec::new();
    }
    // What is left to allocate: the home without its clamps, and each clamp separately.
    let mut available: BTreeMap<Option<String>, Hours> = BTreeMap::new();
    available.insert(None, house.iter().map(|h| (h.hour, h.wh)).collect());
    for h in measured {
        if let Some(wh) = available.get_mut(&None).and_then(|a| a.get_mut(&h.hour.hour)) {
            *wh -= h.hour.wh;
        }
        let meter = Some(format!("{}:{}", h.external_id, h.channel));
        *available.entry(meter).or_default().entry(h.hour.hour).or_default() += h.hour.wh;
    }
    let nothing = Hours::new();
    let places: BTreeSet<Option<String>> =
        list.iter().map(|(k, _)| k.meter.as_ref().map(|m| m.0.clone())).collect();
    for place in places {
        let mut parts: Vec<&mut Hours> = list
            .iter_mut()
            .filter(|(k, _)| k.meter.as_ref().map(|m| &m.0) == place.as_ref())
            .map(|(_, h)| h)
            .collect();
        known::cap(&mut parts, available.get(&place).unwrap_or(&nothing));
    }
    list.into_iter()
        .map(|(k, hours)| {
            let costs = hours.into_iter().map(|(hour, wh)| {
                let (cost, cost_base) = usage::price_wh(wh, prices.get(&hour));
                HourCost { hour, wh, estimated: true, cost, cost_base }
            });
            (k, costs.collect())
        })
        .collect()
}

/// Usage in kWh, from the first fast reading.
#[derive(Debug, Serialize, ToSchema)]
pub struct Identified {
    pub from: DateTime<Utc>,
    pub kwh: f64,
    pub total_kwh: f64,
}

impl Identified {
    /// Share of the home's usage known to belong to some appliance. Nothing if there is no usage.
    pub(super) fn of(
        from: DateTime<Utc>,
        house: &[HourCost],
        measured: &[DeviceHour],
        detected: &[(Known, Vec<HourCost>)],
        devices: Vec<Device>,
    ) -> Option<Self> {
        let total = Total::of(house).kwh;
        // From a clamp with several appliances, only what is recognized inside it counts.
        let groups: BTreeSet<(String, i16)> = devices
            .into_iter()
            .filter(|d| d.appliances.len() > 1)
            .map(|d| (d.external_id, d.channel))
            .collect();
        let single = measured.iter().filter(|h| !groups.contains(&(h.external_id.clone(), h.channel)));
        let wh = single.map(|h| h.hour.wh).sum::<f64>()
            + detected.iter().flat_map(|(_, hours)| hours).map(|h| h.wh).sum::<f64>();
        (total > 0.0).then(|| Self { from, kwh: (wh / 1000.0).min(total), total_kwh: total })
    }
}
