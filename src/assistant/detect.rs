//! Finds switch-ons in the power: steps, pairs of rise and drop, and cycles.
//! Pure functions. Based on Hart's method for a single meter.

use chrono::{DateTime, TimeDelta, Utc};

/// Below this there are lights, small motors and the fridge: indistinguishable on the home's total.
pub const MIN_WATTS: f64 = 300.0;
/// Smaller variations aren't part of a step.
const NOISE: f64 = 25.0;
/// Back within this distance of the starting level, nothing is left on.
const NEAR_BASE: f64 = 150.0;
/// Without readings for longer than this, the cycle is marked as incomplete.
pub const HOLE: TimeDelta = TimeDelta::minutes(2);
/// With a gap like this there is no telling what happened: everything is closed.
const BLIND: TimeDelta = TimeDelta::minutes(15);
/// A step that doesn't close within this time is drift, not an appliance.
const MAX_ON: TimeDelta = TimeDelta::hours(6);
/// Consecutive thermostat pulses of an oven, a hob or a dryer.
const PULSE_GAP: TimeDelta = TimeDelta::minutes(10);
/// A dishwasher can take more than two hours between heating to wash and heating to dry.
pub const HEAT_GAP: TimeDelta = TimeDelta::minutes(150);
/// Duration from which a heating phase may have another one much later.
const LONG_HEAT: TimeDelta = TimeDelta::minutes(4);

/// Power changes of a motor that starts, stops and reverses.
const SWING: std::ops::RangeInclusive<f64> = 15.0..=300.0;
/// The motor is running if within this time it reverses at least `TURNS` times.
const RHYTHM: TimeDelta = TimeDelta::minutes(5);
const TURNS: usize = 4;
/// With the motor stopped for longer, the wash has finished.
const PAUSE: TimeDelta = TimeDelta::minutes(5);
const MAX_MOTOR: TimeDelta = TimeDelta::hours(2);
/// Drop when the spin ends. A normal turn of the drum doesn't reach it.
const SPIN_DROP: f64 = 180.0;

/// On an appliance clamp, consuming above this means something is on.
const QUIET_WATTS: f64 = 50.0;
const QUIET_LONG: TimeDelta = TimeDelta::minutes(10);
/// A longer stop is already another use, like two dryer loads in a row.
const QUIET_GAP: TimeDelta = TimeDelta::minutes(3);
/// Two stretches this long aren't thermostat pulses.
const WHOLE_USE: TimeDelta = TimeDelta::minutes(20);
/// A dryer ends by turning without heat: several minutes at less than half the power.
const COOLING: std::ops::RangeInclusive<TimeDelta> = TimeDelta::minutes(4)..=TimeDelta::minutes(20);
const COOLING_SHARE: f64 = 0.4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub at: DateTime<Utc>,
    pub watts: f64,
}

/// A stretch with the appliance consuming.
#[derive(Debug, Clone, PartialEq)]
pub struct Heat {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub watts: f64,
    /// It was still on at the last reading.
    pub open: bool,
    /// There are readings missing inside.
    pub cut: bool,
}

impl Heat {
    pub fn long(&self) -> TimeDelta {
        self.to - self.from
    }
}

/// A complete use of an appliance.
#[derive(Debug, Clone, PartialEq)]
pub struct Cycle {
    pub heats: Vec<Heat>,
    /// Motor running after heating.
    pub motor: Option<Heat>,
    /// It ended by cooling the clothes, like a dryer.
    pub cooled: bool,
}

impl Cycle {
    pub fn start(&self) -> DateTime<Utc> {
        self.heats[0].from
    }
    /// End of the use, including the motor.
    pub fn end(&self) -> DateTime<Utc> {
        self.motor.as_ref().map_or(self.heat_end(), |m| m.to)
    }
    pub fn heat_end(&self) -> DateTime<Utc> {
        self.heats.iter().map(|h| h.to).max().expect("a cycle has at least one stretch")
    }
    pub fn on(&self) -> TimeDelta {
        self.heats.iter().map(Heat::long).sum()
    }
    pub fn wh(&self) -> f64 {
        self.heats.iter().map(|h| h.watts * h.long().as_seconds_f64() / 3600.0).sum()
    }
    /// Average power while the appliance is consuming.
    pub fn watts(&self) -> f64 {
        self.wh() * 3600.0 / self.on().as_seconds_f64().max(1.0)
    }
    pub fn open(&self) -> bool {
        self.heats.iter().any(|h| h.open)
    }
    pub fn cut(&self) -> bool {
        self.heats.iter().any(|h| h.cut)
    }
}

struct On {
    from: DateTime<Utc>,
    watts: f64,
    cut: bool,
    /// Previous stretch at higher power, if it dropped without turning off.
    before: Option<(DateTime<Utc>, f64)>,
    /// Since when the whole home has been using less than this.
    over: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct Tracker {
    open: Vec<On>,
    /// Level before the first switch-on.
    base: f64,
    done: Vec<Heat>,
}

impl Tracker {
    fn close(&mut self, i: usize, to: DateTime<Utc>) {
        let on = self.open.remove(i);
        self.finish(on, to, false);
    }

    fn finish(&mut self, on: On, to: DateTime<Utc>, open: bool) {
        if to <= on.from {
            return;
        }
        let mut heat = Heat { from: on.from, to, watts: on.watts, open, cut: on.cut };
        if let Some((from, extra)) = on.before {
            let mut other = Heat { from, to: on.from, watts: on.watts + extra, open: false, cut: on.cut };
            // What is left lasts much longer and uses almost the same: it didn't lower its power, they were two
            // appliances on at once and one was turned off.
            if on.watts >= 0.6 * (on.watts + extra)
                && heat.long() >= LONG_HEAT
                && heat.long() >= other.long() * 2
            {
                other.watts = extra;
                heat.from = from;
                // Each use is stored by its start, which can't be repeated.
                other.from += TimeDelta::seconds(1);
            }
            self.done.push(other);
        }
        self.done.push(heat);
    }

    fn close_all(&mut self, to: DateTime<Utc>) {
        while !self.open.is_empty() {
            self.close(0, to);
        }
    }

    fn rise(&mut self, at: DateTime<Utc>, before: f64, watts: f64) {
        if self.open.is_empty() {
            self.base = before;
        }
        self.open.push(On { from: at, watts, cut: false, before: None, over: None });
    }

    fn fall(&mut self, at: DateTime<Utc>, watts: f64) {
        // The most similar switch-on. If tied, the last one.
        let near = |p: f64| (p - watts).abs() <= (0.2 * p).max(100.0);
        let best = (0..self.open.len()).rev().filter(|&i| near(self.open[i].watts)).min_by(|&a, &b| {
            (self.open[a].watts - watts).abs().total_cmp(&(self.open[b].watts - watts).abs())
        });
        if let Some(i) = best {
            // The average of rise and drop makes up for small changes in between.
            self.open[i].watts = (self.open[i].watts + watts) / 2.0;
            return self.close(i, at);
        }
        // Drops without turning off, like a hob at lower power: the stretch goes on with what is left.
        if let Some(i) = (0..self.open.len()).rev().find(|&i| self.open[i].watts > watts) {
            let rest = self.open[i].watts - watts;
            if rest < MIN_WATTS / 2.0 || at <= self.open[i].from {
                return self.close(i, at);
            }
            let on = self.open.remove(i);
            // With several drops in a row, the first ones already belong to an adjustable appliance.
            if let Some((from, extra)) = on.before {
                let watts = on.watts + extra;
                self.done.push(Heat { from, to: on.from, watts, open: false, cut: on.cut });
            }
            self.open.push(On {
                from: at,
                watts: rest,
                cut: on.cut,
                before: Some((on.from, watts)),
                over: None,
            });
            return;
        }
        // Several were turned off at once.
        let mut left = watts;
        while let Some(i) = (0..self.open.len()).rev().find(|&i| self.open[i].watts <= left + 100.0) {
            left -= self.open[i].watts;
            self.close(i, at);
        }
    }
}

/// Switch-on stretches, in order of start.
pub fn heats(samples: &[Sample]) -> Vec<Heat> {
    let mut t = Tracker::default();
    let mut i = 1;
    while i < samples.len() {
        let (prev, now) = (samples[i - 1], samples[i]);
        let gap = now.at - prev.at;
        if gap > BLIND {
            t.open.iter_mut().for_each(|o| o.cut = true);
            t.close_all(prev.at);
            i += 1;
            continue;
        }
        if gap > HOLE {
            t.open.iter_mut().for_each(|o| o.cut = true);
        }
        // A switch-on may arrive spread over two or three consecutive readings.
        let up = now.watts > prev.watts;
        let mut last = i;
        while last + 1 < samples.len()
            && samples[last + 1].at - samples[last].at <= HOLE
            && (samples[last].watts - samples[last - 1].watts).abs() >= NOISE
            && (samples[last + 1].watts - samples[last].watts).abs() >= NOISE
            && (samples[last + 1].watts > samples[last].watts) == up
        {
            last += 1;
        }
        let step = samples[last].watts - prev.watts;
        if step >= MIN_WATTS {
            t.rise(now.at, prev.watts, step);
        } else if step <= -MIN_WATTS {
            t.fall(now.at, -step);
        }
        let level = samples[last];
        if !t.open.is_empty() && level.watts <= t.base + NEAR_BASE {
            t.close_all(now.at);
        }
        // Nothing can use more than the whole home. If it lasts, it was turned off while something else was turned on.
        for o in &mut t.open {
            let fits = o.watts * 0.8 - 100.0 <= level.watts;
            o.over = if fits { None } else { o.over.or(Some(now.at)) };
        }
        while let Some(i) = t.open.iter().position(|o| o.over.is_some_and(|at| level.at - at > PULSE_GAP)) {
            let end = t.open[i].over.expect("just found");
            t.close(i, end);
        }
        while let Some(i) = t.open.iter().position(|o| level.at - o.from > MAX_ON) {
            t.open.remove(i);
        }
        i = last + 1;
    }
    if let Some(end) = samples.last() {
        for o in std::mem::take(&mut t.open) {
            t.finish(o, end.at, true);
        }
    }
    t.done.sort_by_key(|h| h.from);
    t.done
}

/// Joins the stretches that seem to belong to the same use.
pub fn cycles(heats: Vec<Heat>, samples: &[Sample]) -> Vec<Cycle> {
    let mut out: Vec<Cycle> = Vec::new();
    for h in heats {
        let same = |c: &Cycle| {
            let end = c.end();
            // Two stretches at once are two appliances.
            if h.from < end {
                return None;
            }
            let gap = h.from - end;
            if gap > QUIET_GAP && c.on() >= WHOLE_USE && h.long() >= WHOLE_USE {
                return None;
            }
            let diff = (c.watts() - h.watts).abs() / c.watts().max(h.watts);
            let pulses = gap <= PULSE_GAP && diff <= 0.4;
            let far = gap <= HEAT_GAP
                && diff <= 0.15
                && h.long() >= LONG_HEAT
                && c.heats.iter().any(|x| x.long() >= LONG_HEAT)
                // If the motor had already stopped, it is another washing machine load.
                && motor(samples, end).is_none_or(|m| h.from - m.to <= PAUSE);
            (pulses || far).then_some((gap, diff))
        };
        let best = out
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((i, same(c)?)))
            .min_by(|(_, a), (_, b)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        match best {
            Some((i, _)) => out[i].heats.push(h),
            None => out.push(Cycle { heats: vec![h], motor: None, cooled: false }),
        }
    }
    out
}

/// Merges several cycles into one. Rings that overlap add power, not time.
pub fn join(parts: Vec<Cycle>) -> Cycle {
    let mut all: Vec<Heat> = parts.into_iter().flat_map(|c| c.heats).collect();
    all.sort_by_key(|h| h.from);
    let mut heats: Vec<Heat> = Vec::new();
    for h in all {
        match heats.last_mut() {
            Some(b) if h.from <= b.to => {
                let work = |h: &Heat| h.watts * h.long().as_seconds_f64();
                let total = work(b) + work(&h);
                b.to = b.to.max(h.to);
                b.watts = total / b.long().as_seconds_f64();
                b.open |= h.open;
                b.cut |= h.cut;
            }
            _ => heats.push(h),
        }
    }
    Cycle { heats, motor: None, cooled: false }
}

/// Watts by which the power oscillates per minute after the last heating phase. A washing machine's drum
/// turns, stops and reverses; a dishwasher barely moves.
pub fn motion(samples: &[Sample], c: &Cycle) -> f64 {
    // After a short use, what oscillates is another appliance.
    if c.heats.iter().all(|h| h.long() < LONG_HEAT) {
        return 0.0;
    }
    let from = c.heat_end() + TimeDelta::minutes(1);
    let s = between(samples, from, from + TimeDelta::minutes(30));
    let (Some(a), Some(b)) = (s.first(), s.last()) else { return 0.0 };
    // With very few minutes a rhythm can't be measured.
    let minutes = ((b.at - a.at).as_seconds_f64() / 60.0).max(5.0);
    swings(s).map(|(_, d)| d.abs()).sum::<f64>() / minutes
}

fn between(samples: &[Sample], from: DateTime<Utc>, to: DateTime<Utc>) -> &[Sample] {
    let at = |t| samples.partition_point(|s| s.at < t);
    &samples[at(from)..at(to).max(at(from))]
}

/// Changes the size of a motor's, with their sign.
fn swings(s: &[Sample]) -> impl Iterator<Item = (DateTime<Utc>, f64)> {
    s.windows(2).map(|w| (w[1].at, w[1].watts - w[0].watts)).filter(|(_, d)| SWING.contains(&d.abs()))
}

/// How long the motor keeps running after heating, until the end of the spin.
/// It only makes sense if the appliance looks like a washing machine.
pub fn motor(samples: &[Sample], from: DateTime<Utc>) -> Option<Heat> {
    let s = between(samples, from + TimeDelta::seconds(30), from + MAX_MOTOR);
    let moves: Vec<_> = swings(s).collect();
    // Moments when the power has changed direction several times in the last minutes.
    let mut last = None;
    for (i, m) in moves.iter().enumerate() {
        let recent = &moves[moves.partition_point(|x| x.0 <= m.0 - RHYTHM)..=i];
        if recent.windows(2).filter(|w| w[0].1 * w[1].1 < 0.0).count() < TURNS {
            continue;
        }
        if m.0 - last.unwrap_or(from + RHYTHM) > PAUSE {
            break;
        }
        last = Some(m.0);
    }
    let last = last?;
    // It ends with the drop after the spin, if it can be seen.
    let to = moves
        .iter()
        .rev()
        .find(|(at, d)| *at <= last + RHYTHM && *at > last - RHYTHM && *d <= -SPIN_DROP)
        .map_or(last, |m| m.0);
    let mut watts: Vec<f64> = between(samples, from, to).iter().map(|s| s.watts).collect();
    watts.sort_by(f64::total_cmp);
    // What stands out above the lowest level: the rest belongs to other appliances.
    let low = *watts.get(watts.len() / 10)?;
    let mean = watts.iter().sum::<f64>() / watts.len() as f64;
    Some(Heat { from, to, watts: mean - low, open: false, cut: false })
}

/// Long low-power uses, such as a heat pump dryer. Only for an appliance clamp:
/// on the home's total they would be confused with anything.
pub fn quiet_runs(samples: &[Sample], heats: &[Heat]) -> Vec<Cycle> {
    let on = |at: DateTime<Utc>| heats.iter().filter(move |h| h.from <= at && at < h.to);
    let rest: Vec<f64> = samples.iter().map(|s| s.watts - on(s.at).map(|h| h.watts).sum::<f64>()).collect();
    // The median removes the isolated tumbles a dryer uses to avoid creases when it finishes.
    let smooth: Vec<f64> =
        (0..rest.len()).map(|i| median(&rest[i.saturating_sub(3)..(i + 4).min(rest.len())])).collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in 0..rest.len() {
        if smooth[i] < QUIET_WATTS {
            continue;
        }
        match runs.last_mut() {
            Some(r) if samples[i].at - samples[r.1].at <= QUIET_GAP => r.1 = i,
            _ => runs.push((i, i)),
        }
    }
    runs.into_iter()
        .filter(|&(a, b)| samples[b].at - samples[a].at >= QUIET_LONG)
        // A powerful appliance whose usage changes gradually leaves a remainder that isn't another appliance.
        .filter(|&(a, b)| (a..=b).filter(|&i| on(samples[i].at).next().is_some()).count() * 2 < b - a)
        .map(|(a, b)| Cycle {
            heats: vec![Heat {
                from: samples[a].at,
                to: samples[b].at,
                watts: rest[a..=b].iter().sum::<f64>() / (b - a + 1) as f64,
                open: b + 4 >= samples.len(),
                cut: samples[a..=b].windows(2).any(|w| w[1].at - w[0].at > HOLE),
            }],
            motor: None,
            cooled: cooled(&samples[a..=b], &smooth[a..=b]),
        })
        .collect()
}

pub fn median(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// After a long, steady use, it drops suddenly and goes on for a few minutes with the drum running.
fn cooled(samples: &[Sample], watts: &[f64]) -> bool {
    let level = median(watts);
    let Some(last) = watts.iter().rposition(|w| *w > level * COOLING_SHARE) else { return false };
    let (from, end) = (samples[last].at, samples[samples.len() - 1].at);
    from - samples[0].at >= WHOLE_USE && COOLING.contains(&(end - from))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use chrono::TimeZone;

    pub fn t(secs: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap() + TimeDelta::seconds(secs)
    }

    /// One reading every 10 s from (second, watts); each level lasts until the next.
    pub fn trace(levels: &[(i64, f64)], until: i64) -> Vec<Sample> {
        (0..until / 10)
            .map(|i| {
                let s = i * 10;
                let watts = levels.iter().rev().find(|(from, _)| *from <= s).map_or(0.0, |l| l.1);
                Sample { at: t(s), watts }
            })
            .collect()
    }

    fn found(s: &[Sample]) -> Vec<Cycle> {
        cycles(heats(s), s)
    }

    /// A washing machine: heats for 13 minutes, moves the drum for 24, spins for 6 and stops.
    fn wash(start: i64, base: f64) -> Vec<(i64, f64)> {
        let mut v = vec![(start, base + 2000.0)];
        v.extend((0..72).map(|i| (start + 780 + i * 20, base + if i % 2 == 0 { 40.0 } else { 170.0 })));
        v.extend([(start + 2220, base + 180.0), (start + 2400, base + 290.0), (start + 2580, base)]);
        v
    }

    fn spans(h: &[Heat]) -> Vec<(i64, i64, f64)> {
        h.iter().map(|h| ((h.from - t(0)).num_seconds(), (h.to - t(0)).num_seconds(), h.watts)).collect()
    }

    #[test]
    fn a_rise_in_two_readings_is_one_heat() {
        let s = trace(&[(0, 100.0), (600, 1400.0), (610, 2100.0), (900, 2040.0), (1200, 110.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 1200, (2000.0 + 1930.0) / 2.0)]);
    }

    #[test]
    fn overlapping_devices_are_told_apart() {
        // +2000, +1000, −2000, −1000.
        let s = trace(&[(0, 100.0), (600, 2100.0), (900, 3100.0), (1200, 1100.0), (1500, 100.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 1200, 2000.0), (900, 1500, 1000.0)]);
        assert_eq!(found(&s).len(), 2);
    }

    #[test]
    fn several_switched_off_at_once() {
        let s = trace(&[(0, 100.0), (600, 1100.0), (900, 2600.0), (1200, 100.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 1200, 1000.0), (900, 1200, 1500.0)]);
    }

    #[test]
    fn lowering_the_hob_splits_the_heat_but_not_the_cycle() {
        let s = trace(&[(0, 100.0), (600, 1900.0), (900, 1300.0), (1200, 100.0)], 2000);
        assert_eq!(spans(&heats(&s)), [(600, 900, 1800.0), (900, 1200, 1200.0)]);
        assert_eq!(found(&s).len(), 1);
    }

    #[test]
    fn distant_heats_of_the_same_power_are_one_cycle() {
        let two = |second| {
            let s = trace(
                &[(0, 100.0), (600, 2100.0), (1200, 100.0), (second, 2110.0), (second + 400, 100.0)],
                second + 2000,
            );
            found(&s).len()
        };
        assert_eq!(two(1200 + 130 * 60), 1);
        assert_eq!(two(1200 + 200 * 60), 2);
        // Two kettles an hour apart aren't a cycle.
        let s = trace(&[(0, 100.0), (600, 2100.0), (750, 100.0), (4000, 2100.0), (4150, 100.0)], 5000);
        assert_eq!(found(&s).len(), 2);
    }

    #[test]
    fn small_changes_and_missing_readings() {
        assert!(heats(&trace(&[(0, 100.0), (300, 250.0), (600, 90.0)], 900)).is_empty());
        assert!(heats(&[]).is_empty());
        let mut s = trace(&[(0, 100.0), (600, 2100.0), (3000, 100.0)], 4000);
        s.retain(|x| !(t(1000)..t(1300)).contains(&x.at));
        let h = heats(&s);
        assert_eq!((spans(&h), h[0].cut), (vec![(600, 3000, 2000.0)], true));
        s.retain(|x| !(t(1000)..t(2500)).contains(&x.at));
        assert_eq!(spans(&heats(&s)), [(600, 990, 2000.0)]);
    }

    #[test]
    fn nothing_uses_more_than_the_whole_home() {
        // It goes off little by little while something else is left on: its drop is never seen.
        let s = trace(
            &[
                (0, 200.0),
                (600, 2200.0),
                (1200, 1950.0),
                (1230, 1700.0),
                (1260, 1450.0),
                (1290, 1200.0),
                (1320, 950.0),
                (1350, 700.0),
                (1380, 500.0),
            ],
            9000,
        );
        let h = heats(&s);
        assert_eq!(h.len(), 1);
        assert!(h[0].to <= t(1380) && !h[0].open, "{h:?}");
    }

    #[test]
    fn a_running_device_stays_open() {
        let c = found(&trace(&[(0, 100.0), (600, 2100.0)], 1000));
        assert!(c[0].open());
        assert_eq!((c[0].end(), c[0].on().num_seconds()), (t(990), 390));
    }

    #[test]
    fn a_wash_ends_when_the_drum_stops() {
        let mut levels = vec![(0, 260.0)];
        levels.extend(wash(600, 260.0));
        let s = trace(&levels, 6000);
        let c = found(&s);
        assert_eq!(c.len(), 1);
        let m = motor(&s, c[0].heat_end()).unwrap();
        assert_eq!((m.from, m.to), (t(1380), t(3180)), "hasta la caída del centrifugado");
        assert!((60.0..200.0).contains(&m.watts), "{}", m.watts);
        assert!(motion(&s, &c[0]) > 150.0);
        // A dishwasher or an oven leaves no motor behind.
        let s = trace(&[(0, 260.0), (600, 2260.0), (1380, 280.0), (1500, 260.0)], 6000);
        assert_eq!(motor(&s, t(1380)), None);
        assert!(motion(&s, &found(&s)[0]) < 20.0);
    }

    #[test]
    fn two_washes_in_a_row_are_two_cycles() {
        let mut levels = vec![(0, 260.0)];
        levels.extend(wash(600, 260.0));
        levels.extend(wash(3900, 500.0));
        assert_eq!(found(&trace(&levels, 8000)).len(), 2);
    }

    #[test]
    fn a_hair_dryer_on_top_of_a_washer() {
        // They turn on in the same reading; the hair dryer lasts three minutes.
        let s = trace(&[(0, 500.0), (600, 3450.0), (760, 2590.0), (1400, 520.0)], 2000);
        let h = heats(&s);
        assert_eq!(spans(&h).iter().map(|h| (h.0, h.1)).collect::<Vec<_>>(), [(600, 1400), (601, 760)]);
        assert!((h[0].watts - 2080.0).abs() < 30.0 && (h[1].watts - 860.0).abs() < 1.0);
        assert_eq!(found(&s).len(), 2);
    }

    #[test]
    fn a_heat_pump_dryer_next_to_a_microwave() {
        let s = trace(
            &[
                (0, 0.0),
                (600, 140.0),
                (660, 340.0),
                (1800, 420.0),
                (2400, 1540.0),
                (2520, 420.0),
                (4200, 0.0),
                // Isolated turns so as not to crease the clothes.
                (4300, 120.0),
                (4310, 0.0),
                (4400, 90.0),
                (4410, 0.0),
            ],
            6000,
        );
        let h = heats(&s);
        assert_eq!(spans(&h), [(2400, 2520, 1120.0)], "solo el microondas");
        let runs = quiet_runs(&s, &h);
        assert_eq!(runs.len(), 1);
        let dryer = &runs[0].heats[0];
        assert!(
            (dryer.from - t(600)).num_seconds().abs() <= 30 && (dryer.to - t(4200)).num_seconds().abs() <= 30
        );
        assert!((350.0..420.0).contains(&dryer.watts) && !dryer.open, "{dryer:?}");
        // Another dryer load five minutes later, with isolated turns in between.
        let s = trace(
            &[
                (0, 0.0),
                (600, 200.0),
                (660, 400.0),
                (3000, 0.0),
                (3060, 120.0),
                (3070, 0.0),
                (3300, 200.0),
                (3360, 400.0),
            ],
            5000,
        );
        let ends: Vec<_> = quiet_runs(&s, &heats(&s)).iter().map(|c| c.open()).collect();
        assert_eq!(ends, [false, true]);
        // The same if it starts suddenly.
        let s = trace(&[(0, 0.0), (600, 1900.0), (3000, 0.0), (3300, 1900.0)], 5000);
        assert_eq!((found(&s).len(), quiet_runs(&s, &heats(&s)).len()), (2, 0));
        // An oven that uses somewhat more over time isn't another appliance.
        let s = trace(&[(0, 0.0), (600, 2000.0), (1200, 2100.0), (3000, 0.0)], 4000);
        assert!(quiet_runs(&s, &heats(&s)).is_empty());
    }

    #[test]
    fn a_dryer_cools_down_and_then_tumbles() {
        // Momentary tumbles every minute, or one-minute ones every 12.
        for (every, long) in [(60, 10), (90, 20), (720, 60)] {
            let mut levels = vec![(0, 0.0), (600, 200.0), (660, 450.0), (3000, 110.0), (3420, 3.0)];
            for at in (3420 + every..7000).step_by(every as usize) {
                levels.extend([(at, 120.0), (at + long, 3.0)]);
            }
            let s = trace(&levels, 7200);
            let runs = quiet_runs(&s, &heats(&s));
            assert_eq!(runs.len(), 1, "los volteos no son otro uso: {every}");
            assert!((runs[0].end() - t(3420)).num_seconds().abs() <= 30, "ni lo alargan: {every}");
            assert!(runs[0].cooled && !runs[0].open());
        }
        // A sudden end or a steady level isn't cooling.
        for levels in [
            vec![(0, 0.0), (600, 200.0), (660, 450.0), (3420, 0.0)],
            vec![(0, 0.0), (600, 110.0), (3420, 0.0)],
        ] {
            let s = trace(&levels, 5000);
            assert!(!quiet_runs(&s, &heats(&s))[0].cooled);
        }
    }

    #[test]
    fn joining_adds_power_but_not_time() {
        let heat = |from, to, watts| Cycle {
            heats: vec![Heat { from: t(from), to: t(to), watts, open: false, cut: false }],
            motor: None,
            cooled: false,
        };
        let c = join(vec![heat(300, 900, 500.0), heat(0, 600, 1000.0), heat(1200, 1500, 800.0)]);
        assert_eq!(spans(&c.heats).iter().map(|h| (h.0, h.1)).collect::<Vec<_>>(), [(0, 900), (1200, 1500)]);
        assert_eq!(c.on(), TimeDelta::minutes(20));
        assert!((c.wh() - (600.0 * 1000.0 + 600.0 * 500.0 + 300.0 * 800.0) / 3600.0).abs() < 1e-9);
    }
}
