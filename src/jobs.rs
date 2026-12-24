//! Tareas periódicas. Cada función hace una pasada y recibe la hora, para poder probarla.

use std::time::Duration;

use chrono::{DateTime, Days, NaiveDate, NaiveTime, TimeDelta, Utc};
use chrono_tz::Tz;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    AppState, bot, energy,
    notify::{self, messages},
    prices::{ZONES, Zone, day_bounds, final_kwh, tax_factor},
    shelly,
};

const SUMMARY_TIME: NaiveTime = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
const SUMMARY_DEADLINE: NaiveTime = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
/// Reintento de un envío fallido. El mínimo que admite Shelly es un minuto.
const TARIFF_RETRY: TimeDelta = TimeDelta::minutes(5);
/// Separación mínima entre envíos, con margen sobre el minuto.
const TARIFF_MIN_GAP: TimeDelta = TimeDelta::seconds(65);

fn every<F, Fut>(name: &'static str, secs: u64, state: AppState, job: F)
where
    F: Fn(AppState) -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send,
{
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if let Err(e) = job(state.clone()).await {
                tracing::error!(job = name, error = format!("{e:#}"), "tarea fallida");
            }
        }
    });
}

pub fn spawn_all(state: &AppState) {
    every("precios", 600, state.clone(), |s| async move { refresh_prices(&s, Utc::now()).await });
    every("avisos", 60, state.clone(), |s| async move { enqueue_daily(&s, Utc::now()).await });
    every("resumen", 60, state.clone(), |s| async move { enqueue_summaries(&s, Utc::now()).await });
    every("envios", 10, state.clone(), |s| async move {
        notify::deliver_due(&s.db, &s.notifiers, Utc::now()).await.map(drop)
    });
    every("tarifa", 10, state.clone(), |s| async move { push_tariffs(&s, Utc::now()).await });
    every("consumo", 300, state.clone(), |s| async move { poll_meters(&s).await });
    every("limpieza", 3600, state.clone(), |s| async move { cleanup(&s).await });

    if state.notifiers.telegram.is_some() {
        let s = state.clone();
        tokio::spawn(async move {
            let tg = s.notifiers.telegram.as_ref().expect("comprobado arriba");
            if let Err(e) = tg.set_commands(bot::COMMANDS).await {
                tracing::warn!(error = format!("{e:#}"), "no se pudo publicar el menú del bot");
            }
            let mut offset = 0;
            loop {
                if let Err(e) = bot::poll(&s, &mut offset).await {
                    tracing::warn!(error = format!("{e:#}"), "Telegram no responde");
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
            }
        });
    }
}

/// Los precios de mañana se publican sobre las 20:15, hora de Madrid.
fn tomorrow_published(now: DateTime<Utc>) -> bool {
    now.with_timezone(&Tz::Europe__Madrid).time() >= NaiveTime::from_hms_opt(20, 15, 0).unwrap()
}

pub async fn refresh_prices(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let today = ZONES[0].today(now);
    s.prices.ensure_day(today).await?;
    if tomorrow_published(now) {
        s.prices.ensure_day(today + Days::new(1)).await?;
    }
    // Días con consumo y sin precio, por ejemplo si el servidor estuvo apagado.
    let missing: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT (e.hour AT TIME ZONE 'Europe/Madrid')::date AS day FROM energy_hourly e
         WHERE e.hour > $1 - interval '62 days' AND e.hour <= $1 AND NOT EXISTS (
             SELECT 1 FROM prices p WHERE p.zone = e.zone AND p.starts_at = e.hour)
         ORDER BY day DESC LIMIT 5",
    )
    .bind(now)
    .fetch_all(&s.db)
    .await?;
    for date in missing {
        s.prices.ensure_day(date).await?;
    }
    Ok(())
}

pub async fn enqueue_daily(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        let date = zone.today(now) + Days::new(1);
        if !s.prices.is_complete(zone, date).await? {
            continue;
        }
        let channels: Vec<(Uuid, Decimal, Decimal)> = sqlx::query_as(
            "SELECT c.id, u.electricity_tax_pct, u.vat_pct
             FROM notification_channels c JOIN users u ON u.id = c.user_id
             WHERE c.enabled AND u.zone = $1 AND NOT EXISTS (
                 SELECT 1 FROM notification_outbox o
                 WHERE o.channel_id = c.id AND o.kind = 'daily' AND o.ref_date = $2)",
        )
        .bind(zone.id)
        .bind(date)
        .fetch_all(&s.db)
        .await?;
        if channels.is_empty() {
            continue;
        }
        let prices = s.prices.day(zone, date).await?;
        for (channel, etax, vat) in channels {
            let msg = messages::day_prices(zone, date, &prices, tax_factor(etax, vat)).await;
            notify::enqueue(&s.db, channel, "daily", date, &msg).await?;
        }
    }
    Ok(())
}

/// A partir de las 8:00, el gasto del día anterior a quien lo tenga activado.
pub async fn enqueue_summaries(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        let time = now.with_timezone(&zone.tz).time();
        if time < SUMMARY_TIME {
            continue;
        }
        let today = zone.today(now);
        let yesterday = today - Days::new(1);
        // Si faltan los precios de ayer se espera a tenerlos, pero no más allá de mediodía.
        if time < SUMMARY_DEADLINE && !s.prices.is_complete(zone, yesterday).await? {
            continue;
        }
        let (from, to) = day_bounds(yesterday, zone.tz);
        // Sin una lectura de hoy, el consumo de ayer puede estar incompleto.
        let channels: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT c.id, u.id FROM notification_channels c JOIN users u ON u.id = c.user_id
             WHERE c.enabled AND u.daily_summary AND u.zone = $1
               AND EXISTS (SELECT 1 FROM devices d JOIN energy_samples e ON e.device_id = d.id
                           WHERE d.user_id = u.id AND e.taken_at >= $3)
               AND NOT EXISTS (SELECT 1 FROM notification_outbox o
                   WHERE o.channel_id = c.id AND o.kind = 'summary' AND o.ref_date = $2)",
        )
        .bind(zone.id)
        .bind(today)
        .bind(to)
        .fetch_all(&s.db)
        .await?;
        for (channel, user) in channels {
            let hours = energy::hours(&s.db, user, from, to).await?;
            if let Some(msg) = messages::summary(zone, yesterday, &hours) {
                notify::enqueue(&s.db, channel, "summary", today, &msg).await?;
            }
        }
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct TariffAccount {
    user_id: Uuid,
    tariff_url_enc: Vec<u8>,
    zone: String,
    electricity_tax_pct: Decimal,
    vat_pct: Decimal,
}

/// Envía el precio a Shelly una vez por tramo, nunca más de una vez por minuto.
pub async fn push_tariffs(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        let Some(price) = s.prices.at(zone.id, now).await? else {
            sqlx::query(
                "UPDATE shelly_accounts a SET last_tariff_error = 'No hay precio para la hora actual'
                 FROM users u WHERE u.id = a.user_id AND u.zone = $1 AND a.tariff_url_enc IS NOT NULL",
            )
            .bind(zone.id)
            .execute(&s.db)
            .await?;
            continue;
        };
        // Anotar el intento antes de enviar garantiza el límite aunque el proceso se reinicie.
        let accounts: Vec<TariffAccount> = sqlx::query_as(
            "UPDATE shelly_accounts a SET last_tariff_attempt_at = $2
             FROM users u
             WHERE u.id = a.user_id AND u.zone = $1 AND a.tariff_url_enc IS NOT NULL
               AND a.last_tariff_slot IS DISTINCT FROM $3
               AND (a.last_tariff_attempt_at IS NULL OR a.last_tariff_attempt_at <=
                    CASE WHEN a.last_tariff_error IS NULL OR a.last_tariff_attempt_at < $3
                         THEN $4 ELSE $5 END)
             RETURNING a.user_id, a.tariff_url_enc, u.zone, u.electricity_tax_pct, u.vat_pct",
        )
        .bind(zone.id)
        .bind(now)
        .bind(price.starts_at)
        .bind(now - TARIFF_MIN_GAP)
        .bind(now - TARIFF_RETRY)
        .fetch_all(&s.db)
        .await?;
        for a in accounts {
            let kwh = final_kwh(price.price_mwh, tax_factor(a.electricity_tax_pct, a.vat_pct));
            let result = async {
                let url = s.cipher.decrypt(a.user_id, "tariff_url", &a.tariff_url_enc)?;
                s.shelly.push_price(&shelly::parse_tariff_url(&url)?, kwh).await
            }
            .await;
            // Se compara la configuración: si cambió durante el envío, el siguiente ciclo repite.
            match result {
                Ok(()) => {
                    sqlx::query(
                        "UPDATE shelly_accounts a
                         SET last_tariff_slot = $2, last_tariff_price = $3, last_tariff_error = NULL
                         FROM users u
                         WHERE a.user_id = $1 AND u.id = a.user_id AND a.tariff_url_enc = $4
                           AND u.zone = $5 AND u.electricity_tax_pct = $6 AND u.vat_pct = $7",
                    )
                    .bind(a.user_id)
                    .bind(price.starts_at)
                    .bind(kwh)
                    .bind(&a.tariff_url_enc)
                    .bind(&a.zone)
                    .bind(a.electricity_tax_pct)
                    .bind(a.vat_pct)
                    .execute(&s.db)
                    .await?;
                }
                Err(e) => {
                    tracing::warn!(user = %a.user_id, error = format!("{e:#}"), "tarifa no enviada");
                    sqlx::query("UPDATE shelly_accounts SET last_tariff_error = $2 WHERE user_id = $1")
                        .bind(a.user_id)
                        .bind(format!("{e:#}"))
                        .execute(&s.db)
                        .await?;
                }
            }
        }
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Meter {
    id: Uuid,
    user_id: Uuid,
    shelly_id: String,
    channel: i16,
    server: String,
    auth_key_enc: Vec<u8>,
}

pub async fn poll_meters(s: &AppState) -> anyhow::Result<()> {
    let meters: Vec<Meter> = sqlx::query_as(
        "SELECT d.id, d.user_id, d.shelly_id, d.channel, a.server, a.auth_key_enc
         FROM devices d JOIN shelly_accounts a ON a.user_id = d.user_id
         WHERE a.server IS NOT NULL AND a.auth_key_enc IS NOT NULL",
    )
    .fetch_all(&s.db)
    .await?;
    for m in meters {
        let result = async {
            let key = s.cipher.decrypt(m.user_id, "auth_key", &m.auth_key_enc)?;
            let readings = s.shelly.read(&m.server, &key, &m.shelly_id).await?;
            let reading = readings
                .iter()
                .find(|r| r.channel == m.channel)
                .ok_or_else(|| anyhow::anyhow!("El canal {} no existe", m.channel))?;
            energy::record(&s.db, m.user_id, m.id, Utc::now(), reading).await
        }
        .await;
        let error = result.err().map(|e| format!("{e:#}"));
        if let Some(e) = &error {
            tracing::warn!(user = %m.user_id, error = e, "medidor no leído");
        }
        sqlx::query(
            "UPDATE shelly_accounts SET last_poll_error = $2,
               last_poll_at = CASE WHEN $2 IS NULL THEN now() ELSE last_poll_at END WHERE user_id = $1",
        )
        .bind(m.user_id)
        .bind(error)
        .execute(&s.db)
        .await?;
    }
    Ok(())
}

pub async fn cleanup(s: &AppState) -> anyhow::Result<()> {
    for sql in [
        "DELETE FROM sessions WHERE expires_at < now()",
        "DELETE FROM email_tokens WHERE expires_at < now()",
        "DELETE FROM telegram_link_codes WHERE expires_at < now()",
        "DELETE FROM notification_outbox WHERE ref_date < now() - interval '90 days'",
        // Conserva la última lectura de cada medidor: es la base de la siguiente.
        "DELETE FROM energy_samples s WHERE taken_at < now() - interval '30 days'
           AND EXISTS (SELECT 1 FROM energy_samples n WHERE n.device_id = s.device_id AND n.taken_at > s.taken_at)",
    ] {
        sqlx::query(sql).execute(&s.db).await?;
    }
    Ok(())
}

/// Obliga a reenviar el precio cuando cambia algo que lo afecta.
pub async fn invalidate_tariff(db: &sqlx::PgPool, user: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE shelly_accounts SET last_tariff_slot = NULL, last_tariff_error = NULL WHERE user_id = $1",
    )
    .bind(user)
    .execute(db)
    .await?;
    Ok(())
}

pub fn zone_of(id: &str) -> &'static Zone {
    Zone::find(id).unwrap_or(&ZONES[0])
}
