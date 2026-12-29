//! Tariffs in the database, and the price of each hour.

use chrono::{DateTime, Days, NaiveDate, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::{Kind, Tariff};
use crate::{
    account::User,
    prices::{PricePoint, PriceService, day_bounds},
};

/// From newest to oldest. Empty if it has always been the PVPC.
pub async fn list(db: &PgPool, user: Uuid) -> sqlx::Result<Vec<Tariff>> {
    sqlx::query_as(
        "SELECT starts_at, kind, price_kwh, peak_kwh, flat_kwh, valley_kwh FROM tariffs
         WHERE user_id = $1 ORDER BY starts_at DESC",
    )
    .bind(user)
    .fetch_all(db)
    .await
}

/// Stores a tariff from its moment on, and reopens the closed days it changes.
pub async fn store(db: &PgPool, user: &User, t: &Tariff) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM tariffs WHERE user_id = $1 AND starts_at >= $2")
        .bind(user.id)
        .bind(t.starts_at)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO tariffs (user_id, starts_at, kind, price_kwh, peak_kwh, flat_kwh, valley_kwh)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(user.id)
    .bind(t.starts_at)
    .bind(t.kind)
    .bind(t.price_kwh)
    .bind(t.peak_kwh)
    .bind(t.flat_kwh)
    .bind(t.valley_kwh)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM energy_daily WHERE user_id = $1 AND day >= $2")
        .bind(user.id)
        .bind(user.zone().today(t.starts_at))
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// The prices the account pays, in order. Nothing after tomorrow, even if the tariff is known.
pub async fn prices(
    db: &PgPool,
    market: &PriceService,
    user: &User,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> anyhow::Result<Vec<PricePoint>> {
    let zone = user.zone();
    if list(db, user.id).await?.iter().all(|t| t.kind == Kind::Pvpc) {
        return market.between(zone, from, to).await;
    }
    let to = to.min(day_bounds(zone.today(now) + Days::new(1), zone.tz).1);
    Ok(sqlx::query_as(
        "SELECT $2::text AS zone, h.hour AS starts_at, 3600 AS duration_secs, p.price AS price_mwh,
                p.toll AS toll_mwh, 'EUR' AS currency, p.kind AS source
         FROM generate_series($3::timestamptz, $4::timestamptz - interval '1 hour', interval '1 hour') h(hour)
         CROSS JOIN LATERAL hour_price($1, $2, h.hour) p
         WHERE p.price IS NOT NULL ORDER BY h.hour",
    )
    .bind(user.id)
    .bind(zone.id)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}

/// The prices of a local day. An incomplete day is returned as it is.
pub async fn day(
    db: &PgPool,
    market: &PriceService,
    user: &User,
    date: NaiveDate,
    now: DateTime<Utc>,
) -> anyhow::Result<Vec<PricePoint>> {
    let (from, to) = day_bounds(date, user.zone().tz);
    prices(db, market, user, from, to, now).await
}
