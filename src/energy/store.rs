//! Readings and usage in the database.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::{Device, DeviceHour, HourCost, Total, allocate};
use crate::{
    meters::Reading,
    prices::{Zone, day_bounds, tax_factor},
};

/// Stores a reading and adds its usage to the corresponding hours.
pub async fn record(
    db: &PgPool,
    user: Uuid,
    device: Uuid,
    at: DateTime<Utc>,
    reading: &Reading,
) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    // Locks the row: two simultaneous readings can't count the same usage.
    let row: Option<(String, Decimal, Decimal, bool)> = sqlx::query_as(
        "SELECT u.zone, u.electricity_tax_pct, u.vat_pct, d.role = 'main'
         FROM devices d JOIN users u ON u.id = d.user_id
         WHERE d.id = $1 AND d.user_id = $2 AND d.retired_at IS NULL FOR UPDATE OF d",
    )
    .bind(device)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((zone, etax, vat, main)) = row else {
        return Ok(()); // The user has changed meters in the meantime.
    };
    let prev: Option<(DateTime<Utc>, f64)> = sqlx::query_as(
        "SELECT taken_at, total_wh FROM energy_samples WHERE device_id = $1 ORDER BY taken_at DESC LIMIT 1",
    )
    .bind(device)
    .fetch_optional(&mut *tx)
    .await?;
    if prev.is_some_and(|(t, _)| t >= at) {
        return Ok(());
    }
    let shares = prev.map(|p| allocate(p, (at, reading.total_wh))).unwrap_or_default();
    if let Some(z) = Zone::find(&zone).filter(|_| main) {
        // Late usage on an already closed day: it is reopened and recalculated.
        let days: Vec<NaiveDate> = shares.iter().map(|s| s.hour.with_timezone(&z.tz).date_naive()).collect();
        sqlx::query("DELETE FROM energy_daily WHERE user_id = $1 AND day = ANY($2)")
            .bind(user)
            .bind(days)
            .execute(&mut *tx)
            .await?;
    }
    for s in shares {
        if !main {
            // It is already inside the home's total: stored separately and not added.
            sqlx::query(
                "INSERT INTO device_hourly (device_id, hour, wh) VALUES ($1, $2, $3)
                 ON CONFLICT (device_id, hour) DO UPDATE SET wh = device_hourly.wh + excluded.wh",
            )
            .bind(device)
            .bind(s.hour)
            .bind(s.wh)
            .execute(&mut *tx)
            .await?;
            continue;
        }
        sqlx::query(
            "INSERT INTO energy_hourly (user_id, hour, wh, zone, tax_factor, estimated)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (user_id, hour) DO UPDATE SET wh = energy_hourly.wh + excluded.wh,
               zone = excluded.zone, tax_factor = excluded.tax_factor,
               estimated = energy_hourly.estimated OR excluded.estimated",
        )
        .bind(user)
        .bind(s.hour)
        .bind(s.wh)
        .bind(&zone)
        .bind(tax_factor(etax, vat))
        .bind(s.estimated)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO energy_samples (device_id, taken_at, total_wh, power_w) VALUES ($1, $2, $3, $4)",
    )
    .bind(device)
    .bind(at)
    .bind(reading.total_wh)
    .bind(reading.power_w)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn hours(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<HourCost>> {
    fetch_hours(db, user, from, to, None).await
}

pub async fn devices(db: &PgPool, user: Uuid) -> anyhow::Result<Vec<Device>> {
    Ok(sqlx::query_as(
        "SELECT DISTINCT ON (lower(d.external_id), d.channel)
                lower(d.external_id) AS external_id, d.channel, d.name, d.appliances,
                d.retired_at IS NULL AS active,
                nullif(min(d.created_at) OVER (PARTITION BY lower(d.external_id), d.channel), '-infinity') AS since,
                s.taken_at AS power_at, s.power_w
         FROM devices d LEFT JOIN LATERAL (
             SELECT taken_at, power_w FROM energy_samples WHERE device_id = d.id AND d.retired_at IS NULL
             ORDER BY taken_at DESC LIMIT 1) s ON true
         WHERE d.user_id = $1 AND d.role = 'sub'
         ORDER BY lower(d.external_id), d.channel, d.retired_at DESC NULLS FIRST",
    )
    .bind(user)
    .fetch_all(db)
    .await?)
}

/// Hourly usage of the excluded clamps, with the home's price and taxes for that hour.
pub async fn device_hours(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<DeviceHour>> {
    Ok(sqlx::query_as(
        "SELECT x.external_id, x.channel, x.hour, x.wh, coalesce(e.estimated, false) AS estimated,
                round(x.wh::numeric / 1000000 * p.price * coalesce(e.tax_factor,
                    (1 + u.electricity_tax_pct / 100) * (1 + u.vat_pct / 100)), 6) AS cost,
                round(x.wh::numeric / 1000000 * p.price, 6) AS cost_base
         FROM (
             SELECT lower(d.external_id) AS external_id, d.channel, h.hour, sum(h.wh) AS wh
             FROM devices d JOIN device_hourly h ON h.device_id = d.id
             WHERE d.user_id = $1 AND h.hour >= $2 AND h.hour < $3
             GROUP BY 1, 2, 3
         ) x
         JOIN users u ON u.id = $1
         LEFT JOIN energy_hourly e ON e.user_id = $1 AND e.hour = x.hour
         CROSS JOIN LATERAL hour_price(u.id, coalesce(e.zone, u.zone), x.hour) p
         ORDER BY x.hour",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}

/// With `open_days_in`, skips the hours of the days already closed in `energy_daily`.
async fn fetch_hours(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    open_days_in: Option<&Zone>,
) -> anyhow::Result<Vec<HourCost>> {
    Ok(sqlx::query_as(
        "SELECT e.hour, e.wh, e.estimated,
                round(e.wh::numeric / 1000000 * p.price * e.tax_factor, 6) AS cost,
                round(e.wh::numeric / 1000000 * p.price, 6) AS cost_base
         FROM energy_hourly e
         CROSS JOIN LATERAL hour_price(e.user_id, e.zone, e.hour) p
         WHERE e.user_id = $1 AND e.hour >= $2 AND e.hour < $3
           AND ($4::text IS NULL OR NOT EXISTS (
               SELECT 1 FROM energy_daily d WHERE d.user_id = $1 AND d.day = (e.hour AT TIME ZONE $4)::date))
         ORDER BY e.hour",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .bind(open_days_in.map(|z| z.tz.name()))
    .fetch_all(db)
    .await?)
}

/// Totals per day: closed ones come from `energy_daily`; the rest are calculated from the hours.
pub async fn days(
    db: &PgPool,
    user: Uuid,
    zone: &Zone,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<BTreeMap<NaiveDate, Total>> {
    let start = |d| day_bounds(d, zone.tz).0;
    // Hours first: if a day closes between the two queries, it isn't lost.
    let open = fetch_hours(db, user, start(from), start(to), Some(zone)).await?;
    let mut out: BTreeMap<NaiveDate, Total> = BTreeMap::new();
    for h in &open {
        out.entry(h.hour.with_timezone(&zone.tz).date_naive()).or_default().add(h);
    }
    let closed: Vec<(NaiveDate, f64, Decimal, Decimal, bool, i64)> = sqlx::query_as(
        "SELECT day, kwh, cost, cost_base, estimated, hours FROM energy_daily
         WHERE user_id = $1 AND day >= $2 AND day < $3",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?;
    for (day, kwh, cost, cost_base, estimated, hours) in closed {
        out.insert(day, Total { kwh, cost, cost_base, estimated, hours, ..Total::default() });
    }
    Ok(out)
}

/// Fixes the total of the finished days that have all their prices.
/// Waits for a later meter reading: before that, some of the day's usage may be missing.
pub async fn close_days(db: &PgPool, zone: &Zone, now: DateTime<Utc>) -> anyhow::Result<u64> {
    let r = sqlx::query(
        "INSERT INTO energy_daily (user_id, day, kwh, cost, cost_base, hours, estimated)
         SELECT h.user_id, h.day, sum(h.wh) / 1000,
                sum(round(h.wh::numeric / 1000000 * h.price * h.tax_factor, 6)),
                sum(round(h.wh::numeric / 1000000 * h.price, 6)),
                count(*), bool_or(h.estimated)
         FROM (
             SELECT e.*, (e.hour AT TIME ZONE $2)::date AS day, p.price
             FROM energy_hourly e JOIN users u ON u.id = e.user_id
             CROSS JOIN LATERAL hour_price(e.user_id, e.zone, e.hour) p
             WHERE u.zone = $1 AND e.hour < $3 AND NOT EXISTS (
                 SELECT 1 FROM energy_daily c
                 WHERE c.user_id = e.user_id AND c.day = (e.hour AT TIME ZONE $2)::date)
         ) h
         WHERE NOT EXISTS (
             SELECT 1 FROM devices d WHERE d.user_id = h.user_id AND d.retired_at IS NULL AND d.role = 'main'
               AND NOT EXISTS (SELECT 1 FROM energy_samples s WHERE s.device_id = d.id
                                 AND s.taken_at >= ((h.day + 1)::timestamp AT TIME ZONE $2)))
         GROUP BY h.user_id, h.day
         HAVING count(*) = count(h.price)
         ON CONFLICT DO NOTHING",
    )
    .bind(zone.id)
    .bind(zone.tz.name())
    .bind(day_bounds(zone.today(now), zone.tz).0)
    .execute(db)
    .await?;
    Ok(r.rows_affected())
}

/// First hour with stored usage.
pub async fn first_hour(db: &PgPool, user: Uuid) -> anyhow::Result<Option<DateTime<Utc>>> {
    Ok(sqlx::query_scalar("SELECT min(hour) FROM energy_hourly WHERE user_id = $1")
        .bind(user)
        .fetch_one(db)
        .await?)
}

/// The home's power at each reading. With several main meters, readings from the same pass
/// are added up; if any is missing, that moment is skipped so as not to draw a false drop.
pub async fn samples(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<(DateTime<Utc>, f64)>> {
    Ok(sqlx::query_as(
        "SELECT s.taken_at, sum(s.power_w) FROM devices d JOIN energy_samples s ON s.device_id = d.id
         WHERE d.user_id = $1 AND d.role = 'main' AND s.taken_at >= $2 AND s.taken_at < $3
         GROUP BY s.taken_at
         HAVING count(*) >= (
             SELECT count(*) FROM devices m WHERE m.user_id = $1 AND m.role = 'main'
               AND m.created_at <= s.taken_at AND (m.retired_at IS NULL OR m.retired_at > s.taken_at))
         ORDER BY s.taken_at",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}

/// The home's latest power, with the time of the oldest reading if there are several meters.
pub async fn last_power(db: &PgPool, user: Uuid) -> anyhow::Result<Option<(DateTime<Utc>, f64)>> {
    let (at, power): (Option<DateTime<Utc>>, Option<f64>) = sqlx::query_as(
        "SELECT min(s.taken_at), sum(s.power_w) FROM devices d CROSS JOIN LATERAL (
             SELECT taken_at, power_w FROM energy_samples WHERE device_id = d.id
             ORDER BY taken_at DESC LIMIT 1) s
         WHERE d.user_id = $1 AND d.role = 'main' AND d.retired_at IS NULL",
    )
    .bind(user)
    .fetch_one(db)
    .await?;
    Ok(at.zip(power))
}
