pub mod pvpc;

use anyhow::Context;
use async_trait::async_trait;
use chrono::{DateTime, Days, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

pub const ZONES: &[Zone] = &[
    Zone { id: "ES-PCB", name: "España: Península y Baleares", tz: Tz::Europe__Madrid },
    Zone { id: "ES-CYM", name: "España: Ceuta y Melilla", tz: Tz::Europe__Madrid },
];

#[derive(Debug, Clone, Copy)]
pub struct Zone {
    pub id: &'static str,
    pub name: &'static str,
    pub tz: Tz,
}

impl Zone {
    pub fn find(id: &str) -> Option<&'static Zone> {
        ZONES.iter().find(|z| z.id == id)
    }

    pub fn today(&self, now: DateTime<Utc>) -> NaiveDate {
        now.with_timezone(&self.tz).date_naive()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, sqlx::FromRow)]
pub struct PricePoint {
    pub zone: String,
    pub starts_at: DateTime<Utc>,
    pub duration_secs: i32,
    pub price_mwh: Decimal,
    /// Tolls and charges included in `price_mwh`. `None` if the source doesn't split them out.
    pub toll_mwh: Option<Decimal>,
    pub currency: String,
    pub source: String,
}

impl PricePoint {
    pub fn ends_at(&self) -> DateTime<Utc> {
        self.starts_at + TimeDelta::seconds(self.duration_secs.into())
    }
}

/// A country's price source. To add another: implement this and extend `ZONES`.
#[async_trait]
pub trait PriceProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// Says which part of each price are tolls and charges.
    fn splits_tolls(&self) -> bool {
        true
    }
    /// `None` if the day isn't published yet.
    async fn fetch_day(&self, date: NaiveDate) -> anyhow::Result<Option<Vec<PricePoint>>>;
}

/// Start and end in UTC of a local day (23, 24 or 25 hours).
pub fn day_bounds(date: NaiveDate, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let start = |d: NaiveDate| {
        tz.from_local_datetime(&d.and_time(NaiveTime::MIN))
            .earliest()
            .expect("midnight exists in the supported zones")
            .to_utc()
    };
    (start(date), start(date + Days::new(1)))
}

/// Tax factor: VAT also applies to the electricity tax.
pub fn tax_factor(electricity_tax_pct: Decimal, vat_pct: Decimal) -> Decimal {
    let f = |pct: Decimal| Decimal::ONE + pct / Decimal::ONE_HUNDRED;
    (f(electricity_tax_pct) * f(vat_pct)).round_dp(8)
}

/// €/MWh before taxes → final €/kWh.
pub fn final_kwh(price_mwh: Decimal, factor: Decimal) -> Decimal {
    (price_mwh / Decimal::ONE_THOUSAND * factor).round_dp(5)
}

/// Band of a price within its day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Band {
    Low,
    Mid,
    High,
}

impl Band {
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "barata",
            Self::Mid => "media",
            Self::High => "cara",
        }
    }
}

/// Splits the distance between the minimum and the maximum into three equal parts.
/// Taxes are proportional, so they don't change the band.
pub fn bands(prices: &[PricePoint]) -> Vec<Band> {
    bands_of(&prices.iter().map(|p| p.price_mwh).collect::<Vec<_>>())
}

pub fn bands_of(prices: &[Decimal]) -> Vec<Band> {
    let values = || prices.iter().copied();
    let (Some(min), Some(max)) = (values().min(), values().max()) else { return Vec::new() };
    let third = (max - min) / Decimal::from(3);
    values()
        .map(|v| {
            if min == max {
                Band::Mid
            } else if v < min + third {
                Band::Low
            } else if v < max - third {
                Band::Mid
            } else {
                Band::High
            }
        })
        .collect()
}

/// First day of the PVPC in its current format. Before that there was another tariff.
pub const FIRST_DAY: NaiveDate = NaiveDate::from_ymd_opt(2021, 6, 1).unwrap();
/// Days downloaded at the same time.
const PARALLEL_DAYS: usize = 4;

pub struct PriceService {
    /// One download of past days at a time: whoever waits finds the work done.
    past: tokio::sync::Mutex<()>,
    db: PgPool,
    /// In order of preference.
    providers: Vec<Box<dyn PriceProvider>>,
}

impl PriceService {
    pub fn new(db: PgPool, providers: Vec<Box<dyn PriceProvider>>) -> Self {
        Self { past: Default::default(), db, providers }
    }

    pub fn pvpc(db: PgPool) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("wattmarea")
            .build()?;
        Ok(Self::new(
            db,
            vec![
                Box::new(pvpc::Esios::new(http.clone(), "https://api.esios.ree.es")),
                Box::new(pvpc::ApiDatos::new(http, "https://apidatos.ree.es")),
            ],
        ))
    }

    pub async fn day(&self, zone: &Zone, date: NaiveDate) -> anyhow::Result<Vec<PricePoint>> {
        let (from, to) = day_bounds(date, zone.tz);
        self.between(zone, from, to).await
    }

    pub async fn between(
        &self,
        zone: &Zone,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> anyhow::Result<Vec<PricePoint>> {
        Ok(sqlx::query_as(
            "SELECT * FROM prices WHERE zone = $1 AND starts_at >= $2 AND starts_at < $3 ORDER BY starts_at",
        )
        .bind(zone.id)
        .bind(from)
        .bind(to)
        .fetch_all(&self.db)
        .await?)
    }

    pub async fn at(&self, zone: &str, when: DateTime<Utc>) -> anyhow::Result<Option<PricePoint>> {
        Ok(sqlx::query_as(
            "SELECT * FROM prices WHERE zone = $1 AND starts_at <= $2
               AND starts_at + make_interval(secs => duration_secs) > $2
             ORDER BY starts_at DESC LIMIT 1",
        )
        .bind(zone)
        .bind(when)
        .fetch_optional(&self.db)
        .await?)
    }

    pub async fn is_complete(&self, zone: &Zone, date: NaiveDate) -> anyhow::Result<bool> {
        let (from, to) = day_bounds(date, zone.tz);
        let covered: i64 = self.day(zone, date).await?.iter().map(|p| p.duration_secs as i64).sum();
        Ok(covered == (to - from).num_seconds())
    }

    /// Downloads the day if any zone is missing it. Returns whether it is now complete.
    pub async fn ensure_day(&self, date: NaiveDate) -> anyhow::Result<bool> {
        for provider in &self.providers {
            if self.all_complete(date).await? {
                if !self.lacks_tolls(date).await? {
                    return Ok(true);
                }
                if !provider.splits_tolls() {
                    continue;
                }
            }
            match provider.fetch_day(date).await {
                Ok(Some(points)) => {
                    self.store(&points).await?;
                    tracing::info!(%date, source = provider.name(), n = points.len(), "prices stored");
                }
                Ok(None) => tracing::debug!(%date, source = provider.name(), "not published"),
                Err(e) => {
                    tracing::warn!(%date, source = provider.name(), error = format!("{e:#}"), "price source failed")
                }
            }
        }
        self.all_complete(date).await
    }

    /// Downloads several days. It can be interrupted: what is already stored stays.
    pub async fn ensure_days(&self, dates: &[NaiveDate]) {
        let _turn = self.past.lock().await;
        for chunk in dates.chunks(PARALLEL_DAYS) {
            let mut days = [None; PARALLEL_DAYS];
            for (slot, d) in days.iter_mut().zip(chunk) {
                *slot = Some(*d);
            }
            let get = async |d: Option<NaiveDate>| {
                if let Some(d) = d
                    && let Err(e) = self.ensure_day(d).await
                {
                    tracing::warn!(date = %d, error = format!("{e:#}"), "could not store the prices");
                }
            };
            tokio::join!(get(days[0]), get(days[1]), get(days[2]), get(days[3]));
        }
    }

    async fn all_complete(&self, date: NaiveDate) -> anyhow::Result<bool> {
        for zone in ZONES {
            if !self.is_complete(zone, date).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Stored before that column existed, or from the fallback source while ESIOS was down.
    async fn lacks_tolls(&self, date: NaiveDate) -> anyhow::Result<bool> {
        let (from, to) = day_bounds(date, ZONES[0].tz);
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM prices WHERE starts_at >= $1 AND starts_at < $2
                              AND toll_mwh IS NULL)",
        )
        .bind(from)
        .bind(to)
        .fetch_one(&self.db)
        .await?)
    }

    /// Of these days, the ones to download to have the price with its tolls split out.
    pub async fn incomplete(&self, zone: &Zone, days: &[NaiveDate]) -> anyhow::Result<Vec<NaiveDate>> {
        let mut out = Vec::new();
        for d in days {
            if !self.is_complete(zone, *d).await? || self.lacks_tolls(*d).await? {
                out.push(*d);
            }
        }
        Ok(out)
    }

    pub async fn store(&self, points: &[PricePoint]) -> anyhow::Result<()> {
        let mut tx = self.db.begin().await?;
        for p in points {
            sqlx::query(
                "INSERT INTO prices (zone, starts_at, duration_secs, price_mwh, currency, source, toll_mwh)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (zone, starts_at) DO UPDATE SET duration_secs = excluded.duration_secs,
                   price_mwh = excluded.price_mwh, currency = excluded.currency, source = excluded.source,
                   toll_mwh = coalesce(excluded.toll_mwh, prices.toll_mwh)",
            )
            .bind(&p.zone)
            .bind(p.starts_at)
            .bind(p.duration_secs)
            .bind(p.price_mwh)
            .bind(&p.currency)
            .bind(&p.source)
            .bind(p.toll_mwh)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

/// Turns a day's values, in order, into slots of one hour or 15 minutes.
fn slots(
    date: NaiveDate,
    zone: &'static str,
    source: &str,
    values: &[Decimal],
) -> anyhow::Result<Vec<PricePoint>> {
    let zone = Zone::find(zone).context("unknown zone")?;
    let (from, to) = day_bounds(date, zone.tz);
    let total = (to - from).num_seconds();
    let n = values.len() as i64;
    let secs = if n * 3600 == total {
        3600
    } else if n * 900 == total {
        900
    } else {
        anyhow::bail!("{n} values do not cover the day {date}");
    };
    Ok(values
        .iter()
        .enumerate()
        .map(|(i, v)| PricePoint {
            zone: zone.id.into(),
            starts_at: from + TimeDelta::seconds(i as i64 * secs),
            duration_secs: secs as i32,
            price_mwh: *v,
            toll_mwh: None,
            currency: "EUR".into(),
            source: source.into(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(values: &[i64]) -> Vec<Band> {
        let date = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let mut day = values.to_vec();
        day.resize(24, values[0]);
        let day: Vec<_> = day.into_iter().map(Decimal::from).collect();
        bands(&slots(date, "ES-PCB", "test", &day).unwrap())[..values.len()].to_vec()
    }

    #[test]
    fn bands_split_the_price_range() {
        use Band::*;
        assert_eq!(of(&[0, 9, 10, 19, 20, 30]), [Low, Low, Mid, Mid, High, High]);
        assert_eq!(of(&[-30, -15, 0]), [Low, Mid, High]);
        assert_eq!(of(&[5, 5]), [Mid, Mid]);
        assert!(bands(&[]).is_empty());
    }

    #[test]
    fn bands_of_a_real_day() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/esios-2026-12-24.json");
        let json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let day = pvpc::parse_esios(NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(), &json).unwrap().unwrap();
        let b = bands(&day[..24]);
        let count = |x| b.iter().filter(|y| **y == x).count();
        assert_eq!((count(Band::Low), count(Band::Mid), count(Band::High)), (16, 4, 4));
    }
}
