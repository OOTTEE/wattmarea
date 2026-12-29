//! Usage of the recognized appliances, without exceeding what was measured.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    fridge,
    known::{self, Hours, Known},
};
use crate::{
    energy::{self, HourCost, Total},
    usage,
};

/// Appliances recognized by the assistant, with their usage in each hour.
/// `measured` is what each excluded clamp measures; it is used to avoid counting too much.
pub async fn estimates(
    db: &PgPool,
    user: Uuid,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    measured: &[energy::DeviceHour],
) -> anyhow::Result<Vec<(Known, Vec<HourCost>)>> {
    let house = energy::hours(db, user, from, to).await?;
    let mut list: Vec<(Known, Hours)> = known::known(db, user, from, to)
        .await?
        .into_iter()
        .map(|k| {
            let h = k.hours();
            (k, h)
        })
        .collect();
    let fridge = fridge::hours(db, user, house.iter().map(|h| h.hour), (from, to)).await?;
    if !fridge.is_empty() {
        let kind = fridge::KIND.into();
        list.push((Known { kind, meter: None, uses: 0, spans: Vec::new() }, fridge));
    }
    if list.is_empty() {
        return Ok(Vec::new());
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
    let prices = usage::hour_prices(db, user, from, to).await?;
    Ok(list
        .into_iter()
        .map(|(k, hours)| {
            let costs = hours.into_iter().map(|(hour, wh)| {
                let (cost, cost_base) = usage::price_wh(wh, prices.get(&hour));
                HourCost { hour, wh, estimated: true, cost, cost_base }
            });
            (k, costs.collect())
        })
        .collect())
}

/// Usage in kWh, from the first fast reading.
#[derive(Debug, Serialize, ToSchema)]
pub struct Identified {
    pub from: DateTime<Utc>,
    pub kwh: f64,
    pub total_kwh: f64,
}

/// Share of the home's usage known to belong to some appliance, since there are fast readings.
pub async fn identified(db: &PgPool, user: Uuid, now: DateTime<Utc>) -> anyhow::Result<Option<Identified>> {
    let first: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT min(f.taken_at) FROM power_fine f JOIN devices d ON d.id = f.device_id WHERE d.user_id = $1",
    )
    .bind(user)
    .fetch_one(db)
    .await?;
    let Some(from) = first.map(known::hour) else { return Ok(None) };
    let total = Total::of(&energy::hours(db, user, from, now).await?).kwh;
    let measured = energy::device_hours(db, user, from, now).await?;
    let detected = estimates(db, user, (from, now), &measured).await?;
    // From a clamp with several appliances, only what is recognized inside it counts.
    let groups: BTreeSet<(String, i16)> = energy::devices(db, user)
        .await?
        .into_iter()
        .filter(|d| d.appliances.len() > 1)
        .map(|d| (d.external_id, d.channel))
        .collect();
    let single = measured.iter().filter(|h| !groups.contains(&(h.external_id.clone(), h.channel)));
    let wh = single.map(|h| h.hour.wh).sum::<f64>()
        + detected.iter().flat_map(|(_, hours)| hours).map(|h| h.wh).sum::<f64>();
    Ok((total > 0.0).then(|| Identified { from, kwh: (wh / 1000.0).min(total), total_kwh: total }))
}
