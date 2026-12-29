//! Usage of the appliances already recognized, to add it next to the measured ones.

use std::collections::BTreeMap;

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use sqlx::types::Json;

use super::Span;

/// Watt-hours of each hour.
pub type Hours = BTreeMap<DateTime<Utc>, f64>;

/// An appliance in one place, with all its uses in the period.
#[derive(Debug)]
pub struct Known {
    pub kind: String,
    /// Clamp that measures it along with others: identifier and name. Without it, it is in the rest of the home.
    pub meter: Option<(String, String)>,
    /// Zero for the fridge, which is always running.
    pub uses: usize,
    /// Sorted and without overlaps.
    pub spans: Vec<Span>,
}

impl Known {
    pub fn id(&self) -> String {
        match &self.meter {
            Some((id, _)) => format!("auto:{id}:{}", self.kind),
            None => format!("auto:{}", self.kind),
        }
    }

    pub fn hours(&self) -> Hours {
        let mut out = Hours::new();
        for s in split_hours(&self.spans) {
            *out.entry(hour(s.from)).or_default() += wh(&s);
        }
        out
    }
}

pub fn wh(s: &Span) -> f64 {
    s.watts * (s.to - s.from).as_seconds_f64() / 3600.0
}

pub fn hour(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(TimeDelta::hours(1)).expect("hour in range")
}

/// Splits the stretches on the hour, where the price changes.
pub fn split_hours(spans: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    for s in spans {
        let mut from = s.from;
        while from < s.to {
            let to = (hour(from) + TimeDelta::hours(1)).min(s.to);
            out.push(Span { from, to, watts: s.watts, motor: false });
            from = to;
        }
    }
    out
}

/// Adds up overlapping stretches, like two rings of the same hob, and trims to the period.
fn flatten(spans: &[Span], from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Span> {
    let mut cuts: Vec<_> = spans.iter().flat_map(|s| [s.from, s.to]).map(|t| t.clamp(from, to)).collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let watts: f64 = spans.iter().filter(|s| s.from < w[1] && s.to > w[0]).map(|s| s.watts).sum();
            (watts > 0.0).then_some(Span { from: w[0], to: w[1], watts, motor: false })
        })
        .collect()
}

/// A use, with the clamp where it was seen.
#[derive(sqlx::FromRow)]
pub(super) struct Row {
    kind: String,
    meter: Option<String>,
    meter_name: Option<String>,
    heats: Json<Vec<Span>>,
}

/// Puts together the uses of each appliance in each place.
pub(super) fn group(rows: Vec<Row>, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Known> {
    let mut by: BTreeMap<(Option<String>, String), Known> = BTreeMap::new();
    for r in rows {
        // A long cycle may touch the period only with a pause.
        if !r.heats.iter().any(|h| h.from < to && h.to > from) {
            continue;
        }
        let k = by.entry((r.meter.clone(), r.kind.clone())).or_insert_with(|| Known {
            kind: r.kind,
            meter: None,
            uses: 0,
            spans: Vec::new(),
        });
        k.meter = r.meter.zip(r.meter_name);
        k.uses += 1;
        k.spans.extend(r.heats.0);
    }
    by.into_values().map(|k| Known { spans: flatten(&k.spans, from, to), ..k }).collect()
}

/// Trims the estimate so that in no hour it exceeds what is available, which is measured.
pub fn cap(parts: &mut [&mut Hours], available: &Hours) {
    let mut sums = Hours::new();
    for (h, wh) in parts.iter().flat_map(|p| p.iter()) {
        *sums.entry(*h).or_default() += wh;
    }
    for (h, sum) in sums {
        let max = available.get(&h).copied().unwrap_or(0.0).max(0.0);
        if sum > max {
            for wh in parts.iter_mut().filter_map(|p| p.get_mut(&h)) {
                *wh *= max / sum;
            }
        }
    }
    parts.iter_mut().for_each(|p| p.retain(|_, wh| *wh > 0.0));
}

#[cfg(test)]
mod tests {
    use super::super::detect::tests::t;
    use super::*;

    fn span(from: i64, to: i64, watts: f64) -> Span {
        Span { from: t(from), to: t(to), watts, motor: false }
    }

    #[test]
    fn overlapping_spans_add_power_but_not_time() {
        let f =
            flatten(&[span(0, 600, 1000.0), span(300, 900, 500.0), span(1200, 1500, 800.0)], t(100), t(1300));
        assert_eq!(
            f,
            [span(100, 300, 1000.0), span(300, 600, 1500.0), span(600, 900, 500.0), span(1200, 1300, 800.0)]
        );
    }

    #[test]
    fn energy_goes_to_its_hour() {
        let k = Known { kind: "hob".into(), meter: None, uses: 1, spans: vec![span(3000, 4200, 1800.0)] };
        assert_eq!(k.hours().into_iter().collect::<Vec<_>>(), [(t(0), 300.0), (t(3600), 300.0)]);
    }

    #[test]
    fn estimates_never_exceed_what_was_measured() {
        let mut a = Hours::from([(t(0), 300.0), (t(3600), 100.0)]);
        let mut b = Hours::from([(t(0), 100.0), (t(7200), 50.0)]);
        cap(&mut [&mut a, &mut b], &Hours::from([(t(0), 200.0), (t(3600), 500.0)]));
        assert_eq!((a[&t(0)], a[&t(3600)], b[&t(0)]), (150.0, 100.0, 50.0));
        assert!(!b.contains_key(&t(7200)), "sin medida no se inventa");
    }
}
