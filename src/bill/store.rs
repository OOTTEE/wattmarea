//! The contract, usage and prices that a bill needs, from the database.

use chrono::{DateTime, Days, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    Contract, PriceRow, Reference, Simulation, Taxes, USUAL_DAYS, UsageRow, charges, prices_from, simulation,
};
use crate::{
    account::zone_of,
    energy::first_hour,
    prices::{Zone, day_bounds},
    tariff,
};

impl Contract {
    pub async fn load(db: &PgPool, user: Uuid) -> anyhow::Result<Self> {
        let terms = sqlx::query_as("SELECT * FROM bill_terms WHERE user_id = $1 ORDER BY valid_from")
            .bind(user)
            .fetch_all(db)
            .await?;
        let taxes: Vec<(NaiveDate, Decimal, Decimal)> = sqlx::query_as(
            "SELECT valid_from, electricity_tax_pct, vat_pct FROM tax_rates WHERE user_id = $1 ORDER BY valid_from",
        )
        .bind(user)
        .fetch_all(db)
        .await?;
        let current: (Decimal, Decimal, String) =
            sqlx::query_as("SELECT electricity_tax_pct, vat_pct, zone FROM users WHERE id = $1")
                .bind(user)
                .fetch_one(db)
                .await?;
        let cuts = sqlx::query_scalar("SELECT day FROM bill_cuts WHERE user_id = $1 ORDER BY day")
            .bind(user)
            .fetch_all(db)
            .await?;
        let references: Vec<Reference> = sqlx::query_as(
            "SELECT valid_from, peak_kw_year, valley_kw_year, margin_kw_year, social_day, meter_day
             FROM regulated_prices
             WHERE country = (SELECT split_part(zone, '-', 1) FROM users WHERE id = $1) ORDER BY valid_from",
        )
        .bind(user)
        .fetch_all(db)
        .await?;
        anyhow::ensure!(!references.is_empty(), "there are no regulated prices for the account's country");
        let zone = zone_of(&current.2);
        let tariffs = tariff::list(db, user).await?.into_iter().rev();
        let of = |electricity_pct, vat_pct| Taxes { electricity_pct, vat_pct };
        Ok(Self {
            terms,
            taxes: taxes.into_iter().map(|(d, e, v)| (d, of(e, v))).collect(),
            current: of(current.0, current.1),
            cuts,
            references,
            tariffs: tariffs.map(|t| (zone.today(t.starts_at), t)).collect(),
            instead: None,
        })
    }
}

/// Simulates the bill that contains `day`. `None` if the contract data is missing.
pub async fn simulate(
    db: &PgPool,
    user: Uuid,
    zone: &Zone,
    c: &Contract,
    day: NaiveDate,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<Simulation>> {
    let (from, to) = c.period(day);
    let (start, end) = (day_bounds(from, zone.tz).0, day_bounds(to, zone.tz).1);
    // Without a tariff to compare, the kind is null and each hour has the account's price.
    let (kind, [price, peak, flat, valley]) =
        c.instead.as_ref().map_or((None, [None; 4]), |t| (Some(t.kind), charges(Some(t)).1));
    let usage: Vec<UsageRow> = sqlx::query_as(
        "SELECT e.hour, e.wh, e.estimated, p.price, p.toll FROM energy_hourly e
         CROSS JOIN LATERAL (
             SELECT * FROM hour_price(e.user_id, e.zone, e.hour) WHERE $4::text IS NULL
             UNION ALL
             SELECT * FROM tariff_hour_price(ROW($1, $2, $4, $5, $6, $7, $8)::tariffs, e.zone, e.hour)
             WHERE $4 IS NOT NULL
         ) p
         WHERE e.user_id = $1 AND e.hour >= $2 AND e.hour < $3",
    )
    .bind(user)
    .bind(start - Days::new(USUAL_DAYS))
    .bind(end)
    .bind(kind)
    .bind(price)
    .bind(peak)
    .bind(flat)
    .bind(valley)
    .fetch_all(db)
    .await?;
    let prices: Vec<PriceRow> = sqlx::query_as(
        "SELECT h.hour, p.price, p.toll, m.price
         FROM generate_series($3::timestamptz, $4::timestamptz - interval '1 hour', interval '1 hour') h(hour)
         CROSS JOIN LATERAL (
             SELECT * FROM hour_price($1, $2, h.hour) WHERE $5::text IS NULL
             UNION ALL
             SELECT * FROM tariff_hour_price(ROW($1, $3, $5, $6, $7, $8, $9)::tariffs, $2, h.hour)
             WHERE $5 IS NOT NULL
         ) p
         CROSS JOIN LATERAL tariff_hour_price(NULL, $2, h.hour) m",
    )
    .bind(user)
    .bind(zone.id)
    .bind(day_bounds(prices_from(from), zone.tz).0)
    .bind(end)
    .bind(kind)
    .bind(price)
    .bind(peak)
    .bind(flat)
    .bind(valley)
    .fetch_all(db)
    .await?;
    let first = first_hour(db, user).await?;
    Ok(simulation(c, zone, day, now, usage, prices, first))
}
