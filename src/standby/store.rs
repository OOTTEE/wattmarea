//! Floor of each day and average price, from the database.

use chrono::{DateTime, Days, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::{Day, Standby, WINDOW, summary};
use crate::prices::{Zone, day_bounds};

/// The home's standby power, with its last 30 days.
pub async fn of(db: &PgPool, user: Uuid, zone: &Zone, now: DateTime<Utc>) -> anyhow::Result<Standby> {
    let today = zone.today(now);
    let rows: Vec<Day> = sqlx::query_as(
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
    Ok(summary(rows, today))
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
