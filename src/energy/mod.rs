//! Spreads usage over the hours and calculates its cost.

mod store;

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use utoipa::ToSchema;

pub use store::{close_days, days, device_hours, devices, first_hour, hours, last_power, record, samples};

/// If more time passes between readings, the hourly split is an estimate.
const MAX_GAP: TimeDelta = TimeDelta::minutes(15);

#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    pub hour: DateTime<Utc>,
    pub wh: f64,
    pub estimated: bool,
}

/// Spreads the counter difference by the time that falls in each hour.
/// If the counter goes down (a reset), nothing is counted and the reading is the new baseline.
pub fn allocate(prev: (DateTime<Utc>, f64), now: (DateTime<Utc>, f64)) -> Vec<Share> {
    let (t0, wh0) = prev;
    let (t1, wh1) = now;
    let delta = wh1 - wh0;
    let span = (t1 - t0).as_seconds_f64();
    if delta <= 0.0 || span <= 0.0 {
        return Vec::new();
    }
    let estimated = t1 - t0 > MAX_GAP;
    let mut out = Vec::new();
    let mut start = t0;
    while start < t1 {
        let hour = start.duration_trunc(TimeDelta::hours(1)).expect("hour in range");
        let end = (hour + TimeDelta::hours(1)).min(t1);
        out.push(Share { hour, wh: delta * (end - start).as_seconds_f64() / span, estimated });
        start = end;
    }
    out
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HourCost {
    pub hour: DateTime<Utc>,
    pub wh: f64,
    pub estimated: bool,
    /// `None` if there is no price for that hour.
    pub cost: Option<Decimal>,
    /// The same cost before taxes.
    pub cost_base: Option<Decimal>,
}

/// A clamp excluded from the total, with every stage in which it has been.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Device {
    /// Shelly identifier in lowercase.
    pub external_id: String,
    pub channel: i16,
    pub name: String,
    pub appliances: Vec<String>,
    /// Still measuring separately.
    pub active: bool,
    pub since: Option<DateTime<Utc>>,
    pub power_at: Option<DateTime<Utc>>,
    pub power_w: Option<f64>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeviceHour {
    pub external_id: String,
    pub channel: i16,
    #[sqlx(flatten)]
    pub hour: HourCost,
}

#[derive(Debug, Default, Clone, Serialize, ToSchema)]
pub struct Total {
    pub kwh: f64,
    pub cost: Decimal,
    pub cost_base: Decimal,
    /// Contracted power, social discount and meter, with taxes. Not in `cost`; only in day totals.
    pub fixed: Decimal,
    pub estimated: bool,
    /// Usage with no known price: not included in `cost`.
    pub kwh_without_price: f64,
    /// Hours with data.
    pub hours: i64,
}

impl Total {
    pub fn of(hours: &[HourCost]) -> Self {
        let mut t = Self::default();
        hours.iter().for_each(|h| t.add(h));
        t
    }

    pub fn add(&mut self, h: &HourCost) {
        self.hours += 1;
        self.kwh += h.wh / 1000.0;
        self.estimated |= h.estimated;
        self.cost_base += h.cost_base.unwrap_or_default();
        match h.cost {
            Some(c) => self.cost += c,
            None => self.kwh_without_price += h.wh / 1000.0,
        }
    }
}

impl Total {
    pub fn sum<'a>(items: impl IntoIterator<Item = &'a Total>) -> Self {
        items.into_iter().fold(Self::default(), |a, b| Self {
            kwh: a.kwh + b.kwh,
            cost: a.cost + b.cost,
            cost_base: a.cost_base + b.cost_base,
            fixed: a.fixed + b.fixed,
            estimated: a.estimated || b.estimated,
            kwh_without_price: a.kwh_without_price + b.kwh_without_price,
            hours: a.hours + b.hours,
        })
    }
}

impl Total {
    /// What is left after removing `part`. Never negative: two clamps' readings aren't simultaneous.
    pub fn minus(&self, part: &Total) -> Self {
        let left = |a: Decimal, b: Decimal| (a - b).max(Decimal::ZERO);
        Self {
            kwh: (self.kwh - part.kwh).max(0.0),
            cost: left(self.cost, part.cost),
            cost_base: left(self.cost_base, part.cost_base),
            fixed: Decimal::ZERO,
            kwh_without_price: (self.kwh_without_price - part.kwh_without_price).max(0.0),
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, h, m, 0).unwrap()
    }

    #[test]
    fn splits_across_the_hour() {
        let s = allocate((t(9, 58), 100.0), (t(10, 3), 200.0));
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].hour, s[1].hour), (t(9, 0), t(10, 0)));
        assert!((s[0].wh - 40.0).abs() < 1e-9 && (s[1].wh - 60.0).abs() < 1e-9);
        assert!(!s[0].estimated);
    }

    #[test]
    fn long_gap_is_estimated_and_keeps_the_total() {
        let s = allocate((t(8, 30), 0.0), (t(12, 30), 4000.0));
        assert_eq!(s.len(), 5);
        assert!(s.iter().all(|x| x.estimated));
        assert!((s.iter().map(|x| x.wh).sum::<f64>() - 4000.0).abs() < 1e-6);
    }

    #[test]
    fn counter_reset_counts_nothing() {
        assert!(allocate((t(9, 0), 5000.0), (t(9, 5), 3.0)).is_empty());
        assert!(allocate((t(9, 5), 1.0), (t(9, 5), 3.0)).is_empty());
    }
}
