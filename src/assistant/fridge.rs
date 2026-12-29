//! Estimates the fridge's usage from its rhythm at night, when almost nothing hides it.
//!
//! It uses too little for the general detector: what sets it apart is that its motor starts and stops
//! all night long with similar power and timing.

use std::collections::BTreeMap;

use chrono::{DateTime, Days, NaiveDate, TimeDelta, Utc};

use super::{
    detect::Sample,
    known::{self, Hours},
};
use crate::{
    prices::{Zone, day_bounds},
    standby::median,
};

pub const KIND: &str = "fridge";

/// Hours looked at, from midnight.
const NIGHT: TimeDelta = TimeDelta::hours(8);
/// Margin so that the general detector closes the night's uses first.
const SETTLE: TimeDelta = TimeDelta::minutes(30);
/// Nights that can be recovered: fast readings are deleted after 14 days.
const KEPT: u64 = 13;
/// Readings on each side of a step: 90 seconds. Discards the motor's starting spike.
const SIDE: usize = 9;
/// With larger gaps between those readings, the step isn't reliable.
const MAX_SPREAD: TimeDelta = TimeDelta::minutes(4);
/// A step that could be a fridge's motor.
const MIN_JUMP: f64 = 20.0;
const MAX_JUMP: f64 = 200.0;
/// Minutes running and stopped in a cycle.
const ON: (f64, f64) = (5.0, 120.0);
const OFF: (f64, f64) = (5.0, 90.0);
/// How far a cycle can be from that night's norm, in proportion.
const SAME_WATTS: f64 = 1.6;
const SAME_TIME: f64 = 2.0;
/// Similar cycles needed to consider it recognized.
const MIN_CYCLES: usize = 3;
/// A day without a value uses the median of the last known ones, if they aren't too old.
const TYPICAL_DAYS: usize = 7;
const RECENT: u64 = 14;

#[derive(Debug, Clone, Copy)]
struct Cycle {
    on: f64,
    off: f64,
    watts: f64,
}

/// Power steps that hold, large and small. Of several in a row in the same direction,
/// the largest is kept.
fn steps(samples: &[Sample]) -> Vec<(DateTime<Utc>, f64)> {
    let mut out: Vec<(DateTime<Utc>, f64)> = Vec::new();
    let mut last = None;
    for w in samples.windows(2 * SIDE) {
        if w[2 * SIDE - 1].at - w[0].at > MAX_SPREAD {
            continue;
        }
        let (before, after) = w.split_at(SIDE);
        let level = |s: &[Sample]| median(s.iter().map(|x| x.watts)).unwrap_or_default();
        let jump = level(after) - level(before);
        if jump.abs() < MIN_JUMP {
            continue;
        }
        let at = after[0].at;
        let same = last.is_some_and(|l| at - l < TimeDelta::minutes(1));
        last = Some(at);
        match out.last_mut() {
            Some(s) if same && (s.1 > 0.0) == (jump > 0.0) => {
                if jump.abs() > s.1.abs() {
                    *s = (at, jump);
                }
            }
            _ => out.push((at, jump)),
        }
    }
    out
}

/// Complete cycles: start, stop and next start, with no other step in the middle.
fn cycles(samples: &[Sample], busy: &[(DateTime<Utc>, DateTime<Utc>)]) -> Vec<Cycle> {
    let level = |from: DateTime<Utc>, to: DateTime<Utc>| {
        let edge = TimeDelta::seconds(20);
        median(samples.iter().filter(|s| s.at >= from + edge && s.at <= to - edge).map(|s| s.watts))
    };
    // A gap may hide a stop: that cycle isn't valid.
    let whole = |from, to| {
        let inside: Vec<_> = samples.iter().filter(|s| s.at >= from && s.at <= to).collect();
        inside.windows(2).all(|w| w[1].at - w[0].at <= MAX_SPREAD)
    };
    let within = |x: f64, (min, max): (f64, f64)| (min..=max).contains(&x);
    steps(samples)
        .windows(3)
        .filter_map(|w| {
            let [(start, up), (stop, down), (next, again)] = [w[0], w[1], w[2]];
            let motor = up > 0.0 && down < 0.0 && again > 0.0 && w.iter().all(|s| s.1.abs() <= MAX_JUMP);
            let minutes = |d: TimeDelta| d.as_seconds_f64() / 60.0;
            let (on, off) = (minutes(stop - start), minutes(next - stop));
            if !motor || !within(on, ON) || !within(off, OFF) || !whole(start, next) {
                return None;
            }
            if busy.iter().any(|b| b.0 < next && b.1 > start) {
                return None;
            }
            let watts = level(start, stop)? - level(stop, next)?;
            (watts > 0.0).then_some(Cycle { on, off, watts })
        })
        .collect()
}

/// Average fridge power over a night, counting its stops. Nothing if no rhythm is recognized.
fn mean_watts(samples: &[Sample], busy: &[(DateTime<Utc>, DateTime<Utc>)]) -> Option<f64> {
    let all = cycles(samples, busy);
    let typical = |of: fn(&Cycle) -> f64| median(all.iter().map(of));
    let (watts, on, off) = (typical(|c| c.watts)?, typical(|c| c.on)?, typical(|c| c.off)?);
    let near = |x: f64, m: f64, factor: f64| x <= m * factor && x >= m / factor;
    let same: Vec<&Cycle> = all
        .iter()
        .filter(|c| {
            near(c.watts, watts, SAME_WATTS) && near(c.on, on, SAME_TIME) && near(c.off, off, SAME_TIME)
        })
        .collect();
    // If most of them aren't alike, it isn't a motor with a thermostat: it is lights or other appliances.
    if same.len() < MIN_CYCLES || same.len() * 2 <= all.len() {
        return None;
    }
    let energy: f64 = same.iter().map(|c| c.watts * c.on).sum();
    Some(energy / same.iter().map(|c| c.on + c.off).sum::<f64>())
}

/// A day's power: that of its night or, if it wasn't recognized, the usual one of the previous days.
fn watts_on(nights: &BTreeMap<NaiveDate, f64>, day: NaiveDate) -> Option<f64> {
    nights.get(&day).copied().or_else(|| {
        let recent = nights.range(day - Days::new(RECENT)..day).rev().take(TYPICAL_DAYS);
        median(recent.map(|(_, w)| *w))
    })
}

/// Finished nights still missing, from oldest to newest.
pub(super) fn missing(done: &[NaiveDate], zone: &Zone, now: DateTime<Utc>) -> Vec<NaiveDate> {
    let today = zone.today(now);
    first_kept(today)
        .iter_days()
        .take_while(|d| *d <= today)
        .filter(|d| !done.contains(d) && start(*d, zone) + NIGHT + SETTLE <= now)
        .collect()
}

/// First day whose fast readings are still stored.
pub(super) fn first_kept(today: NaiveDate) -> NaiveDate {
    today - Days::new(KEPT)
}

pub(super) fn start(day: NaiveDate, zone: &Zone) -> DateTime<Utc> {
    day_bounds(day, zone.tz).0
}

/// Average power on the night of `day`.
pub(super) fn night(
    samples: &[Sample],
    busy: &[(DateTime<Utc>, DateTime<Utc>)],
    day: NaiveDate,
    zone: &Zone,
) -> Option<f64> {
    let from = start(day, zone);
    let a = samples.partition_point(|s| s.at < from);
    let b = samples.partition_point(|s| s.at < from + NIGHT);
    mean_watts(&samples[a..b], busy)
}

/// First night that can say something about `day`.
pub(super) fn first_useful(day: NaiveDate) -> NaiveDate {
    day - Days::new(RECENT)
}

/// Estimated usage in each of the `measured` hours, which are the ones with home usage.
/// A clamp that already measures the fridge (`meters`, with its start and end) replaces it.
pub(super) fn hours(
    nights: &BTreeMap<NaiveDate, f64>,
    meters: &[(DateTime<Utc>, DateTime<Utc>)],
    measured: impl Iterator<Item = DateTime<Utc>>,
    zone: &Zone,
    now: DateTime<Utc>,
) -> Hours {
    measured
        .filter(|h| !meters.iter().any(|m| known::hour(m.0) <= *h && *h < m.1))
        .filter_map(|h| {
            let watts = watts_on(nights, zone.today(h))?;
            // The current hour only counts until now.
            let part = (now - h).as_seconds_f64() / 3600.0;
            Some((h, watts * part.clamp(0.0, 1.0)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::detect::tests::t;
    use super::*;

    /// One reading every 10 s; each (minutes, watts) follows the previous one.
    fn signal(levels: &[(i64, f64)]) -> Vec<Sample> {
        let mut out = Vec::new();
        for (minutes, watts) in levels {
            for _ in 0..minutes * 6 {
                out.push(Sample { at: t(out.len() as i64 * 10), watts: *watts });
            }
        }
        out
    }
    /// `n` cycles of 30 minutes running and 15 stopped, with 60 W on top of 100 W.
    fn fridge(n: usize) -> Vec<(i64, f64)> {
        [vec![(15, 100.0)], [(30, 160.0), (15, 100.0)].repeat(n)].concat()
    }

    #[test]
    fn the_rhythm_gives_the_mean_power() {
        let w = mean_watts(&signal(&[fridge(4), vec![(30, 160.0)]].concat()), &[]).unwrap();
        assert!((w - 40.0).abs() < 0.5, "60 W dos tercios del tiempo: {w}");
        assert_eq!(mean_watts(&signal(&fridge(3)), &[]), None, "solo dos ciclos tienen su final");
        assert_eq!(mean_watts(&signal(&[(480, 100.0)]), &[]), None, "un compresor continuo no se ve");
        assert_eq!(mean_watts(&[], &[]), None);
    }

    #[test]
    fn loose_loads_are_not_a_fridge() {
        // Lights and other appliances: neither the power nor the timing repeats.
        let lights = [
            (20, 100.0),
            (8, 130.0),
            (60, 100.0),
            (90, 200.0),
            (12, 100.0),
            (30, 280.0),
            (45, 100.0),
            (10, 125.0),
            (15, 100.0),
            (20, 260.0),
            (30, 100.0),
        ];
        assert_eq!(mean_watts(&signal(&lights), &[]), None);
        // More power than a fridge uses.
        let heater = [vec![(10, 100.0)], [(20, 600.0), (10, 100.0)].repeat(8)].concat();
        assert_eq!(mean_watts(&signal(&heater), &[]), None);
    }

    #[test]
    fn other_appliances_and_gaps_hide_a_cycle() {
        let s = signal(&fridge(4));
        assert!(mean_watts(&s, &[]).is_some());
        assert_eq!(mean_watts(&s, &[(t(3600), t(3900))]), None, "un uso a la vez");
        let gap: Vec<Sample> = s.into_iter().filter(|x| x.at < t(4200) || x.at > t(4800)).collect();
        assert_eq!(mean_watts(&gap, &[]), None, "faltan 10 minutos de lecturas");
    }

    #[test]
    fn a_day_without_night_uses_the_recent_median() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let nights = BTreeMap::from([(day(3), 25.0), (day(4), 40.0), (day(5), 30.0)]);
        assert_eq!(watts_on(&nights, day(4)), Some(40.0));
        assert_eq!(watts_on(&nights, day(6)), Some(30.0));
        assert_eq!(watts_on(&nights, day(2)), None, "no se inventa antes del primero");
        assert_eq!(watts_on(&nights, day(20)), None, "demasiado antiguo");
    }
}
