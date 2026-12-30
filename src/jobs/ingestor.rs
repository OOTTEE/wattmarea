//! Prices, readings, sending the price to Shelly, closing days and cleanup.

use std::time::Instant;

use chrono::{DateTime, Days, DurationRound, NaiveDate, NaiveTime, TimeDelta, Utc};
use chrono_tz::Tz;
use rust_decimal::Decimal;
use tokio::task::JoinSet;
use uuid::Uuid;

use super::every;
use crate::{
    AppState, energy,
    meters::Reading,
    prices::{ZONES, final_kwh, tax_factor},
    shelly,
    sources::{self, Access, MeterSource},
};

/// Sources read at the same time.
const PARALLEL_SOURCES: usize = 10;
/// Retry of a failed push. The minimum Shelly accepts is one minute.
const TARIFF_RETRY: TimeDelta = TimeDelta::minutes(5);
/// Minimum gap between pushes, with some margin over the minute.
const TARIFF_MIN_GAP: TimeDelta = TimeDelta::seconds(65);

pub(super) fn start(s: &AppState, jobs: &mut JoinSet<()>) {
    every(jobs, "precios", 600, s, |s| async move { refresh_prices(&s, Utc::now()).await });
    every(jobs, "tarifa", 10, s, |s| async move { push_tariffs(&s, Utc::now()).await });
    every(jobs, "consumo", 300, s, |s| async move { poll_meters(&s).await });
    every(jobs, "lectura rápida", 10, s, |s| async move { poll_fine(&s, Utc::now()).await });
    every(jobs, "cierre", 600, s, |s| async move { close_days(&s, Utc::now()).await });
    every(jobs, "limpieza", 3600, s, |s| async move { cleanup(&s).await });
}

/// Tomorrow's prices are published around 20:15, Madrid time.
fn tomorrow_published(now: DateTime<Utc>) -> bool {
    now.with_timezone(&Tz::Europe__Madrid).time() >= NaiveTime::from_hms_opt(20, 15, 0).unwrap()
}

pub async fn refresh_prices(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let today = ZONES[0].today(now);
    s.prices.ensure_day(today).await?;
    if tomorrow_published(now) {
        s.prices.ensure_day(today + Days::new(1)).await?;
    }
    // Days with usage and no price, for example if the server was off. With a tariff by periods the
    // tolls are needed too, as far back as it goes.
    let missing: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT (e.hour AT TIME ZONE 'Europe/Madrid')::date AS day FROM energy_hourly e
         CROSS JOIN LATERAL (SELECT EXISTS (
             SELECT 1 FROM tariffs t WHERE t.user_id = e.user_id AND t.kind = 'periods') AS periods) t
         WHERE (t.periods OR e.hour > $1 - interval '62 days') AND e.hour <= $1 AND NOT EXISTS (
             SELECT 1 FROM prices p WHERE p.zone = e.zone AND p.starts_at = e.hour
               AND (p.toll_mwh IS NOT NULL OR NOT t.periods))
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

#[derive(sqlx::FromRow)]
struct TariffAccount {
    user_id: Uuid,
    tariff_url_enc: Vec<u8>,
    zone: String,
    electricity_tax_pct: Decimal,
    vat_pct: Decimal,
    kind: String,
    price: Decimal,
}

/// Sends the price to Shelly once per slot, never more than once a minute.
pub async fn push_tariffs(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        let market = s.prices.at(zone.id, now).await?;
        // Zones are whole hours away from UTC.
        let hour = now.duration_trunc(TimeDelta::hours(1))?;
        let slot = market.as_ref().map_or(hour, |p| p.starts_at);
        let market = market.map(|p| p.price_mwh);
        sqlx::query(
            "UPDATE shelly_accounts a SET last_tariff_error = 'No hay precio para la hora actual'
             FROM users u CROSS JOIN LATERAL hour_price(u.id, u.zone, $2) h
             WHERE u.id = a.user_id AND u.zone = $1 AND a.tariff_url_enc IS NOT NULL
               AND CASE h.kind WHEN 'pvpc' THEN $3 ELSE h.price END IS NULL",
        )
        .bind(zone.id)
        .bind(hour)
        .bind(market)
        .execute(&s.db)
        .await?;
        // Recording the attempt before sending guarantees the limit even if the process restarts.
        let accounts: Vec<TariffAccount> = sqlx::query_as(
            "UPDATE shelly_accounts a SET last_tariff_attempt_at = $2
             FROM users u CROSS JOIN LATERAL hour_price(u.id, u.zone, $6) h
             WHERE u.id = a.user_id AND u.zone = $1 AND a.tariff_url_enc IS NOT NULL
               AND CASE h.kind WHEN 'pvpc' THEN $7 ELSE h.price END IS NOT NULL
               AND a.last_tariff_slot IS DISTINCT FROM $3
               AND (a.last_tariff_attempt_at IS NULL OR a.last_tariff_attempt_at <=
                    CASE WHEN a.last_tariff_error IS NULL OR a.last_tariff_attempt_at < $3
                         THEN $4 ELSE $5 END)
             RETURNING a.user_id, a.tariff_url_enc, u.zone, u.electricity_tax_pct, u.vat_pct, h.kind,
                       CASE h.kind WHEN 'pvpc' THEN $7 ELSE h.price END AS price",
        )
        .bind(zone.id)
        .bind(now)
        .bind(slot)
        .bind(now - TARIFF_MIN_GAP)
        .bind(now - TARIFF_RETRY)
        .bind(hour)
        .bind(market)
        .fetch_all(&s.db)
        .await?;
        for a in accounts {
            let kwh = final_kwh(a.price, tax_factor(a.electricity_tax_pct, a.vat_pct));
            let result = async {
                let url = s.cipher.decrypt(a.user_id, "tariff_url", &a.tariff_url_enc)?;
                s.shelly.push_price(&shelly::parse_tariff_url(&url)?, kwh).await
            }
            .await;
            // The configuration is compared: if it changed during the push, the next cycle repeats it.
            match result {
                Ok(()) => {
                    sqlx::query(
                        "UPDATE shelly_accounts a
                         SET last_tariff_slot = $2, last_tariff_price = $3, last_tariff_error = NULL
                         FROM users u CROSS JOIN LATERAL hour_price(u.id, u.zone, $8) h
                         WHERE a.user_id = $1 AND u.id = a.user_id AND a.tariff_url_enc = $4
                           AND u.zone = $5 AND u.electricity_tax_pct = $6 AND u.vat_pct = $7
                           AND h.kind = $9 AND (h.kind = 'pvpc' OR h.price = $10)",
                    )
                    .bind(a.user_id)
                    .bind(slot)
                    .bind(kwh)
                    .bind(&a.tariff_url_enc)
                    .bind(&a.zone)
                    .bind(a.electricity_tax_pct)
                    .bind(a.vat_pct)
                    .bind(hour)
                    .bind(&a.kind)
                    .bind(a.price)
                    .execute(&s.db)
                    .await?;
                }
                Err(e) => {
                    tracing::warn!(source = "shelly_tariff", user = %a.user_id, error = format!("{e:#}"), "tariff not sent");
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

/// Reads the meters of a source, whichever kind it is.
async fn read(s: &AppState, m: &MeterSource) -> anyhow::Result<Vec<(Uuid, anyhow::Result<Reading>)>> {
    let key = s.cipher.decrypt(m.user_id, "auth_key", &m.auth_key_enc)?;
    m.read(s.sources.get(&m.kind)?, &Access { server: m.server.clone(), key }).await
}

/// Applies `job` to each source, several at a time. One that fails doesn't stop the others. Adds up what they
/// return: the meters that couldn't be read.
async fn for_each_source<F, Fut>(s: &AppState, sources: Vec<MeterSource>, job: F) -> anyhow::Result<usize>
where
    F: Fn(AppState, MeterSource) -> Fut,
    Fut: Future<Output = anyhow::Result<usize>> + Send + 'static,
{
    let mut total = Ok(0);
    let mut keep = |r: Result<anyhow::Result<usize>, tokio::task::JoinError>| match (
        r.map_err(anyhow::Error::from).flatten(),
        &mut total,
    ) {
        (Ok(n), Ok(sum)) => *sum += n,
        (Err(e), Ok(_)) => total = Err(e),
        (_, Err(_)) => {}
    };
    let mut running = JoinSet::new();
    for a in sources {
        if running.len() >= PARALLEL_SOURCES
            && let Some(r) = running.join_next().await
        {
            keep(r);
        }
        running.spawn(job(s.clone(), a));
    }
    while let Some(r) = running.join_next().await {
        keep(r);
    }
    total
}

pub async fn poll_meters(s: &AppState) -> anyhow::Result<()> {
    let started = Instant::now();
    let list = sources::active(&s.db, &s.sources.kinds(), false, Utc::now()).await?;
    let (sources, meters) = (list.len(), list.iter().map(|a| a.ids.len()).sum::<usize>());
    let failed = for_each_source(s, list, |s, a| async move {
        let mut failed = 0;
        let results = match read(&s, &a).await {
            Ok(r) => r,
            Err(e) => a.ids.iter().map(|id| (*id, Err(anyhow::anyhow!("{e:#}")))).collect(),
        };
        // The same time for all: it allows adding up several main meters.
        let at = Utc::now();
        for (id, reading) in results {
            let result = match reading {
                Ok(r) => energy::record(&s.db, a.user_id, id, at, &r).await,
                Err(e) => Err(e),
            };
            let error = result.err().map(|e| format!("{e:#}"));
            if let Some(e) = &error {
                failed += 1;
                tracing::warn!(source = a.kind, user = %a.user_id, device = %id, error = e, "meter not read");
            }
            sources::polled(&s.db, id, at, error).await?;
        }
        Ok(failed)
    })
    .await?;
    if sources > 0 {
        tracing::info!(sources, meters, failed, elapsed_ms = elapsed_ms(started), "meters read");
    }
    Ok(())
}

fn elapsed_ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// Power every 10 seconds, only in accounts with the assistant turned on.
pub async fn poll_fine(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let started = Instant::now();
    let list = sources::active(&s.db, &s.sources.kinds(), true, now).await?;
    let sources = list.len();
    let failed = for_each_source(s, list, move |s, a| async move {
        let results = match read(&s, &a).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(source = a.kind, user = %a.user_id, error = format!("{e:#}"), "fast reading failed");
                sources::failed(&s.db, a.id, now).await?;
                return Ok(a.ids.len());
            }
        };
        let at = Utc::now();
        // A disconnected meter is already recorded by the 5-minute reading.
        let mut failed = 0;
        for (id, r) in results {
            match r {
                Ok(r) => sources::save_power(&s.db, id, at, &r).await?,
                Err(_) => failed += 1,
            }
        }
        sources::recovered(&s.db, a.id).await?;
        Ok(failed)
    })
    .await?;
    if sources > 0 {
        // Every 10 seconds: only for whoever asks for the detail.
        tracing::debug!(sources, failed, elapsed_ms = elapsed_ms(started), "fast readings done");
    }
    Ok(())
}

/// Stores the totals of the finished days.
pub async fn close_days(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        let n = energy::close_days(&s.db, zone, now).await?;
        if n > 0 {
            tracing::info!(zone = zone.id, n, "days closed");
        }
    }
    Ok(())
}

pub async fn cleanup(s: &AppState) -> anyhow::Result<()> {
    for sql in [
        "DELETE FROM sessions WHERE expires_at < now()",
        "DELETE FROM email_tokens WHERE expires_at < now()",
        "DELETE FROM recipient_invites WHERE expires_at < now()",
        "DELETE FROM power_fine f USING devices d, users u, plans p
         WHERE d.id = f.device_id AND u.id = d.user_id AND p.id = u.plan
           AND f.taken_at < now() - p.fast_days * interval '1 day'",
        "DELETE FROM gateway_seen WHERE taken_at < now() - interval '7 days'",
        "DELETE FROM notification_outbox WHERE ref_date < now() - interval '90 days'",
    ] {
        sqlx::query(sql).execute(&s.db).await?;
    }
    Ok(())
}

/// Forces the price to be sent again when something affecting it changes.
pub async fn invalidate_tariff(db: &sqlx::PgPool, user: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE shelly_accounts SET last_tariff_slot = NULL, last_tariff_error = NULL WHERE user_id = $1",
    )
    .bind(user)
    .execute(db)
    .await?;
    Ok(())
}
