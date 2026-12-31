//! Decides which appliance a cycle is by comparing its features with what is usual for each one.

use super::detect::Cycle;

/// Watts, minutes consuming, minutes from start to end, heating phases and oscillation afterwards.
/// In logarithms: the ratio matters, not the difference.
pub type Features = [f64; 5];

/// (median, factor covering two out of three cases) of each feature.
type Prior = [(f64, f64); 5];

/// Appliances it tries to recognize, with indicative values. The home's own examples replace them.
const PRIORS: &[(&str, Prior)] = &[
    ("washer", [(2050.0, 1.2), (15.0, 1.8), (20.0, 2.0), (1.5, 1.6), (180.0, 1.7)]),
    ("dishwasher", [(2050.0, 1.2), (16.0, 1.8), (100.0, 2.0), (2.0, 1.5), (25.0, 1.8)]),
    ("dryer", [(1500.0, 1.8), (60.0, 1.8), (75.0, 1.6), (3.0, 2.5), (60.0, 2.5)]),
    ("oven", [(2500.0, 1.3), (20.0, 1.8), (45.0, 1.8), (8.0, 2.0), (30.0, 2.0)]),
    ("hob", [(1700.0, 1.7), (12.0, 2.0), (18.0, 2.0), (6.0, 2.5), (30.0, 2.0)]),
    ("microwave", [(1200.0, 1.25), (2.5, 1.8), (3.0, 1.8), (1.2, 1.5), (30.0, 2.0)]),
    ("hair_dryer", [(1200.0, 1.5), (4.0, 1.8), (5.0, 1.9), (1.4, 1.6), (30.0, 2.0)]),
    ("water_heater", [(1500.0, 1.4), (45.0, 2.0), (60.0, 2.0), (1.5, 1.6), (30.0, 2.0)]),
    ("air", [(1200.0, 1.8), (60.0, 2.5), (100.0, 2.5), (4.0, 3.0), (40.0, 2.0)]),
    ("computer", [(300.0, 1.5), (180.0, 2.0), (180.0, 2.0), (1.0, 1.5), (40.0, 2.5)]),
];
/// Heat pump dryer: much less power and without stopping.
const HEAT_PUMP: Prior = [(500.0, 1.5), (80.0, 1.7), (80.0, 1.7), (1.0, 1.5), (30.0, 2.5)];
/// Oven heating for only a few minutes: high power and no thermostat pulses.
const SHORT_OVEN: Prior = [(3300.0, 1.2), (5.0, 2.0), (6.0, 2.0), (1.2, 1.5), (30.0, 2.0)];
/// What ending by cooling the clothes adds in favor of the dryer.
const COOLED: f64 = 2.0;
/// Margin around a use that someone marked as «Otro».
const NEAR_OTHER: f64 = 1.5;
/// Always competes, so as not to force an answer.
pub const UNKNOWN: &str = "unknown";
const ANYTHING: Prior = [(1500.0, 2.2), (6.0, 3.5), (10.0, 4.0), (2.0, 2.5), (50.0, 3.0)];

/// Weight of the indicative values, in number of examples.
const PRIOR_WEIGHT: f64 = 2.0;
/// Minimum margin: two uses of the same appliance are never identical.
const MIN_SPREAD: f64 = 0.15;
/// The features are alike: counting them as independent would give too much certainty.
const TEMPER: f64 = 0.7;

/// From here on it is assigned automatically.
pub const SURE: f64 = 0.85;
/// Below this it isn't even likely.
pub const LIKELY: f64 = 0.5;

pub fn kinds() -> impl Iterator<Item = &'static str> {
    PRIORS.iter().map(|p| p.0)
}

pub fn features(c: &Cycle, motion: f64) -> Features {
    let minutes = |d: chrono::TimeDelta| (d.as_seconds_f64() / 60.0).max(0.2);
    [
        c.watts().max(1.0),
        minutes(c.on()),
        minutes(c.heat_end() - c.start()),
        c.heats.len() as f64,
        // Below 20 W per minute it is the home's normal variation.
        motion.max(20.0),
    ]
    .map(f64::ln)
}

fn log_density(prior: &Prior, examples: &[&Features], x: &Features) -> f64 {
    let n = examples.len() as f64;
    (0..x.len())
        .map(|i| {
            let (m0, s0) = (prior[i].0.ln(), prior[i].1.ln());
            let mean = (PRIOR_WEIGHT * m0 + examples.iter().map(|e| e[i]).sum::<f64>()) / (PRIOR_WEIGHT + n);
            // Until there are several examples, how much the appliance varies isn't known.
            let spread: f64 = examples.iter().map(|e| (e[i] - mean).powi(2)).sum();
            let var = ((PRIOR_WEIGHT * s0 * s0 + spread) / (PRIOR_WEIGHT + n)).max(MIN_SPREAD * MIN_SPREAD);
            -0.5 * ((x[i] - mean).powi(2) / var + var.ln())
        })
        .sum::<f64>()
        * TEMPER
}

/// How much it resembles something a person said is «Otro». It only counts if no answer for the
/// candidates is closer: one mistake must not hide a known appliance.
fn like_other(examples: &[(String, Features)], candidates: &[&str], x: &Features) -> Option<f64> {
    let far = |e: &Features| e.iter().zip(x).map(|(a, b)| (a - b).powi(2)).sum::<f64>();
    let nearest = |other: bool| {
        examples
            .iter()
            .filter(|(k, _)| if other { k == "other" } else { candidates.contains(&k.as_str()) })
            .map(|(_, e)| far(e))
            .min_by(f64::total_cmp)
    };
    let d = nearest(true)?;
    if nearest(false).is_some_and(|known| known <= d) {
        return None;
    }
    let var = NEAR_OTHER.ln().powi(2);
    Some(-0.5 * (d / var + x.len() as f64 * var.ln()) * TEMPER)
}

/// The most that is promised given that appliance's confirmed examples.
fn cap(examples: usize) -> f64 {
    match examples {
        0 => 0.6,
        1 | 2 => 0.8,
        _ => 0.95,
    }
}

/// Probability of each candidate, from highest to lowest. They add up to 1 with `UNKNOWN`.
pub fn classify(
    x: &Features,
    candidates: &[&str],
    examples: &[(String, Features)],
    cut: bool,
    cooled: bool,
) -> Vec<(String, f64)> {
    let of =
        |kind: &str| -> Vec<&Features> { examples.iter().filter(|e| e.0 == kind).map(|e| &e.1).collect() };
    let mut scores: Vec<(&str, f64, f64)> = PRIORS
        .iter()
        .filter(|p| candidates.contains(&p.0))
        .map(|(kind, prior)| {
            let ex = of(kind);
            let mut score = log_density(prior, &ex, x);
            match *kind {
                "dryer" => {
                    score = score.max(log_density(&HEAT_PUMP, &ex, x)) + if cooled { COOLED } else { 0.0 }
                }
                "oven" => score = score.max(log_density(&SHORT_OVEN, &ex, x)),
                _ => {}
            }
            (*kind, score, cap(ex.len()))
        })
        .collect();
    let unknown = log_density(&ANYTHING, &[], x);
    let other = like_other(examples, candidates, x).unwrap_or(f64::MIN);
    scores.push((UNKNOWN, unknown.max(other), 1.0));
    let top = scores.iter().map(|s| s.1).fold(f64::MIN, f64::max);
    let sum: f64 = scores.iter().map(|s| (s.1 - top).exp()).sum();
    let mut spare = 0.0;
    let mut out: Vec<(String, f64)> = scores
        .into_iter()
        .map(|(kind, score, cap)| {
            let p = (score - top).exp() / sum;
            // With missing readings the features are less reliable.
            let limit = if kind == UNKNOWN { 1.0 } else { cap * if cut { 0.8 } else { 1.0 } };
            spare += (p - limit).max(0.0);
            (kind.to_owned(), p.min(limit))
        })
        .collect();
    out.last_mut().expect("the unknown is always there").1 += spare;
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUSE: &[&str] = &["washer", "dishwasher", "oven", "hob", "microwave"];

    fn f(watts: f64, on: f64, total: f64, heats: f64, after: f64) -> Features {
        [watts, on, total, heats, after].map(f64::ln)
    }
    fn best(x: Features, examples: &[(String, Features)]) -> (String, f64) {
        classify(&x, HOUSE, examples, false, false).remove(0)
    }

    #[test]
    fn typical_cycles_without_examples() {
        for (kind, x) in [
            ("dishwasher", f(2050.0, 15.0, 140.0, 2.0, 25.0)),
            ("washer", f(2000.0, 16.0, 16.0, 1.0, 300.0)),
            ("microwave", f(1200.0, 2.0, 2.0, 1.0, 20.0)),
            ("oven", f(2600.0, 22.0, 50.0, 9.0, 20.0)),
            // A single heating phase and a lot of motor afterwards.
            ("washer", f(1915.0, 12.8, 12.8, 1.0, 216.0)),
        ] {
            let (got, p) = best(x, &[]);
            assert_eq!(got, kind);
            assert!(p <= 0.6, "sin ejemplos no se promete más: {p}");
        }
        // Very far from anything known.
        assert_eq!(best(f(6000.0, 300.0, 300.0, 1.0, 900.0), &[]).0, UNKNOWN);
    }

    #[test]
    fn both_kinds_of_dryer() {
        for x in [f(1800.0, 60.0, 75.0, 3.0, 50.0), f(400.0, 70.0, 70.0, 1.0, 20.0)] {
            let r = classify(&x, &["dryer", "oven", "microwave"], &[], false, false);
            assert_eq!(r[0].0, "dryer", "{r:?}");
        }
    }

    #[test]
    fn a_short_oven_is_told_by_its_power() {
        let kitchen = &["dryer", "oven", "microwave"];
        let r = classify(&f(3400.0, 2.7, 2.7, 1.0, 20.0), kitchen, &[], false, false);
        assert_eq!(r[0].0, "oven", "{r:?}");
        let r = classify(&f(1120.0, 1.3, 1.3, 1.0, 20.0), kitchen, &[], false, false);
        assert_eq!(r[0].0, "microwave", "{r:?}");
        // A kettle on the home's total doesn't become an oven.
        assert_ne!(best(f(2100.0, 3.0, 3.0, 1.0, 20.0), &[]).0, "oven");
    }

    #[test]
    fn other_teaches_what_not_to_confuse() {
        // A kettle, and a home where the hob is already known.
        let kettle = f(1700.0, 4.0, 5.0, 2.0, 25.0);
        let hob = |k: f64| ("hob".to_owned(), f(1500.0 * k, 12.0 * k, 16.0 * k, 5.0, 25.0));
        let mut examples = vec![hob(0.7), hob(1.0), hob(1.3)];
        let p = |x: &Features, ex: &[(String, Features)]| {
            classify(x, HOUSE, ex, false, false).into_iter().find(|g| g.0 == "hob").unwrap().1
        };
        let (before, usual) = (p(&kettle, &examples), p(&hob(1.1).1, &examples));
        examples.push(("other".to_owned(), f(1650.0, 4.2, 5.0, 2.0, 25.0)));
        assert!(p(&kettle, &examples) < before / 2.0, "{before} {}", p(&kettle, &examples));
        assert_eq!(p(&hob(1.1).1, &examples), usual, "lo que se parece a la vitro no cambia");
        // A mistaken «Otro» on top of a good example doesn't hide it either.
        examples.push(("other".to_owned(), hob(1.0).1));
        assert_eq!(p(&hob(1.0).1, &examples), p(&hob(1.0).1, &examples[..3]));
    }

    #[test]
    fn cooling_down_points_to_a_dryer() {
        let x = f(1000.0, 25.0, 25.0, 1.0, 20.0);
        let p = |cooled| {
            let r = classify(&x, &["dryer", "washer", "air"], &[], false, cooled);
            r.into_iter().find(|g| g.0 == "dryer").unwrap().1
        };
        assert!(p(true) > p(false), "{} {}", p(true), p(false));
    }

    #[test]
    fn probabilities_add_up_and_only_include_candidates() {
        let r = classify(&f(2050.0, 15.0, 140.0, 2.0, 25.0), &["dryer", "oven"], &[], true, false);
        assert!((r.iter().map(|x| x.1).sum::<f64>() - 1.0).abs() < 1e-9);
        assert_eq!(r.len(), 3);
        assert!(r.iter().all(|(k, p)| k == UNKNOWN || *p <= 0.48 + 1e-9));
    }

    #[test]
    fn examples_teach_and_unlock_certainty() {
        // An unusual dishwasher, with a single short heating phase.
        let odd = f(1500.0, 8.0, 8.0, 1.0, 20.0);
        let example = |k: f64| ("dishwasher".to_owned(), f(1500.0 * k, 8.0 * k, 8.0 * k, 1.0, 20.0));
        let p = |n: usize| {
            classify(
                &odd,
                HOUSE,
                &[example(1.0), example(1.05), example(0.95), example(1.0), example(1.02)][..n],
                false,
                false,
            )
            .into_iter()
            .find(|x| x.0 == "dishwasher")
            .unwrap()
            .1
        };
        assert!(p(0) < p(1) && p(1) < p(3) && p(3) < p(5), "{} {} {} {}", p(0), p(1), p(3), p(5));
        assert!(p(5) >= SURE);
    }
}
