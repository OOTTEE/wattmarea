//! Finds a computer in the rest of the home: hours at a few hundred watts, without a clear step.
//!
//! It goes up little by little and its power wanders, so the general detector doesn't see it. What sets it
//! apart is how long it stays above the level the home had before.

use chrono::{DateTime, DurationRound, TimeDelta, Utc};

use super::detect::{Cycle, HOLE, Heat, Sample, median};

pub const KIND: &str = "computer";

/// The power is looked at in blocks, aligned to the clock so that every pass sees the same ones.
const BLOCK: TimeDelta = TimeDelta::minutes(5);
/// Fewer readings than this don't tell the level of a block.
const MIN_READINGS: usize = 6;
/// Blocks looked at before a start to know the usual level: 3 hours. No more than `EDGE`, or the start
/// would change as the window moves.
const BEFORE: usize = 36;
const MIN_BEFORE: usize = 6;
/// Watts above the usual level. Below there are lights and televisions; above, heating elements.
const EXTRA: std::ops::RangeInclusive<f64> = 150.0..=500.0;
/// The least it uses once what the rest of the home was using is taken away.
const MIN_WATTS: f64 = 180.0;
/// Another appliance is on at the same time: that block says nothing about the computer.
const HIDDEN: f64 = 600.0;
/// Blocks in a row that can be hidden or missing: a meal of one hour.
const MAX_HIDDEN: usize = 12;
/// Blocks in a row at a low level before considering it off.
const MAX_LOW: usize = 3;
const MIN_LONG: TimeDelta = TimeDelta::minutes(90);
/// Something on for longer isn't being used: it is heating or a new appliance that is always on.
const MAX_LONG: TimeDelta = TimeDelta::hours(16);
/// Blocks on each side that tell what the rest of the home was using.
const SIDE: usize = 6;

struct Block<'a> {
    at: DateTime<Utc>,
    samples: &'a [Sample],
    /// A low value and not the average: it skips the pulses of a hob or a kettle.
    level: Option<f64>,
}

fn blocks(samples: &[Sample]) -> Vec<Block<'_>> {
    let start = |s: &Sample| s.at.duration_trunc(BLOCK).expect("block in range");
    let mut out: Vec<Block> = Vec::new();
    for part in samples.chunk_by(|a, b| start(a) == start(b)) {
        let at = start(&part[0]);
        while let Some(next) = out.last().map(|b| b.at + BLOCK).filter(|n| *n < at) {
            out.push(Block { at: next, samples: &[], level: None });
        }
        let level = (part.len() >= MIN_READINGS).then(|| low(part.iter().map(|s| s.watts), 5));
        out.push(Block { at, samples: part, level });
    }
    out
}

/// The value that one in `share` doesn't reach.
fn low(values: impl Iterator<Item = f64>, share: usize) -> f64 {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    v[v.len() / share]
}

/// Long uses at a few hundred watts over the usual level.
pub(super) fn runs(samples: &[Sample]) -> Vec<Cycle> {
    let all = blocks(samples);
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let before: Vec<f64> = all[i.saturating_sub(BEFORE)..i].iter().filter_map(|b| b.level).collect();
        if before.len() < MIN_BEFORE {
            i += 1;
            continue;
        }
        let base = low(before.into_iter(), 10);
        // It has to go up here: with something on for hours, it is the usual level that moves.
        let over = |b: &Block| b.level.is_some_and(|l| (*EXTRA.start()..HIDDEN).contains(&(l - base)));
        if !over(&all[i]) || over(&all[i - 1]) {
            i += 1;
            continue;
        }
        let (last, extras) = follow(&all[i..], base);
        let last = i + last;
        // It may have started on something smaller that was already on.
        let half = base + median(&extras) / 2.0;
        let first = (i..=last).find(|&j| all[j].level.is_some_and(|l| (half..base + HIDDEN).contains(&l)));
        out.extend(run(&all, (first.unwrap_or(i), last), base, &extras));
        i = last + 1;
    }
    out
}

/// From a start, how many blocks later it was last seen on, and the watts over `base` it was seen with.
fn follow(blocks: &[Block], base: f64) -> (usize, Vec<f64>) {
    let (mut last, mut extras) = (0, Vec::new());
    let (mut hidden, mut low) = (0, 0);
    for (j, b) in blocks.iter().enumerate() {
        match b.level.map(|l| l - base) {
            Some(extra) if extra < HIDDEN => {
                // Half of what it has been using: afterwards the home may stay above where it was.
                let on = if extras.is_empty() { 0.0 } else { median(&extras) / 2.0 };
                if extra >= on {
                    extras.push(extra);
                    (last, hidden, low) = (j, 0, 0);
                } else {
                    low += 1;
                }
            }
            _ => hidden += 1,
        }
        if low >= MAX_LOW || hidden > MAX_HIDDEN {
            break;
        }
    }
    (last, extras)
}

fn run(all: &[Block], (first, last): (usize, usize), base: f64, extras: &[f64]) -> Option<Cycle> {
    let long = BLOCK * (last - first + 1) as i32;
    if !(MIN_LONG..=MAX_LONG).contains(&long)
        || !EXTRA.contains(&median(extras))
        // With other things on most of the time, it was those that were seen.
        || extras.len() * 3 < (last - first + 1) * 2
    {
        return None;
    }
    // The exact reading, which may be in the block next to it.
    let half = base + median(extras) / 2.0;
    let on = |s: &&Sample| s.watts >= half;
    let earlier = all[first - 1].samples.iter().rev().take_while(on).last();
    let from = earlier.or(all[first].samples.iter().find(on))?.at;
    let next = all.get(last + 1).map_or(&[][..], |b| b.samples);
    let to = next.iter().take_while(on).last().or(all[last].samples.last())?.at;

    // What the rest of the home was using, before and after.
    let off = |b: &Block| b.level.filter(|l| l - base < median(extras) / 2.0);
    let before: Vec<f64> = all[..first].iter().rev().filter_map(off).take(SIDE).collect();
    let after: Vec<f64> = all[last + 1..].iter().take(SIDE).filter_map(off).collect();
    let sides: Vec<f64> = [before, after].iter().filter(|s| !s.is_empty()).map(|s| median(s)).collect();
    let rest = sides.iter().sum::<f64>() / sides.len().max(1) as f64;
    // Only the blocks where nothing else hides it.
    let seen = all[first..=last].iter().filter(|b| b.level.is_some_and(|l| l - base < HIDDEN));
    let watts: Vec<f64> = seen
        .map(|b| median(&b.samples.iter().map(|s| s.watts).collect::<Vec<_>>()))
        .filter(|w| w - base < HIDDEN)
        .collect();
    let watts = watts.iter().sum::<f64>() / watts.len().max(1) as f64 - rest;
    if watts < MIN_WATTS {
        return None;
    }
    let inside: Vec<&Sample> = all[first..=last].iter().flat_map(|b| b.samples).collect();
    let heat = Heat {
        from,
        to,
        watts,
        open: all.len() - 1 - last < MAX_LOW,
        cut: inside.windows(2).any(|w| w[1].at - w[0].at > HOLE),
    };
    Some(Cycle { heats: vec![heat], motor: None, cooled: false })
}

/// Whether a use can be a computer at all. On its own clamp a short one also is.
pub(super) fn fits(c: &Cycle, clamp: bool) -> bool {
    c.watts() <= HIDDEN && (clamp || c.on() >= MIN_LONG - BLOCK * 2)
}

/// Adds the long uses to the general ones, which may have seen the same start.
pub(super) fn add(mut cycles: Vec<Cycle>, runs: Vec<Cycle>) -> Vec<Cycle> {
    for mut run in runs {
        let (from, to) = (run.start(), run.end());
        cycles.retain(|c| {
            let shared = c.heat_end().min(to) - c.start().max(from);
            c.watts() > HIDDEN || shared * 2 < to - from
        });
        // Each use is stored by its start, which can't be repeated.
        while cycles.iter().any(|c| c.start() == run.start()) {
            run.heats[0].from += TimeDelta::seconds(1);
        }
        cycles.push(run);
    }
    cycles
}

#[cfg(test)]
mod tests {
    use super::super::detect::tests::{t, trace};
    use super::*;

    const HOUR: i64 = 3600;

    /// Four hours at 150 W, a computer that takes 20 minutes to reach `watts`, and 200 W afterwards.
    fn evening(watts: f64, hours: i64) -> Vec<(i64, f64)> {
        let on = 4 * HOUR;
        vec![(0, 150.0), (on, 150.0 + watts * 0.6), (on + 1200, 150.0 + watts), (on + hours * HOUR, 200.0)]
    }

    fn found(levels: &[(i64, f64)]) -> Vec<Heat> {
        let mut levels = levels.to_vec();
        levels.sort_by_key(|l| l.0);
        let s = trace(&levels, levels.last().unwrap().0 + 2 * HOUR);
        runs(&s).into_iter().map(|c| c.heats[0].clone()).collect()
    }

    #[test]
    fn a_long_plateau_is_a_computer() {
        let h = found(&evening(300.0, 5));
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].from, h[0].to), (t(4 * HOUR), t(9 * HOUR - 10)));
        // Above the average of what there was before and after.
        assert!((255.0..=275.0).contains(&h[0].watts), "{}", h[0].watts);
        assert!(!h[0].open && !h[0].cut);
    }

    #[test]
    fn what_is_short_weak_strong_or_always_on_is_not() {
        assert!(found(&evening(300.0, 1)).is_empty(), "one hour");
        assert!(found(&evening(170.0, 5)).is_empty(), "a television and its lights");
        assert!(found(&evening(900.0, 5)).is_empty(), "a heater");
        assert!(found(&evening(300.0, 17)).is_empty(), "always on");
        assert!(found(&[(0, 450.0), (5 * HOUR, 450.0)]).is_empty(), "its start was not seen");
    }

    #[test]
    fn a_kettle_or_a_wash_does_not_split_it() {
        let mut levels = evening(300.0, 5);
        levels.extend([
            (6 * HOUR, 2450.0),
            (6 * HOUR + 120, 450.0),
            (7 * HOUR, 2450.0),
            (7 * HOUR + 1200, 450.0),
        ]);
        let h = found(&levels);
        assert_eq!(h.len(), 1);
        assert!((255.0..=275.0).contains(&h[0].watts), "{}", h[0].watts);
    }

    #[test]
    fn every_pass_sees_the_same_start() {
        let s = trace(&evening(300.0, 5), 11 * HOUR);
        let start = runs(&s)[0].start();
        for minutes in [0, 7, 33, 60] {
            let later: Vec<Sample> = s.iter().filter(|x| x.at >= t(minutes * 60)).copied().collect();
            assert_eq!(runs(&later)[0].start(), start);
        }
        let now: Vec<Sample> = s.iter().filter(|x| x.at < t(8 * HOUR)).copied().collect();
        assert!(runs(&now)[0].open(), "still on");
        assert_eq!(runs(&now)[0].start(), start);
    }

    #[test]
    fn it_replaces_the_same_use_seen_by_the_general_detector() {
        let cycle = |from, to, watts| Cycle {
            heats: vec![Heat { from: t(from), to: t(to), watts, open: false, cut: false }],
            motor: None,
            cooled: false,
        };
        let general = vec![cycle(0, 9000, 320.0), cycle(10, 600, 2000.0), cycle(3000, 3300, 400.0)];
        let all = add(general, vec![cycle(10, 9000, 300.0)]);
        let starts: Vec<_> = all.iter().map(Cycle::start).collect();
        assert_eq!(starts, [t(10), t(3000), t(11)], "without repeating a start");
    }
}
