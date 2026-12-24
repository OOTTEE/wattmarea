pub mod pvpc;

use anyhow::Context;
use async_trait::async_trait;
use chrono::{DateTime, Days, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;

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
    pub currency: String,
    pub source: String,
}

/// Fuente de precios de un país. Para añadir otro: implementar esto y ampliar `ZONES`.
#[async_trait]
pub trait PriceProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// `None` si el día todavía no está publicado.
    async fn fetch_day(&self, date: NaiveDate) -> anyhow::Result<Option<Vec<PricePoint>>>;
}

/// Inicio y fin en UTC de un día local (23, 24 o 25 horas).
pub fn day_bounds(date: NaiveDate, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let start = |d: NaiveDate| {
        tz.from_local_datetime(&d.and_time(NaiveTime::MIN))
            .earliest()
            .expect("la medianoche existe en las zonas admitidas")
            .to_utc()
    };
    (start(date), start(date + Days::new(1)))
}

/// Factor de impuestos: el IVA se aplica también sobre el impuesto eléctrico.
pub fn tax_factor(electricity_tax_pct: Decimal, vat_pct: Decimal) -> Decimal {
    let f = |pct: Decimal| Decimal::ONE + pct / Decimal::ONE_HUNDRED;
    (f(electricity_tax_pct) * f(vat_pct)).round_dp(8)
}

/// €/MWh sin impuestos → €/kWh final.
pub fn final_kwh(price_mwh: Decimal, factor: Decimal) -> Decimal {
    (price_mwh / Decimal::ONE_THOUSAND * factor).round_dp(5)
}

pub struct PriceService {
    db: PgPool,
    /// En orden de preferencia.
    providers: Vec<Box<dyn PriceProvider>>,
}

impl PriceService {
    pub fn new(db: PgPool, providers: Vec<Box<dyn PriceProvider>>) -> Self {
        Self { db, providers }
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

    /// Descarga el día si falta en alguna zona. Devuelve si ha quedado completo.
    pub async fn ensure_day(&self, date: NaiveDate) -> anyhow::Result<bool> {
        for provider in &self.providers {
            if self.all_complete(date).await? {
                return Ok(true);
            }
            match provider.fetch_day(date).await {
                Ok(Some(points)) => {
                    self.store(&points).await?;
                    tracing::info!(%date, source = provider.name(), n = points.len(), "precios guardados");
                }
                Ok(None) => tracing::debug!(%date, source = provider.name(), "sin publicar"),
                Err(e) => {
                    tracing::warn!(%date, source = provider.name(), error = format!("{e:#}"), "fallo de precios")
                }
            }
        }
        self.all_complete(date).await
    }

    async fn all_complete(&self, date: NaiveDate) -> anyhow::Result<bool> {
        for zone in ZONES {
            if !self.is_complete(zone, date).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub async fn store(&self, points: &[PricePoint]) -> anyhow::Result<()> {
        let mut tx = self.db.begin().await?;
        for p in points {
            sqlx::query(
                "INSERT INTO prices (zone, starts_at, duration_secs, price_mwh, currency, source)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (zone, starts_at) DO UPDATE SET duration_secs = excluded.duration_secs,
                   price_mwh = excluded.price_mwh, currency = excluded.currency, source = excluded.source",
            )
            .bind(&p.zone)
            .bind(p.starts_at)
            .bind(p.duration_secs)
            .bind(p.price_mwh)
            .bind(&p.currency)
            .bind(&p.source)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

/// Convierte los valores de un día, en orden, en tramos de una hora o de 15 minutos.
fn slots(
    date: NaiveDate,
    zone: &'static str,
    source: &str,
    values: &[Decimal],
) -> anyhow::Result<Vec<PricePoint>> {
    let zone = Zone::find(zone).context("zona desconocida")?;
    let (from, to) = day_bounds(date, zone.tz);
    let total = (to - from).num_seconds();
    let n = values.len() as i64;
    let secs = if n * 3600 == total {
        3600
    } else if n * 900 == total {
        900
    } else {
        anyhow::bail!("{n} valores no cubren el día {date}");
    };
    Ok(values
        .iter()
        .enumerate()
        .map(|(i, v)| PricePoint {
            zone: zone.id.into(),
            starts_at: from + TimeDelta::seconds(i as i64 * secs),
            duration_secs: secs as i32,
            price_mwh: *v,
            currency: "EUR".into(),
            source: source.into(),
        })
        .collect())
}
