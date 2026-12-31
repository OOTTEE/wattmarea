//! A day's power minute by minute, shared out between the appliances and the rest of the home.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{HourPrices, MIN_WATTS, Span, price_wh};
use crate::{
    assistant::{
        Activation, Placed,
        classify::{SURE, UNKNOWN},
        known,
    },
    schema::Appliance,
};

/// Idle time after which a clamp's next stretch is another use. A washing machine pauses for less.
const PAUSE: usize = 20;

/// The counter is read every five minutes: a short use seems to spread out this much around it.
const BLUR: TimeDelta = TimeDelta::minutes(5);

/// Clamp in one of its stages, while it counted in the same way.
#[derive(sqlx::FromRow)]
pub(super) struct Meter {
    pub id: Uuid,
    /// It adds to the home's total.
    pub main: bool,
    pub name: String,
    pub since: DateTime<Utc>,
    pub until: Option<DateTime<Utc>>,
}

/// Two readings in a row of a clamp's counter.
#[derive(sqlx::FromRow)]
pub(super) struct Counted {
    pub device: Uuid,
    pub t0: DateTime<Utc>,
    pub t1: DateTime<Utc>,
    pub wh: f64,
}

/// What was stored about a day.
pub(super) struct Readings {
    pub meters: Vec<Meter>,
    pub counted: Vec<Counted>,
    /// Average of the fast readings in each minute. They are only kept for a few days.
    pub fast: Vec<(Uuid, DateTime<Utc>, f64)>,
    pub activations: Vec<Placed>,
    pub price_of: HourPrices,
}

/// How it is known which appliance it was.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UseState {
    /// It has its own clamp.
    Measured,
    /// A person said so.
    Confirmed,
    /// Recognized with confidence.
    Sure,
    Likely,
    Unknown,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PowerUse {
    /// Appliance use it comes from, to answer what it was. Missing if a clamp measures it.
    pub activation: Option<Uuid>,
    /// Missing if it isn't known, or if the clamp's name says it.
    #[schema(value_type = Option<Appliance>)]
    pub kind: Option<String>,
    /// Name of its clamp.
    pub meter: Option<String>,
    pub state: UseState,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub running: bool,
    /// Minute of the day `watts` starts at. A little before `from` if only the counter was read.
    pub first: usize,
    /// Average power in each minute.
    pub watts: Vec<f64>,
    pub kwh: f64,
    /// Missing if there is no price for some of its hours.
    pub cost: Option<Decimal>,
    pub cost_base: Option<Decimal>,
}

type Curve = Vec<Option<f64>>;

/// Calls `f` with each minute of the day the stretch touches and the seconds it takes up in it.
fn minutes((a, b): Span, (from, to): Span, mut f: impl FnMut(usize, f64)) {
    let (mut at, end) = (a.max(from), b.min(to));
    while at < end {
        let i = (at - from).num_minutes();
        let next = (from + TimeDelta::minutes(i + 1)).min(end);
        f(i as usize, (next - at).as_seconds_f64());
        at = next;
    }
}

/// Average power of a clamp in each minute: the fast readings and, where there are none, its counter.
fn curve(id: Uuid, r: &Readings, day: Span) -> Curve {
    let len = (day.1 - day.0).num_minutes() as usize;
    let mut sums = vec![(0.0, 0.0); len];
    for c in r.counted.iter().filter(|c| c.device == id && c.wh >= 0.0 && c.t1 > c.t0) {
        let watts = c.wh * 3600.0 / (c.t1 - c.t0).as_seconds_f64();
        minutes((c.t0, c.t1), day, |i, secs| {
            sums[i].0 += watts * secs;
            sums[i].1 += secs;
        });
    }
    let mut out: Curve = sums.into_iter().map(|(ws, secs)| (secs > 0.0).then_some(ws / secs)).collect();
    for (_, at, watts) in r.fast.iter().filter(|f| f.0 == id && f.1 >= day.0 && f.1 < day.1) {
        out[(*at - day.0).num_minutes() as usize] = Some(*watts);
    }
    out
}

/// The home's power. If a clamp that adds up is missing, that minute is skipped so as not to draw a false drop.
fn house(r: &Readings, day: Span) -> Curve {
    let mains: Vec<_> = r.meters.iter().filter(|m| m.main).map(|m| (m, curve(m.id, r, day))).collect();
    (0..(day.1 - day.0).num_minutes() as usize)
        .map(|i| {
            let at = day.0 + TimeDelta::minutes(i as i64);
            let mut sum = None;
            for (m, watts) in &mains {
                match watts[i] {
                    Some(w) => *sum.get_or_insert(0.0) += w,
                    None if m.since <= at && m.until.is_none_or(|u| u > at) => return None,
                    None => {}
                }
            }
            sum
        })
        .collect()
}

/// A use the assistant found, with the power it is assigned.
struct Part<'a> {
    activation: &'a Activation,
    span: Span,
    /// Power above what was already on.
    expected: Vec<f64>,
    watts: Vec<f64>,
}

impl<'a> Part<'a> {
    fn new(activation: &'a Activation, day: Span) -> Self {
        let len = (day.1 - day.0).num_minutes() as usize;
        let mut expected = vec![0.0; len];
        for h in activation.heats.iter() {
            minutes((h.from, h.to), day, |i, secs| expected[i] += h.watts * secs / 60.0);
        }
        let span = (activation.started_at.max(day.0), activation.ended_at.min(day.1));
        Self { activation, span, expected, watts: vec![0.0; len] }
    }

    fn on(&self, minute: Span) -> bool {
        self.span.0 - BLUR < minute.1 && self.span.1 + BLUR > minute.0
    }
}

/// Everything a clamp measures belongs to what is on in it. Returns what is left when nothing is.
fn share_clamp(parts: &mut [Part], watts: f64, i: usize, minute: Span) -> f64 {
    let sum: f64 = parts.iter().map(|p| p.expected[i]).sum();
    if sum > 0.0 {
        parts.iter_mut().for_each(|p| p.watts[i] = watts * p.expected[i] / sum);
        return 0.0;
    }
    // Between two heating phases, the drum of the longest use keeps turning.
    let longest =
        parts.iter_mut().filter(|p| p.on(minute)).max_by(|a, b| a.activation.wh.total_cmp(&b.activation.wh));
    match longest {
        Some(p) => p.watts[i] = watts,
        None => return watts,
    }
    0.0
}

/// Minutes in use: from the first to the one after the last, joining those separated by a short pause.
fn stretches(watts: &[f64]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, _) in watts.iter().enumerate().filter(|(_, w)| **w > MIN_WATTS) {
        match out.last_mut() {
            Some(last) if i - last.1 <= PAUSE => last.1 = i + 1,
            _ => out.push((i, i + 1)),
        }
    }
    out
}

/// Usage of a curve that starts at `at`, and its cost with and without taxes.
fn cost(watts: &[f64], at: DateTime<Utc>, prices: &HourPrices) -> (f64, Option<Decimal>, Option<Decimal>) {
    let mut hours = known::Hours::new();
    for (i, w) in watts.iter().enumerate() {
        *hours.entry(known::hour(at + TimeDelta::minutes(i as i64))).or_default() += w / 60.0;
    }
    let mut out = (0.0, Some(Decimal::ZERO), Some(Decimal::ZERO));
    for (hour, wh) in hours.into_iter().filter(|(_, wh)| *wh > 0.0) {
        let (cost, base) = price_wh(wh, prices.get(&hour));
        out = (out.0 + wh / 1000.0, out.1.zip(cost).map(|(a, b)| a + b), out.2.zip(base).map(|(a, b)| a + b));
    }
    out
}

/// The home's power in each minute of the day and the uses it is made of. Together they never go over it.
pub(super) fn day(r: &Readings, day: Span) -> (Curve, Vec<PowerUse>) {
    let mut house = house(r, day);
    let mut places: BTreeMap<Option<Uuid>, Vec<Part>> = BTreeMap::new();
    for p in &r.activations {
        places.entry(p.device_id).or_default().push(Part::new(&p.activation, day));
    }
    let mut loose = places.remove(&None).unwrap_or_default();
    // Each clamp with what the assistant saw in it and the power that belongs to nobody.
    let mut clamps: Vec<_> = r
        .meters
        .iter()
        .filter(|m| !m.main)
        .map(|m| (m, curve(m.id, r, day), places.remove(&Some(m.id)).unwrap_or_default()))
        .map(|(m, curve, parts)| (m, vec![0.0; curve.len()], curve, parts))
        .collect();
    for (i, total) in house.iter().enumerate() {
        let Some(total) = total.map(|w| w.max(0.0)) else { continue };
        let at = day.0 + TimeDelta::minutes(i as i64);
        let minute = (at, at + TimeDelta::minutes(1));
        // Two clamps' readings aren't simultaneous: added up, they may exceed the total.
        let clamped: f64 = clamps.iter().filter_map(|c| c.2[i]).map(|w| w.max(0.0)).sum();
        let fit = if clamped > total { total / clamped } else { 1.0 };
        for (_, own, curve, parts) in &mut clamps {
            own[i] = share_clamp(parts, curve[i].unwrap_or_default().max(0.0) * fit, i, minute);
        }
        let left = (total - clamped).max(0.0);
        let expected: f64 = loose.iter().map(|p| p.expected[i]).sum();
        let fit = if expected > left { left / expected } else { 1.0 };
        loose.iter_mut().for_each(|p| p.watts[i] = p.expected[i] * fit);
    }

    let round = |w: f64| (w * 10.0).round() / 10.0;
    let mut uses = Vec::new();
    for (m, own, _, _) in &clamps {
        for (a, b) in stretches(own) {
            let (from, to) = (day.0 + TimeDelta::minutes(a as i64), day.0 + TimeDelta::minutes(b as i64));
            let (kwh, cost, cost_base) = cost(&own[a..b], from, &r.price_of);
            uses.push(PowerUse {
                activation: None,
                kind: None,
                meter: Some(m.name.clone()),
                state: UseState::Measured,
                from,
                to,
                running: false,
                first: a,
                watts: own[a..b].iter().copied().map(round).collect(),
                kwh,
                cost,
                cost_base,
            });
        }
    }
    for p in clamps.iter().flat_map(|c| &c.3).chain(&loose) {
        let Some(last) = p.watts.iter().rposition(|w| *w > 0.0) else { continue };
        let first = p.watts.iter().position(|w| *w > 0.0).expect("there is a last one");
        let at = day.0 + TimeDelta::minutes(first as i64);
        let (kwh, cost, cost_base) = cost(&p.watts[first..=last], at, &r.price_of);
        let a = p.activation;
        let (kind, state) = match (&a.label, a.best()) {
            (Some(label), _) => (Some(label.clone()), UseState::Confirmed),
            (None, Some((kind, p))) if kind != UNKNOWN => {
                (Some(kind.to_owned()), if p >= SURE { UseState::Sure } else { UseState::Likely })
            }
            _ => (None, UseState::Unknown),
        };
        uses.push(PowerUse {
            activation: Some(a.id),
            kind,
            meter: a.meter.clone(),
            state,
            from: p.span.0,
            to: p.span.1,
            running: a.running,
            first,
            watts: p.watts[first..=last].iter().copied().map(round).collect(),
            kwh,
            cost,
            cost_base,
        });
    }
    uses.sort_by_key(|u| (u.from, u.to));
    house.iter_mut().flatten().for_each(|w| *w = round(*w));
    (house, uses)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant;
    use chrono::TimeZone;
    use sqlx::types::Json;

    fn t(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, h, m, s).unwrap()
    }
    fn whole_day() -> Span {
        (t(0, 0, 0), t(0, 0, 0) + TimeDelta::days(1))
    }
    fn meter(n: u128, main: bool, name: &str) -> Meter {
        Meter { id: Uuid::from_u128(n), main, name: name.into(), since: t(0, 0, 0), until: None }
    }
    /// The same power from `a` to `b`, in fast readings.
    fn steady(n: u128, a: usize, b: usize, watts: f64) -> Vec<(Uuid, DateTime<Utc>, f64)> {
        (a..b).map(|i| (Uuid::from_u128(n), t(0, 0, 0) + TimeDelta::minutes(i as i64), watts)).collect()
    }
    fn used(
        device: Option<u128>,
        kind: &str,
        p: f64,
        heats: &[(DateTime<Utc>, DateTime<Utc>, f64)],
    ) -> Placed {
        let heats: Vec<_> = heats
            .iter()
            .map(|&(from, to, watts)| assistant::Span { from, to, watts, motor: false })
            .collect();
        Placed {
            device_id: device.map(Uuid::from_u128),
            activation: Activation {
                id: Uuid::from_u128(9),
                meter: device.map(|_| "Cocina".into()),
                started_at: heats[0].from,
                ended_at: heats.last().unwrap().to,
                running: false,
                cut: false,
                wh: 100.0,
                heats: Json(heats),
                guesses: Json(vec![(kind.into(), p)]),
                label: None,
            },
        }
    }
    fn readings(
        meters: Vec<Meter>,
        fast: Vec<(Uuid, DateTime<Utc>, f64)>,
        activations: Vec<Placed>,
    ) -> Readings {
        Readings { meters, counted: Vec::new(), fast, activations, price_of: HourPrices::new() }
    }

    #[test]
    fn the_counter_fills_in_where_there_are_no_fast_readings() {
        let mut r = readings(vec![meter(1, true, "")], steady(1, 2, 3, 900.0), Vec::new());
        // 10 Wh in 5 minutes are 120 W; the counter reset at 0:06 says nothing.
        let id = Uuid::from_u128(1);
        r.counted.push(Counted { device: id, t0: t(0, 0, 0), t1: t(0, 5, 0), wh: 10.0 });
        r.counted.push(Counted { device: id, t0: t(0, 6, 0), t1: t(0, 11, 0), wh: -50.0 });
        let (house, _) = day(&r, whole_day());
        assert_eq!(house[..7], [Some(120.0), Some(120.0), Some(900.0), Some(120.0), Some(120.0), None, None]);
    }

    #[test]
    fn a_missing_main_clamp_leaves_a_gap() {
        let mut fast = steady(1, 0, 10, 300.0);
        fast.extend(steady(2, 0, 5, 200.0));
        let mut late = meter(3, true, "");
        late.since = t(12, 0, 0);
        let (house, _) =
            day(&readings(vec![meter(1, true, ""), meter(2, true, ""), late], fast, Vec::new()), whole_day());
        assert_eq!((house[4], house[5]), (Some(500.0), None));
    }

    #[test]
    fn uses_and_the_rest_add_up_to_the_total() {
        // A plug, a kitchen clamp and an oven in the home that looked bigger than what is left.
        let mut fast = steady(1, 0, 60, 2000.0);
        fast.extend(steady(2, 10, 30, 600.0));
        fast.extend(steady(3, 0, 60, 500.0));
        let activations = vec![
            used(None, "oven", 0.9, &[(t(0, 0, 0), t(1, 0, 0), 5000.0)]),
            used(
                Some(3),
                "dryer",
                0.6,
                &[(t(0, 5, 0), t(0, 15, 0), 480.0), (t(0, 20, 0), t(0, 40, 0), 480.0)],
            ),
        ];
        let meters = vec![meter(1, true, ""), meter(2, false, "Termo"), meter(3, false, "Cocina")];
        let (house, uses) = day(&readings(meters, fast, activations), whole_day());
        for (i, total) in house.iter().enumerate().take(60) {
            let sum: f64 = uses
                .iter()
                .map(|u| i.checked_sub(u.first).and_then(|k| u.watts.get(k)).copied().unwrap_or_default())
                .sum();
            assert!((sum - total.unwrap()).abs() < 0.2, "minute {i}: {sum}");
        }
        let dryer = uses.iter().find(|u| u.kind.as_deref() == Some("dryer")).unwrap();
        assert_eq!((dryer.state, dryer.from, dryer.to), (UseState::Likely, t(0, 5, 0), t(0, 40, 0)));
        // Its pause belongs to it too: nothing else is on in that clamp.
        assert!(dryer.watts.iter().all(|w| *w == 500.0));
        assert_eq!((dryer.first, dryer.watts.len()), (0, 45), "and what the counter blurs around it");
        assert!((dryer.kwh - 0.5 * 45.0 / 60.0).abs() < 1e-9);
        // Once it has ended, the clamp has only its own name.
        let kitchen: Vec<_> = uses.iter().filter(|u| u.meter.as_deref() == Some("Cocina")).collect();
        assert!(kitchen.iter().any(|u| u.state == UseState::Measured && u.from == t(0, 45, 0)));
    }

    #[test]
    fn clamps_that_exceed_the_total_are_trimmed() {
        let mut fast = steady(1, 0, 5, 300.0);
        fast.extend(steady(2, 0, 5, 400.0));
        let (_, uses) =
            day(&readings(vec![meter(1, true, ""), meter(2, false, "Termo")], fast, Vec::new()), whole_day());
        assert_eq!(uses[0].watts, [300.0; 5]);
    }

    #[test]
    fn a_short_pause_is_the_same_use() {
        let mut watts = vec![0.0; 100];
        (10..20).chain(35..40).chain(80..90).for_each(|i| watts[i] = 50.0);
        assert_eq!(stretches(&watts), [(10, 40), (80, 90)]);
    }

    #[test]
    fn each_hour_has_its_price() {
        let price = |n: i64| (Decimal::from(n * 1210), Decimal::from(n * 1000));
        let mut prices = HourPrices::from([(t(9, 0, 0), price(1)), (t(10, 0, 0), price(2))]);
        // Half an hour at 1 kW on each side of the hour.
        let watts = [1000.0; 60];
        let (kwh, with, base) = cost(&watts, t(9, 30, 0), &prices);
        assert!((kwh - 1.0).abs() < 1e-9);
        assert_eq!((with, base), (Some(Decimal::new(1815, 3)), Some(Decimal::new(15, 1))));
        prices.remove(&t(10, 0, 0));
        assert_eq!(cost(&watts, t(9, 30, 0), &prices).1, None);
    }
}
