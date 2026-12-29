//! Readings and prices of the timeline, from the database.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::{DeviceUsage, HourPrices, Key, MIN_WATTS, Range, Step, Stored, timeline};
use crate::{
    assistant, energy,
    prices::{PricePoint, Zone},
};

/// Prices for the zone and taxes of the time.
pub async fn hour_prices(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> sqlx::Result<HourPrices> {
    let rows: Vec<(DateTime<Utc>, Decimal, Decimal)> = sqlx::query_as(
        "SELECT h.hour, p.price * coalesce(e.tax_factor,
                    (1 + u.electricity_tax_pct / 100) * (1 + u.vat_pct / 100)), p.price
         FROM generate_series(date_trunc('hour', $2::timestamptz), $3::timestamptz, interval '1 hour') h(hour)
         JOIN users u ON u.id = $1
         LEFT JOIN energy_hourly e ON e.user_id = u.id AND e.hour = h.hour
         CROSS JOIN LATERAL hour_price(u.id, coalesce(e.zone, u.zone), h.hour) p
         WHERE h.hour < $3 AND p.price IS NOT NULL",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(h, cost, base)| (h, (cost, base))).collect())
}

/// When each clamp and each recognized appliance was used.
pub async fn of(
    db: &PgPool,
    prices: &[PricePoint],
    user: Uuid,
    zone: &Zone,
    range: Range,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<DeviceUsage>> {
    // A clamp has several stages in `devices` if it stopped being excluded and was excluded again.
    let stages: HashMap<Uuid, Key> = sqlx::query_as::<_, (Uuid, String, i16)>(
        "SELECT id, lower(external_id), channel FROM devices WHERE user_id = $1 AND role = 'sub'",
    )
    .bind(user)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|(id, external_id, channel)| (id, (external_id, channel)))
    .collect();
    // Only the readings in use and the ends of each measured period: over a year they are a small part.
    let steps: Vec<Step> = sqlx::query_as(
        "SELECT * FROM (
             SELECT device, t0, wh0, t1, wh1, ends, coalesce(t1 - t0 > interval '15 minutes', true) AS starts,
                    coalesce(t1 - t0 <= interval '15 minutes' AND t1 > $2
                        AND (wh1 - wh0) * 3600 > $4 * extract(epoch FROM t1 - t0)::float8, false) AS used
             FROM (
                 SELECT device_id AS device, taken_at AS t1, total_wh AS wh1, lag(taken_at) OVER w AS t0,
                        lag(total_wh) OVER w AS wh0, lead(taken_at) OVER w IS NULL AS ends
                 FROM energy_samples
                 WHERE device_id = ANY($1) AND taken_at > $2 - interval '15 minutes' AND taken_at <= $3
                 WINDOW w AS (PARTITION BY device_id ORDER BY taken_at)) a) b
         WHERE used OR starts OR ends ORDER BY t1",
    )
    .bind(stages.keys().copied().collect::<Vec<_>>())
    .bind(from)
    .bind(to)
    .bind(MIN_WATTS)
    .fetch_all(db)
    .await?;
    let stored = Stored {
        stages,
        steps,
        price_of: hour_prices(db, user, from, to).await?,
        devices: energy::devices(db, user).await?,
        recognized: assistant::recognized(db, user, from, to).await?,
    };
    Ok(timeline(stored, prices, zone, range, (from, to)))
}
