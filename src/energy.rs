//! Reparto del consumo por horas y cálculo del coste.

use std::collections::BTreeMap;

use chrono::{DateTime, DurationRound, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    prices::{Zone, day_bounds, tax_factor},
    shelly::Reading,
};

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
    let shares = prev.map(|p| allocate(p, (at, reading.total_wh))).unwrap_or_default();
    if let Some(z) = Zone::find(&zone).filter(|_| main) {
        // Consumo atrasado en un día ya cerrado: se reabre y se vuelve a calcular.
        let days: Vec<NaiveDate> = shares.iter().map(|s| s.hour.with_timezone(&z.tz).date_naive()).collect();
        sqlx::query("DELETE FROM energy_daily WHERE user_id = $1 AND day = ANY($2)")
            .bind(user)
            .bind(days)
            .execute(&mut *tx)
            .await?;
    }
    for s in shares {
        if !main {
            // Ya está dentro del total de la casa: se guarda aparte y no se suma.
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
    fetch_hours(db, user, from, to, None).await
}

/// Una pinza excluida del total, con todas las etapas en que lo ha estado.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Device {
    /// Identificador de Shelly en minúsculas.
    pub shelly_id: String,
    pub channel: i16,
    pub name: String,
    pub appliances: Vec<String>,
    /// Sigue midiendo aparte.
    pub active: bool,
    pub since: Option<DateTime<Utc>>,
    pub power_at: Option<DateTime<Utc>>,
    pub power_w: Option<f64>,
}

pub async fn devices(db: &PgPool, user: Uuid) -> anyhow::Result<Vec<Device>> {
    Ok(sqlx::query_as(
        "SELECT DISTINCT ON (lower(d.shelly_id), d.channel)
                lower(d.shelly_id) AS shelly_id, d.channel, d.name, d.appliances,
                d.retired_at IS NULL AS active,
                nullif(min(d.created_at) OVER (PARTITION BY lower(d.shelly_id), d.channel), '-infinity') AS since,
                s.taken_at AS power_at, s.power_w
         FROM devices d LEFT JOIN LATERAL (
             SELECT taken_at, power_w FROM energy_samples WHERE device_id = d.id AND d.retired_at IS NULL
             ORDER BY taken_at DESC LIMIT 1) s ON true
         WHERE d.user_id = $1 AND d.role = 'sub'
         ORDER BY lower(d.shelly_id), d.channel, d.retired_at DESC NULLS FIRST",
    )
    .bind(user)
    .fetch_all(db)
    .await?)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeviceHour {
    pub shelly_id: String,
    pub channel: i16,
    #[sqlx(flatten)]
    pub hour: HourCost,
}

/// Consumo por hora de las pinzas excluidas, con el precio y los impuestos de esa hora en la casa.
pub async fn device_hours(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<DeviceHour>> {
    Ok(sqlx::query_as(
        "SELECT x.shelly_id, x.channel, x.hour, x.wh, coalesce(e.estimated, false) AS estimated,
                round(x.wh::numeric / 1000000 * p.price * coalesce(e.tax_factor,
                    (1 + u.electricity_tax_pct / 100) * (1 + u.vat_pct / 100)), 6) AS cost,
                round(x.wh::numeric / 1000000 * p.price, 6) AS cost_base
         FROM (
             SELECT lower(d.shelly_id) AS shelly_id, d.channel, h.hour, sum(h.wh) AS wh
             FROM devices d JOIN device_hourly h ON h.device_id = d.id
             WHERE d.user_id = $1 AND h.hour >= $2 AND h.hour < $3
             GROUP BY 1, 2, 3
         ) x
         JOIN users u ON u.id = $1
         LEFT JOIN energy_hourly e ON e.user_id = $1 AND e.hour = x.hour
         LEFT JOIN LATERAL (
             SELECT avg(price_mwh) AS price FROM prices WHERE zone = coalesce(e.zone, u.zone)
               AND starts_at >= x.hour AND starts_at < x.hour + interval '1 hour'
         ) p ON true
         ORDER BY x.hour",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?)
}

/// Con `open_days_in`, omite las horas de los días ya cerrados en `energy_daily`.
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
         LEFT JOIN LATERAL (
             SELECT avg(price_mwh) AS price FROM prices
             WHERE zone = e.zone AND starts_at >= e.hour AND starts_at < e.hour + interval '1 hour'
         ) p ON true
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

#[derive(Debug, Default, Clone, Serialize)]
pub struct Total {
    pub kwh: f64,
    pub cost: Decimal,
    pub cost_base: Decimal,
    /// Potencia, bono social y contador, con impuestos. No está en `cost`; solo en totales de días.
    pub fixed: Decimal,
    pub estimated: bool,
    /// Consumo sin precio conocido: no está incluido en `cost`.
    pub kwh_without_price: f64,
    /// Horas con datos.
    pub hours: i64,
}

impl Total {
    pub fn of(hours: &[HourCost]) -> Self {
        let mut t = Self::default();
        hours.iter().for_each(|h| t.add(h));
        t
    }

    pub fn add(&mut self, h: &HourCost) {
        self.hours += 1;
        self.kwh += h.wh / 1000.0;
        self.estimated |= h.estimated;
        self.cost_base += h.cost_base.unwrap_or_default();
        match h.cost {
            Some(c) => self.cost += c,
            None => self.kwh_without_price += h.wh / 1000.0,
        }
    }
}

impl Total {
    pub fn sum<'a>(items: impl IntoIterator<Item = &'a Total>) -> Self {
        items.into_iter().fold(Self::default(), |a, b| Self {
            kwh: a.kwh + b.kwh,
            cost: a.cost + b.cost,
            cost_base: a.cost_base + b.cost_base,
            fixed: a.fixed + b.fixed,
            estimated: a.estimated || b.estimated,
            kwh_without_price: a.kwh_without_price + b.kwh_without_price,
            hours: a.hours + b.hours,
        })
    }
}

impl Total {
    /// Lo que queda al quitar `part`. Nunca es negativo: las lecturas de dos pinzas no son simultáneas.
    pub fn minus(&self, part: &Total) -> Self {
        let left = |a: Decimal, b: Decimal| (a - b).max(Decimal::ZERO);
        Self {
            kwh: (self.kwh - part.kwh).max(0.0),
            cost: left(self.cost, part.cost),
            cost_base: left(self.cost_base, part.cost_base),
            fixed: Decimal::ZERO,
            kwh_without_price: (self.kwh_without_price - part.kwh_without_price).max(0.0),
            ..self.clone()
        }
    }
}

/// Totales por día: los cerrados salen de `energy_daily`; el resto se calcula por horas.
pub async fn days(
    db: &PgPool,
    user: Uuid,
    zone: &Zone,
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<BTreeMap<NaiveDate, Total>> {
    let start = |d| day_bounds(d, zone.tz).0;
    // Primero las horas: si un día se cierra entre las dos consultas, no se pierde.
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

/// Fija el total de los días terminados que tienen todos sus precios.
/// Espera a una lectura posterior del medidor: antes puede faltar consumo del día.
pub async fn close_days(db: &PgPool, zone: &Zone, now: DateTime<Utc>) -> anyhow::Result<u64> {
    let r = sqlx::query(
        "INSERT INTO energy_daily (user_id, day, kwh, cost, cost_base, hours, estimated)
         SELECT h.user_id, h.day, sum(h.wh) / 1000,
                sum(round(h.wh::numeric / 1000000 * h.price * h.tax_factor, 6)),
                sum(round(h.wh::numeric / 1000000 * h.price, 6)),
                count(*), bool_or(h.estimated)
         FROM (
             SELECT e.*, (e.hour AT TIME ZONE $2)::date AS day,
                    (SELECT avg(p.price_mwh) FROM prices p WHERE p.zone = e.zone
                       AND p.starts_at >= e.hour AND p.starts_at < e.hour + interval '1 hour') AS price
             FROM energy_hourly e JOIN users u ON u.id = e.user_id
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

/// Primera hora con consumo guardado.
pub async fn first_hour(db: &PgPool, user: Uuid) -> anyhow::Result<Option<DateTime<Utc>>> {
    Ok(sqlx::query_scalar("SELECT min(hour) FROM energy_hourly WHERE user_id = $1")
        .bind(user)
        .fetch_one(db)
        .await?)
}

/// Potencia de la casa en cada lectura. Con varios medidores generales se suman las lecturas
/// de la misma pasada; si falta alguno, ese momento se omite para no dibujar una caída falsa.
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

/// Última potencia de la casa, con la hora de la lectura más antigua si hay varios medidores.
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
