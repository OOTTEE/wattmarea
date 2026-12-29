//! Standby power: the level the home never drops below, or hardly ever.

use chrono::{DateTime, Days, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::prices::{Zone, day_bounds};

/// Days that are queried and drawn.
const WINDOW: u64 = 30;
/// Days used to calculate the value shown.
pub const TYPICAL_DAYS: usize = 7;
/// A value from longer ago no longer describes the home.
const RECENT: u64 = 14;
/// A rise counts if it lasts these days and exceeds both the percentage and the watts.
const RISE_DAYS: usize = 3;
const RISE_RATIO: f64 = 1.25;
const RISE_WATTS: f64 = 10.0;
/// Earlier days needed to know what was normal.
const RISE_MIN_BASE: usize = 5;

#[derive(Debug, Clone, PartialEq, Serialize, sqlx::FromRow, ToSchema)]
#[schema(as = StandbyDay)]
pub struct Floor {
    pub date: NaiveDate,
    pub watts: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = StandbyRise)]
pub struct Rise {
    pub before: f64,
    pub now: f64,
}

#[derive(Debug, Default, Serialize, ToSchema)]
#[schema(as = StandbyPower)]
pub struct Standby {
    /// Floor of each finished day with enough readings.
    pub days: Vec<Floor>,
    /// Median of the last `days_used` days.
    pub watts: Option<f64>,
    pub days_used: usize,
    pub rise: Option<Rise>,
    /// The home exports to the grid: what the clamp measures is no longer what it uses.
    pub exports: bool,
}

/// Middle value. Nothing if there are no values.
pub fn median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    Some(if v.len() % 2 == 1 { v[m] } else { (*v.get(m)? + v[m - 1]) / 2.0 })
}

fn typical(days: &[Floor], today: NaiveDate) -> (Option<f64>, usize) {
    let recent: Vec<f64> = days
        .iter()
        .rev()
        .take(TYPICAL_DAYS)
        .filter(|d| d.date >= today - Days::new(RECENT))
        .map(|d| d.watts)
        .collect();
    (median(recent.iter().copied()), recent.len())
}

/// The last three days clearly exceed the norm of the seven before them.
fn rise(days: &[Floor], today: NaiveDate) -> Option<Rise> {
    let (before, last) = days.split_at(days.len().checked_sub(RISE_DAYS)?);
    // A day without data in between is allowed, but not an old rise.
    if last[0].date < today - Days::new(RISE_DAYS as u64 + 1) || before.len() < RISE_MIN_BASE {
        return None;
    }
    let base = median(before.iter().rev().take(TYPICAL_DAYS).map(|d| d.watts))?;
    let high = |d: &Floor| d.watts > base * RISE_RATIO && d.watts > base + RISE_WATTS;
    last.iter().all(high).then_some(Rise { before: base, now: median(last.iter().map(|d| d.watts))? })
}

/// A day's floor is the 5th percentile of its readings: it discards isolated drops and odd data.
/// Only finished days with more than 20 hours of continuous readings count.
pub async fn of(db: &PgPool, user: Uuid, zone: &Zone, now: DateTime<Utc>) -> anyhow::Result<Standby> {
    let today = zone.today(now);
    let rows: Vec<(NaiveDate, f64, bool, bool)> = sqlx::query_as(
        // The home's readings are added up as in energy::samples.
        "WITH house AS (
             SELECT s.taken_at AS at, sum(s.power_w) AS w
             FROM devices d JOIN energy_samples s ON s.device_id = d.id
             WHERE d.user_id = $1 AND d.role = 'main' AND s.taken_at >= $2 AND s.taken_at < $3
             GROUP BY s.taken_at
             HAVING count(*) >= (
                 SELECT count(*) FROM devices m WHERE m.user_id = $1 AND m.role = 'main'
                   AND m.created_at <= s.taken_at AND (m.retired_at IS NULL OR m.retired_at > s.taken_at))
         ), gaps AS (
             SELECT at, w, at - lag(at) OVER (ORDER BY at) AS gap FROM house
         )
         SELECT (at AT TIME ZONE $4)::date AS day,
                greatest(percentile_cont(0.05) WITHIN GROUP (ORDER BY w), 0),
                coalesce(sum(gap) FILTER (WHERE gap <= interval '15 minutes') > interval '20 hours', false),
                min(w) < -20
         FROM gaps GROUP BY 1 ORDER BY 1",
    )
    .bind(user)
    .bind(day_bounds(today - Days::new(WINDOW), zone.tz).0)
    .bind(day_bounds(today, zone.tz).0)
    .bind(zone.tz.name())
    .fetch_all(db)
    .await?;
    if rows.iter().any(|r| r.3) {
        return Ok(Standby { exports: true, ..Default::default() });
    }
    let days: Vec<Floor> =
        rows.into_iter().filter(|r| r.2).map(|(date, watts, ..)| Floor { date, watts }).collect();
    let (watts, days_used) = typical(&days, today);
    Ok(Standby { watts, days_used, rise: rise(&days, today), days, exports: false })
}

/// Average price in €/kWh before taxes over the last 30 days. A constant load pays the simple average.
pub async fn mean_price(
    db: &PgPool,
    user: Uuid,
    zone: &Zone,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<Decimal>> {
    sqlx::query_scalar(
        "SELECT avg(p.price) / 1000
         FROM generate_series(date_trunc('hour', $3 - interval '30 days') + interval '1 hour', $3,
                              interval '1 hour') h(hour)
         CROSS JOIN LATERAL hour_price($1, $2, h.hour) p",
    )
    .bind(user)
    .bind(zone.id)
    .bind(now)
    .fetch_one(db)
    .await
}

/// kWh of a constant load over a year.
pub fn kwh_year(watts: f64) -> f64 {
    watts * 24.0 * 365.0 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()
    }
    /// One value per day; the last one is yesterday.
    fn days(watts: &[f64]) -> Vec<Floor> {
        let n = watts.len() as u64;
        (0..n).zip(watts).map(|(i, w)| Floor { date: today() - Days::new(n - i), watts: *w }).collect()
    }

    #[test]
    fn typical_is_the_median_of_the_last_seven() {
        let d = days(&[900.0, 60.0, 61.0, 62.0, 500.0, 63.0, 64.0, 65.0]);
        assert_eq!(typical(&d, today()), (Some(63.0), 7));
        assert_eq!(typical(&days(&[60.0, 70.0]), today()), (Some(65.0), 2));
        assert_eq!(typical(&[], today()), (None, 0));
        assert_eq!(typical(&d, today() + Days::new(40)), (None, 0), "old data");
    }

    #[test]
    fn rise_needs_three_days_and_a_real_difference() {
        let with = |last: [f64; 3]| [vec![60.0; 7], last.to_vec()].concat();
        assert_eq!(rise(&days(&with([90.0, 95.0, 91.0])), today()), Some(Rise { before: 60.0, now: 91.0 }));
        assert_eq!(rise(&days(&with([90.0, 70.0, 91.0])), today()), None, "one normal day");
        assert_eq!(rise(&days(&with([74.0; 3])), today()), None, "less than 25%");
        assert_eq!(rise(&days(&[vec![10.0; 7], vec![15.0; 3]].concat()), today()), None, "few watts");
        assert_eq!(rise(&days(&[vec![60.0; 4], vec![90.0; 3]].concat()), today()), None, "few days");
        assert_eq!(rise(&days(&with([90.0; 3])), today() + Days::new(3)), None, "old rise");
        assert_eq!(rise(&days(&[90.0]), today()), None);
    }
}
