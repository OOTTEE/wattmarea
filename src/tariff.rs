//! What each account pays for energy. Without a stored tariff, it is the PVPC.
//! The price of an hour is worked out in the database, in `hour_price`.

use chrono::{DateTime, Days, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    account::User,
    prices::{self, Band, PricePoint, PriceService, day_bounds},
};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = TariffKind)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Kind {
    Pvpc,
    /// The same price at any hour.
    Fixed,
    /// Peak, mid-peak and off-peak.
    Periods,
}

/// Prices in €/kWh before taxes. Only the ones its kind uses.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Tariff {
    /// Start of a local day.
    pub starts_at: DateTime<Utc>,
    pub kind: Kind,
    pub price_kwh: Option<Decimal>,
    pub peak_kwh: Option<Decimal>,
    pub flat_kwh: Option<Decimal>,
    pub valley_kwh: Option<Decimal>,
}

impl Tariff {
    pub fn pvpc() -> Self {
        Self {
            starts_at: DateTime::UNIX_EPOCH,
            kind: Kind::Pvpc,
            price_kwh: None,
            peak_kwh: None,
            flat_kwh: None,
            valley_kwh: None,
        }
    }
}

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

/// Whether every price is the same: then there is no better hour to choose.
pub fn is_flat(prices: &[PricePoint]) -> bool {
    prices.windows(2).all(|w| w[0].price_mwh == w[1].price_mwh)
}

/// Band of each price in a day. With a fixed price there are no cheap or expensive hours.
pub fn bands(day: &[PricePoint]) -> Vec<Option<Band>> {
    day.iter().zip(prices::bands(day)).map(|(p, band)| (!is_fixed(p)).then_some(band)).collect()
}

pub fn is_fixed(p: &PricePoint) -> bool {
    p.source == "fixed"
}
