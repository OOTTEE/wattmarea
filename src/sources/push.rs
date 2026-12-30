//! What a gateway sends. Decides what each reading is for, without storing it.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, DurationRound, SubsecRound, TimeDelta, Utc};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::meters::{Reading, same_device};

/// Readings in one batch.
pub const MAX_READINGS: usize = 200;
/// Older ones are dropped: the counter already recovers what was used.
pub const MAX_AGE: TimeDelta = TimeDelta::days(7);
/// A clock at home may be slightly ahead.
const MAX_AHEAD: TimeDelta = TimeDelta::minutes(2);
/// The usage is recorded once per slot, like when the server is the one that reads.
const SLOT: TimeDelta = TimeDelta::minutes(5);
/// Closer powers than this say nothing new, and would only fill the database.
pub const MIN_GAP: TimeDelta = TimeDelta::seconds(5);
const MAX_ID: usize = 64;
const MAX_CHANNEL: i16 = 99;

/// One channel of a device at a given moment.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct Pushed {
    /// Always the same for each device, such as its MAC.
    pub device: String,
    /// From 0.
    pub channel: i16,
    /// When it was measured, not when it is sent. The same for everything read at once.
    pub taken_at: DateTime<Utc>,
    pub power_w: f64,
    /// Accumulated imported energy. It recovers what was used while nothing was sent.
    pub total_wh: f64,
    #[serde(default)]
    pub apparent_va: Option<f64>,
    #[serde(default)]
    pub voltage: Option<f64>,
}

impl Pushed {
    pub fn reading(&self) -> Reading {
        Reading {
            channel: self.channel,
            power_w: self.power_w,
            total_wh: self.total_wh,
            apparent_va: self.apparent_va,
            voltage: self.voltage,
        }
    }

    /// Whether it could come from a real meter.
    fn valid(&self) -> bool {
        let sane = |v: f64| v.abs() <= 1e7;
        !self.device.is_empty()
            && self.device.len() <= MAX_ID
            && !self.device.chars().any(char::is_control)
            && (0..=MAX_CHANNEL).contains(&self.channel)
            && sane(self.power_w)
            && (0.0..=1e12).contains(&self.total_wh)
            && self.apparent_va.is_none_or(sane)
            && self.voltage.is_none_or(sane)
    }
}

/// An active meter of the gateway.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PushMeter {
    pub id: Uuid,
    pub external_id: String,
    pub channel: i16,
    /// Earlier readings aren't its own: it was added then, or they are too old.
    pub since: DateTime<Utc>,
    /// The last one whose usage is recorded.
    pub last: Option<DateTime<Utc>>,
}

#[derive(Debug, Default)]
pub struct Batch {
    /// Power of each meter, by time.
    pub power: Vec<(Uuid, Pushed)>,
    /// The ones that record usage, by time.
    pub energy: Vec<(Uuid, Pushed)>,
    /// The last one of each channel that isn't a meter.
    pub seen: Vec<Pushed>,
    pub accepted: usize,
    /// Of the future, too old or from before the meter was added.
    pub rejected: usize,
}

fn slot(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(SLOT).expect("recent time")
}

/// `None` if any reading makes no sense: the gateway has a bug and nothing is stored.
pub fn sort(mut list: Vec<Pushed>, meters: &[PushMeter], now: DateTime<Utc>) -> Option<Batch> {
    for r in &mut list {
        r.device = r.device.trim().to_lowercase();
        // PostgreSQL keeps fewer decimals: a repeated reading has to look the same.
        r.taken_at = r.taken_at.trunc_subsecs(3);
    }
    if list.len() > MAX_READINGS || !list.iter().all(Pushed::valid) {
        return None;
    }
    list.sort_by_key(|r| r.taken_at);
    let mut out = Batch::default();
    let mut seen = BTreeMap::new();
    let mut last_slot: HashMap<Uuid, DateTime<Utc>> =
        meters.iter().filter_map(|m| Some((m.id, slot(m.last?)))).collect();
    let mut last_power: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
    for r in list {
        if r.taken_at > now + MAX_AHEAD || r.taken_at < now - MAX_AGE {
            out.rejected += 1;
            continue;
        }
        let meter = |same: fn(&str, &str) -> bool| {
            meters.iter().find(|m| m.channel == r.channel && same(&m.external_id, &r.device))
        };
        // The exact identifier comes before one that only shares its end.
        let Some(m) = meter(str::eq_ignore_ascii_case).or_else(|| meter(same_device)) else {
            out.accepted += 1;
            seen.insert((r.device.clone(), r.channel), r);
            continue;
        };
        if r.taken_at < m.since {
            out.rejected += 1;
            continue;
        }
        out.accepted += 1;
        if last_slot.get(&m.id).is_none_or(|s| slot(r.taken_at) > *s) {
            last_slot.insert(m.id, slot(r.taken_at));
            out.energy.push((m.id, r.clone()));
        }
        if last_power.get(&m.id).is_none_or(|t| r.taken_at - *t >= MIN_GAP) {
            last_power.insert(m.id, r.taken_at);
            out.power.push((m.id, r));
        }
    }
    out.seen = seen.into_values().collect();
    Some(out)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 10, h, m, s).unwrap()
    }

    fn reading(device: &str, taken_at: DateTime<Utc>, total_wh: f64) -> Pushed {
        Pushed {
            device: device.into(),
            channel: 0,
            taken_at,
            power_w: 100.0,
            total_wh,
            apparent_va: None,
            voltage: None,
        }
    }

    fn meter(id: u128, external_id: &str, last: Option<DateTime<Utc>>) -> PushMeter {
        let since = at(0, 0, 0);
        PushMeter { id: Uuid::from_u128(id), external_id: external_id.into(), channel: 0, since, last }
    }

    fn times(list: &[(Uuid, Pushed)]) -> Vec<DateTime<Utc>> {
        list.iter().map(|x| x.1.taken_at).collect()
    }

    #[test]
    fn usage_is_recorded_once_per_slot_whatever_the_order() {
        let meters = [meter(1, "abc", Some(at(9, 56, 0)))];
        let list = [at(10, 5, 10), at(10, 0, 10), at(9, 58, 0), at(10, 0, 0), at(10, 0, 2)];
        let list = list.map(|t| reading("ABC", t, 1.0)).to_vec();
        let b = sort(list, &meters, at(10, 6, 0)).unwrap();
        assert_eq!(times(&b.energy), [at(10, 0, 0), at(10, 5, 10)]);
        assert_eq!(times(&b.power), [at(9, 58, 0), at(10, 0, 0), at(10, 0, 10), at(10, 5, 10)]);
        assert_eq!((b.accepted, b.rejected, b.seen.len()), (5, 0, 0));
    }

    #[test]
    fn impossible_times_are_left_out_one_by_one() {
        let now = at(10, 0, 0);
        let mut m = meter(1, "abc", None);
        m.since = at(9, 0, 0);
        let list = [now + TimeDelta::minutes(3), now - TimeDelta::days(8), at(8, 59, 59), now];
        let b = sort(list.map(|t| reading("abc", t, 1.0)).to_vec(), &[m], now).unwrap();
        assert_eq!((times(&b.energy), b.accepted, b.rejected), (vec![now], 1, 3));
    }

    #[test]
    fn unknown_devices_keep_their_last_reading() {
        let list = [(at(9, 0, 5), 2.0), (at(9, 0, 0), 1.0)].map(|(t, wh)| reading("Otro ", t, wh)).to_vec();
        let b = sort(list, &[meter(1, "abc", None)], at(10, 0, 0)).unwrap();
        assert_eq!((b.seen.len(), b.seen[0].device.as_str(), b.seen[0].total_wh), (1, "otro", 2.0));
        assert!(b.power.is_empty() && b.energy.is_empty());
    }

    #[test]
    fn the_exact_identifier_comes_first() {
        let meters = [meter(1, "ddeeff", None), meter(2, "aabbccddeeff", None)];
        let b = sort(vec![reading("AABBCCDDEEFF", at(9, 0, 0), 1.0)], &meters, at(10, 0, 0)).unwrap();
        assert_eq!(b.energy[0].0, meters[1].id);
        let b = sort(vec![reading("AABBCCDDEEFF", at(9, 0, 0), 1.0)], &meters[..1], at(10, 0, 0)).unwrap();
        assert_eq!(b.energy[0].0, meters[0].id);
    }

    #[test]
    fn a_reading_without_sense_stops_the_batch() {
        let good = reading("abc", at(9, 0, 0), 1.0);
        let bad = |change: fn(&mut Pushed)| {
            let mut r = good.clone();
            change(&mut r);
            sort(vec![good.clone(), r], &[], at(10, 0, 0)).is_none()
        };
        assert!(!bad(|_| ()));
        assert!(bad(|r| r.device = " ".into()));
        assert!(bad(|r| r.device = "x".repeat(65)));
        assert!(bad(|r| r.channel = -1));
        assert!(bad(|r| r.total_wh = -1.0));
        assert!(bad(|r| r.power_w = f64::INFINITY));
        assert!(bad(|r| r.voltage = Some(f64::NAN)));
        assert!(sort(vec![good; MAX_READINGS + 1], &[], at(10, 0, 0)).is_none());
    }
}
