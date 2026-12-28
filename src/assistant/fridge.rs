//! Estima el consumo de la nevera por su ritmo de madrugada, cuando casi nada lo tapa.
//!
//! Gasta demasiado poco para el detector general: lo que la distingue es que su motor arranca y para
//! toda la noche con una potencia y unos tiempos parecidos.

use std::collections::BTreeMap;

use chrono::{DateTime, Days, NaiveDate, TimeDelta, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    detect::Sample,
    known::{self, Hours},
    signals,
};
use crate::{
    AppState,
    prices::{Zone, day_bounds},
    standby::median,
};

pub const KIND: &str = "fridge";

/// Horas que se miran, desde la medianoche.
const NIGHT: TimeDelta = TimeDelta::hours(8);
/// Margen para que el detector general cierre antes los usos de la noche.
const SETTLE: TimeDelta = TimeDelta::minutes(30);
/// Noches que se pueden recuperar: las lecturas rápidas se borran a los 14 días.
const KEPT: u64 = 13;
/// Lecturas a cada lado de un salto: 90 segundos. Descarta el pico de arranque del motor.
const SIDE: usize = 9;
/// Con huecos mayores entre esas lecturas, el salto no es fiable.
const MAX_SPREAD: TimeDelta = TimeDelta::minutes(4);
/// Salto que puede ser el motor de una nevera.
const MIN_JUMP: f64 = 20.0;
const MAX_JUMP: f64 = 200.0;
/// Minutos en marcha y parado de un ciclo.
const ON: (f64, f64) = (5.0, 120.0);
const OFF: (f64, f64) = (5.0, 90.0);
/// Cuánto puede alejarse un ciclo de lo normal esa noche, en proporción.
const SAME_WATTS: f64 = 1.6;
const SAME_TIME: f64 = 2.0;
/// Ciclos parecidos para darla por reconocida.
const MIN_CYCLES: usize = 3;
/// Un día sin dato usa la mediana de los últimos conocidos, si no son muy antiguos.
const TYPICAL_DAYS: usize = 7;
const RECENT: u64 = 14;

#[derive(Debug, Clone, Copy)]
struct Cycle {
    on: f64,
    off: f64,
    watts: f64,
}

/// Saltos de potencia que se mantienen, grandes y pequeños. De varios seguidos en el mismo sentido
/// queda el mayor.
fn steps(samples: &[Sample]) -> Vec<(DateTime<Utc>, f64)> {
    let mut out: Vec<(DateTime<Utc>, f64)> = Vec::new();
    let mut last = None;
    for w in samples.windows(2 * SIDE) {
        if w[2 * SIDE - 1].at - w[0].at > MAX_SPREAD {
            continue;
        }
        let (before, after) = w.split_at(SIDE);
        let level = |s: &[Sample]| median(s.iter().map(|x| x.watts)).unwrap_or_default();
        let jump = level(after) - level(before);
        if jump.abs() < MIN_JUMP {
            continue;
        }
        let at = after[0].at;
        let same = last.is_some_and(|l| at - l < TimeDelta::minutes(1));
        last = Some(at);
        match out.last_mut() {
            Some(s) if same && (s.1 > 0.0) == (jump > 0.0) => {
                if jump.abs() > s.1.abs() {
                    *s = (at, jump);
                }
            }
            _ => out.push((at, jump)),
        }
    }
    out
}

/// Ciclos completos: arranque, parada y arranque siguiente, sin ningún otro salto en medio.
fn cycles(samples: &[Sample], busy: &[(DateTime<Utc>, DateTime<Utc>)]) -> Vec<Cycle> {
    let level = |from: DateTime<Utc>, to: DateTime<Utc>| {
        let edge = TimeDelta::seconds(20);
        median(samples.iter().filter(|s| s.at >= from + edge && s.at <= to - edge).map(|s| s.watts))
    };
    // Un hueco puede esconder una parada: ese ciclo no vale.
    let whole = |from, to| {
        let inside: Vec<_> = samples.iter().filter(|s| s.at >= from && s.at <= to).collect();
        inside.windows(2).all(|w| w[1].at - w[0].at <= MAX_SPREAD)
    };
    let within = |x: f64, (min, max): (f64, f64)| (min..=max).contains(&x);
    steps(samples)
        .windows(3)
        .filter_map(|w| {
            let [(start, up), (stop, down), (next, again)] = [w[0], w[1], w[2]];
            let motor = up > 0.0 && down < 0.0 && again > 0.0 && w.iter().all(|s| s.1.abs() <= MAX_JUMP);
            let minutes = |d: TimeDelta| d.as_seconds_f64() / 60.0;
            let (on, off) = (minutes(stop - start), minutes(next - stop));
            if !motor || !within(on, ON) || !within(off, OFF) || !whole(start, next) {
                return None;
            }
            if busy.iter().any(|b| b.0 < next && b.1 > start) {
                return None;
            }
            let watts = level(start, stop)? - level(stop, next)?;
            (watts > 0.0).then_some(Cycle { on, off, watts })
        })
        .collect()
}

/// Potencia media de la nevera en una noche, contando sus paradas. Nada si no se reconoce un ritmo.
fn mean_watts(samples: &[Sample], busy: &[(DateTime<Utc>, DateTime<Utc>)]) -> Option<f64> {
    let all = cycles(samples, busy);
    let typical = |of: fn(&Cycle) -> f64| median(all.iter().map(of));
    let (watts, on, off) = (typical(|c| c.watts)?, typical(|c| c.on)?, typical(|c| c.off)?);
    let near = |x: f64, m: f64, factor: f64| x <= m * factor && x >= m / factor;
    let same: Vec<&Cycle> = all
        .iter()
        .filter(|c| {
            near(c.watts, watts, SAME_WATTS) && near(c.on, on, SAME_TIME) && near(c.off, off, SAME_TIME)
        })
        .collect();
    // Si la mayoría no se parece, no es un motor con termostato: son luces u otros aparatos sueltos.
    if same.len() < MIN_CYCLES || same.len() * 2 <= all.len() {
        return None;
    }
    let energy: f64 = same.iter().map(|c| c.watts * c.on).sum();
    Some(energy / same.iter().map(|c| c.on + c.off).sum::<f64>())
}

/// Mira las madrugadas terminadas que faltan, en las cuentas con el asistente activado.
pub async fn estimate(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let users: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, zone FROM users WHERE assistant_enabled").fetch_all(&s.db).await?;
    for (user, zone) in users {
        let Some(zone) = Zone::find(&zone) else { continue };
        if let Err(e) = estimate_user(&s.db, user, zone, now).await {
            tracing::error!(%user, error = format!("{e:#}"), "no se ha podido estimar la nevera");
        }
    }
    Ok(())
}

async fn estimate_user(db: &PgPool, user: Uuid, zone: &Zone, now: DateTime<Utc>) -> anyhow::Result<()> {
    let today = zone.today(now);
    let first = today - Days::new(KEPT);
    let done: Vec<NaiveDate> =
        sqlx::query_scalar("SELECT day FROM fridge_days WHERE user_id = $1 AND day >= $2")
            .bind(user)
            .bind(first)
            .fetch_all(db)
            .await?;
    let start = |day| day_bounds(day, zone.tz).0;
    let missing: Vec<NaiveDate> = first
        .iter_days()
        .take_while(|d| *d <= today)
        .filter(|d| !done.contains(d) && start(*d) + NIGHT + SETTLE <= now)
        .collect();
    let Some(oldest) = missing.first() else { return Ok(()) };
    let house = signals(db, user, &[], start(*oldest)).await?.into_iter().find(|s| s.device.is_none());
    let samples = house.map(|s| s.samples).unwrap_or_default();
    let busy: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT started_at, ended_at FROM activations
         WHERE user_id = $1 AND device_id IS NULL AND ended_at > $2",
    )
    .bind(user)
    .bind(start(*oldest))
    .fetch_all(db)
    .await?;
    for day in missing {
        let (from, to) = (start(day), start(day) + NIGHT);
        let a = samples.partition_point(|s| s.at < from);
        let b = samples.partition_point(|s| s.at < to);
        sqlx::query(
            "INSERT INTO fridge_days (user_id, day, watts) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(user)
        .bind(day)
        .bind(mean_watts(&samples[a..b], &busy))
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Potencia de un día: la de su noche o, si no se reconoció, la habitual de los días anteriores.
fn watts_on(nights: &BTreeMap<NaiveDate, f64>, day: NaiveDate) -> Option<f64> {
    nights.get(&day).copied().or_else(|| {
        let recent = nights.range(day - Days::new(RECENT)..day).rev().take(TYPICAL_DAYS);
        median(recent.map(|(_, w)| *w))
    })
}

/// Consumo estimado en cada una de las horas `measured`, que son las que tienen consumo de la casa.
/// Una pinza que ya mide la nevera la sustituye.
pub async fn hours(
    db: &PgPool,
    user: Uuid,
    measured: impl Iterator<Item = DateTime<Utc>>,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
) -> anyhow::Result<Hours> {
    let zone: Option<String> =
        sqlx::query_scalar("SELECT zone FROM users WHERE id = $1 AND assistant_enabled")
            .bind(user)
            .fetch_optional(db)
            .await?;
    let Some(zone) = zone.and_then(|z| Zone::find(&z)) else { return Ok(Hours::new()) };
    let nights: BTreeMap<NaiveDate, f64> = sqlx::query_as::<_, (NaiveDate, f64)>(
        "SELECT day, watts FROM fridge_days
         WHERE user_id = $1 AND watts IS NOT NULL AND day >= $2 AND day <= $3",
    )
    .bind(user)
    .bind(zone.today(from) - Days::new(RECENT))
    .bind(zone.today(to))
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    if nights.is_empty() {
        return Ok(Hours::new());
    }
    // Los medidores antiguos tienen fecha de alta infinita, que no cabe en DateTime.
    let meters: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT greatest(created_at, $3), least(coalesce(retired_at, $4), $4) FROM devices
         WHERE user_id = $1 AND role = 'sub' AND $2 = ANY(appliances)
           AND created_at < $4 AND (retired_at IS NULL OR retired_at > $3)",
    )
    .bind(user)
    .bind(KIND)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?;
    let now = Utc::now();
    Ok(measured
        .filter(|h| !meters.iter().any(|m| known::hour(m.0) <= *h && *h < m.1))
        .filter_map(|h| {
            let watts = watts_on(&nights, zone.today(h))?;
            // La hora en curso solo cuenta hasta ahora.
            let part = (now - h).as_seconds_f64() / 3600.0;
            Some((h, watts * part.clamp(0.0, 1.0)))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::detect::tests::t;
    use super::*;

    /// Una lectura cada 10 s; cada (minutos, vatios) va detrás del anterior.
    fn signal(levels: &[(i64, f64)]) -> Vec<Sample> {
        let mut out = Vec::new();
        for (minutes, watts) in levels {
            for _ in 0..minutes * 6 {
                out.push(Sample { at: t(out.len() as i64 * 10), watts: *watts });
            }
        }
        out
    }
    /// `n` ciclos de 30 minutos en marcha y 15 parado, con 60 W sobre 100 W.
    fn fridge(n: usize) -> Vec<(i64, f64)> {
        [vec![(15, 100.0)], [(30, 160.0), (15, 100.0)].repeat(n)].concat()
    }

    #[test]
    fn the_rhythm_gives_the_mean_power() {
        let w = mean_watts(&signal(&[fridge(4), vec![(30, 160.0)]].concat()), &[]).unwrap();
        assert!((w - 40.0).abs() < 0.5, "60 W dos tercios del tiempo: {w}");
        assert_eq!(mean_watts(&signal(&fridge(3)), &[]), None, "solo dos ciclos tienen su final");
        assert_eq!(mean_watts(&signal(&[(480, 100.0)]), &[]), None, "un compresor continuo no se ve");
        assert_eq!(mean_watts(&[], &[]), None);
    }

    #[test]
    fn loose_loads_are_not_a_fridge() {
        // Luces y otros aparatos: ni la potencia ni los tiempos se repiten.
        let lights = [
            (20, 100.0),
            (8, 130.0),
            (60, 100.0),
            (90, 200.0),
            (12, 100.0),
            (30, 280.0),
            (45, 100.0),
            (10, 125.0),
            (15, 100.0),
            (20, 260.0),
            (30, 100.0),
        ];
        assert_eq!(mean_watts(&signal(&lights), &[]), None);
        // Más potencia de la que gasta una nevera.
        let heater = [vec![(10, 100.0)], [(20, 600.0), (10, 100.0)].repeat(8)].concat();
        assert_eq!(mean_watts(&signal(&heater), &[]), None);
    }

    #[test]
    fn other_appliances_and_gaps_hide_a_cycle() {
        let s = signal(&fridge(4));
        assert!(mean_watts(&s, &[]).is_some());
        assert_eq!(mean_watts(&s, &[(t(3600), t(3900))]), None, "un uso a la vez");
        let gap: Vec<Sample> = s.into_iter().filter(|x| x.at < t(4200) || x.at > t(4800)).collect();
        assert_eq!(mean_watts(&gap, &[]), None, "faltan 10 minutos de lecturas");
    }

    #[test]
    fn a_day_without_night_uses_the_recent_median() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let nights = BTreeMap::from([(day(3), 25.0), (day(4), 40.0), (day(5), 30.0)]);
        assert_eq!(watts_on(&nights, day(4)), Some(40.0));
        assert_eq!(watts_on(&nights, day(6)), Some(30.0));
        assert_eq!(watts_on(&nights, day(2)), None, "no se inventa antes del primero");
        assert_eq!(watts_on(&nights, day(20)), None, "demasiado antiguo");
    }
}
