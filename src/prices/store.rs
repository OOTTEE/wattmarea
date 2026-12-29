//! Market prices in the database, and downloading the missing ones.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;

use super::{PricePoint, PriceProvider, ZONES, Zone, day_bounds, pvpc};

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
