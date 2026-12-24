//! Reparto del consumo por horas y cálculo del coste.

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{prices::tax_factor, shelly::Reading};

/// Si pasa más tiempo entre lecturas, el reparto por horas es una estimación.
const MAX_GAP: TimeDelta = TimeDelta::minutes(15);

#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    pub hour: DateTime<Utc>,
    pub wh: f64,
    pub estimated: bool,
}

/// Reparte la diferencia del contador según el tiempo que cae en cada hora.
/// Si el contador baja (reinicio), no se cuenta nada y la lectura es la nueva base.
pub fn allocate(prev: (DateTime<Utc>, f64), now: (DateTime<Utc>, f64)) -> Vec<Share> {
    let (t0, wh0) = prev;
    let (t1, wh1) = now;
    let delta = wh1 - wh0;
    let span = (t1 - t0).as_seconds_f64();
    if delta <= 0.0 || span <= 0.0 {
        return Vec::new();
    }
    let estimated = t1 - t0 > MAX_GAP;
    let mut out = Vec::new();
    let mut start = t0;
    while start < t1 {
        let hour = start.duration_trunc(TimeDelta::hours(1)).expect("hora en rango");
        let end = (hour + TimeDelta::hours(1)).min(t1);
        out.push(Share { hour, wh: delta * (end - start).as_seconds_f64() / span, estimated });
        start = end;
    }
    out
}

/// Guarda una lectura y suma su consumo a las horas correspondientes.
pub async fn record(
    db: &PgPool,
    user: Uuid,
    device: Uuid,
    at: DateTime<Utc>,
    reading: &Reading,
) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    // Bloquea la fila: dos lecturas a la vez no pueden contar el mismo consumo.
    let row: Option<(String, Decimal, Decimal)> = sqlx::query_as(
        "SELECT u.zone, u.electricity_tax_pct, u.vat_pct
         FROM devices d JOIN users u ON u.id = d.user_id
         WHERE d.id = $1 AND d.user_id = $2 FOR UPDATE OF d",
    )
    .bind(device)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((zone, etax, vat)) = row else {
        return Ok(()); // El usuario ha cambiado de medidor entretanto.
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
    for s in prev.map(|p| allocate(p, (at, reading.total_wh))).unwrap_or_default() {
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

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HourCost {
    pub hour: DateTime<Utc>,
    pub wh: f64,
    pub estimated: bool,
    /// `None` si no hay precio para esa hora.
    pub cost: Option<Decimal>,
    /// El mismo coste sin impuestos.
    pub cost_base: Option<Decimal>,
}

pub async fn hours(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<HourCost>> {
    Ok(sqlx::query_as(
        "SELECT e.hour, e.wh, e.estimated,
                round(e.wh::numeric / 1000000 * p.price * e.tax_factor, 6) AS cost,
                round(e.wh::numeric / 1000000 * p.price, 6) AS cost_base
         FROM energy_hourly e
         LEFT JOIN LATERAL (
             SELECT avg(price_mwh) AS price FROM prices
             WHERE zone = e.zone AND starts_at >= e.hour AND starts_at < e.hour + interval '1 hour'
         ) p ON true
         WHERE e.user_id = $1 AND e.hour >= $2 AND e.hour < $3 ORDER BY e.hour",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}

#[derive(Default, Serialize)]
pub struct Total {
    pub kwh: f64,
    pub cost: Decimal,
    pub cost_base: Decimal,
    pub estimated: bool,
    /// Consumo sin precio conocido: no está incluido en `cost`.
    pub kwh_without_price: f64,
}

impl Total {
    pub fn of(hours: &[HourCost]) -> Self {
        let mut t = Self::default();
        hours.iter().for_each(|h| t.add(h));
        t
    }

    pub fn add(&mut self, h: &HourCost) {
        self.kwh += h.wh / 1000.0;
        self.estimated |= h.estimated;
        self.cost_base += h.cost_base.unwrap_or_default();
        match h.cost {
            Some(c) => self.cost += c,
            None => self.kwh_without_price += h.wh / 1000.0,
        }
    }
}

/// Última potencia leída.
pub async fn last_power(db: &PgPool, user: Uuid) -> anyhow::Result<Option<(DateTime<Utc>, f64)>> {
    Ok(sqlx::query_as(
        "SELECT s.taken_at, s.power_w FROM energy_samples s JOIN devices d ON d.id = s.device_id
         WHERE d.user_id = $1 ORDER BY s.taken_at DESC LIMIT 1",
    )
    .bind(user)
    .fetch_optional(db)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, h, m, 0).unwrap()
    }

    #[test]
    fn splits_across_the_hour() {
        let s = allocate((t(9, 58), 100.0), (t(10, 3), 200.0));
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].hour, s[1].hour), (t(9, 0), t(10, 0)));
        assert!((s[0].wh - 40.0).abs() < 1e-9 && (s[1].wh - 60.0).abs() < 1e-9);
        assert!(!s[0].estimated);
    }

    #[test]
    fn long_gap_is_estimated_and_keeps_the_total() {
        let s = allocate((t(8, 30), 0.0), (t(12, 30), 4000.0));
        assert_eq!(s.len(), 5);
        assert!(s.iter().all(|x| x.estimated));
        assert!((s.iter().map(|x| x.wh).sum::<f64>() - 4000.0).abs() < 1e-6);
    }

    #[test]
    fn counter_reset_counts_nothing() {
        assert!(allocate((t(9, 0), 5000.0), (t(9, 5), 3.0)).is_empty());
        assert!(allocate((t(9, 5), 1.0), (t(9, 5), 3.0)).is_empty());
    }
}
