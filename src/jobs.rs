//! Periodic jobs. Each function does one pass and receives the time, so that it can be tested.

use std::{
    collections::{HashMap, hash_map::Entry},
    time::Duration,
};

use chrono::{DateTime, Days, DurationRound, NaiveDate, NaiveTime, TimeDelta, Utc};
use chrono_tz::Tz;
use rust_decimal::Decimal;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{
    AppState,
    account::User,
    assistant, bot, energy,
    meters::Reading,
    notify::{self, messages},
    prices::{ZONES, day_bounds, final_kwh, tax_factor},
    shelly::{self, local::same_device},
    standby, tariff,
};

/// Sources read at the same time.
const PARALLEL_SOURCES: usize = 10;
const SUMMARY_TIME: NaiveTime = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
const SUMMARY_DEADLINE: NaiveTime = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
/// Retry of a failed push. The minimum Shelly accepts is one minute.
const TARIFF_RETRY: TimeDelta = TimeDelta::minutes(5);
/// Minimum gap between pushes, with some margin over the minute.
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
                tracing::error!(job = name, error = format!("{e:#}"), "job failed");
            }
        }
    });
}

pub fn spawn_all(state: &AppState) {
    every("precios", 600, state.clone(), |s| async move { refresh_prices(&s, Utc::now()).await });
    every("avisos", 60, state.clone(), |s| async move { enqueue_daily(&s, Utc::now()).await });
    every("resumen", 60, state.clone(), |s| async move { enqueue_summaries(&s, Utc::now()).await });
    every("fantasma", 3600, state.clone(), |s| async move { enqueue_standby(&s, Utc::now()).await });
    every(
        "envios",
        10,
        state.clone(),
        |s| async move { notify::deliver_due(&s, Utc::now()).await.map(drop) },
    );
    every("tarifa", 10, state.clone(), |s| async move { push_tariffs(&s, Utc::now()).await });
    every("consumo", 300, state.clone(), |s| async move { poll_meters(&s).await });
    every("lectura rápida", 10, state.clone(), |s| async move { poll_fine(&s, Utc::now()).await });
    every("aparatos", 300, state.clone(), |s| async move { assistant::detect(&s, Utc::now()).await });
    every(
        "nevera",
        1800,
        state.clone(),
        |s| async move { assistant::fridge::estimate(&s, Utc::now()).await },
    );
    every("preguntas", 300, state.clone(), |s| async move { assistant::ask(&s, Utc::now()).await });
    every("cierre", 600, state.clone(), |s| async move { close_days(&s, Utc::now()).await });
    every("limpieza", 3600, state.clone(), |s| async move { cleanup(&s).await });

    if state.notifiers.telegram.is_some() {
        let s = state.clone();
        tokio::spawn(async move {
            let tg = s.notifiers.telegram.as_ref().expect("checked above");
            if let Err(e) = tg.set_commands(bot::COMMANDS).await {
                tracing::warn!(error = format!("{e:#}"), "could not publish the bot menu");
            }
            let mut offset = 0;
            loop {
                if let Err(e) = bot::poll(&s, &mut offset).await {
                    tracing::warn!(error = format!("{e:#}"), "Telegram is not responding");
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
            }
        });
    }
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

/// An account with the channels still waiting for tomorrow's prices.
#[derive(sqlx::FromRow)]
struct PriceAccount {
    #[sqlx(flatten)]
    user: User,
    channels: Vec<Uuid>,
}

/// Tomorrow's prices, to whoever has them turned on, if some hours are cheaper than others.
pub async fn enqueue_daily(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        let date = zone.today(now) + Days::new(1);
        if !s.prices.is_complete(zone, date).await? {
            continue;
        }
        let accounts: Vec<PriceAccount> = sqlx::query_as(
            "SELECT u.id, u.email, u.zone, u.electricity_tax_pct, u.vat_pct, array_agg(c.id) AS channels
             FROM notification_channels c JOIN users u ON u.id = c.user_id
             WHERE c.verified_at IS NOT NULL AND c.receives_prices AND u.zone = $1 AND NOT EXISTS (
                 SELECT 1 FROM notification_outbox o
                 WHERE o.channel_id = c.id AND o.kind = 'daily' AND o.ref_date = $2)
             GROUP BY u.id",
        )
        .bind(zone.id)
        .bind(date)
        .fetch_all(&s.db)
        .await?;
        let (from, to) = day_bounds(date, zone.tz);
        // Same prices and taxes, same message: the chart is drawn only once.
        let mut ready: HashMap<(Decimal, Vec<Decimal>), notify::Message> = HashMap::new();
        for a in accounts {
            let prices = tariff::day(&s.db, &s.prices, &a.user, date, now).await?;
            let covered: i64 = prices.iter().map(|p| p.duration_secs as i64).sum();
            // With the same price all day there is nothing to tell. An incomplete day waits.
            if covered != (to - from).num_seconds() || tariff::is_flat(&prices) {
                continue;
            }
            let factor = a.user.factor();
            let msg = match ready.entry((factor, prices.iter().map(|p| p.price_mwh).collect())) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(messages::day_prices(zone, date, &prices, factor).await),
            };
            for channel in a.channels {
                notify::enqueue(&s.db, channel, "daily", date, msg).await?;
            }
        }
    }
    Ok(())
}

/// From 8:00, yesterday's spending to whoever has it turned on.
pub async fn enqueue_summaries(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        let time = now.with_timezone(&zone.tz).time();
        if time < SUMMARY_TIME {
            continue;
        }
        let today = zone.today(now);
        let yesterday = today - Days::new(1);
        // If yesterday's prices are missing, wait for them, but not past midday.
        if time < SUMMARY_DEADLINE && !s.prices.is_complete(zone, yesterday).await? {
            continue;
        }
        let (from, to) = day_bounds(yesterday, zone.tz);
        // Without a reading from today, yesterday's usage may be incomplete.
        let channels: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT c.id, u.id FROM notification_channels c JOIN users u ON u.id = c.user_id
             WHERE c.verified_at IS NOT NULL AND c.receives_spending AND u.zone = $1
               AND EXISTS (SELECT 1 FROM devices d JOIN energy_samples e ON e.device_id = d.id
                           WHERE d.user_id = u.id AND d.role = 'main' AND d.retired_at IS NULL
                             AND e.taken_at >= $3)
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

/// Warns whoever receives the spending if standby power rises. Once every 14 days at most.
pub async fn enqueue_standby(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for zone in ZONES {
        if now.with_timezone(&zone.tz).time() < SUMMARY_TIME {
            continue;
        }
        let today = zone.today(now);
        let accounts: Vec<(Uuid, Vec<Uuid>)> = sqlx::query_as(
            "SELECT u.id, array_agg(c.id) FROM notification_channels c JOIN users u ON u.id = c.user_id
             WHERE c.verified_at IS NOT NULL AND c.receives_spending AND u.zone = $1
               AND EXISTS (SELECT 1 FROM devices d
                           WHERE d.user_id = u.id AND d.role = 'main' AND d.retired_at IS NULL)
               AND NOT EXISTS (SELECT 1 FROM notification_outbox o
                   WHERE o.channel_id = c.id AND o.kind = 'standby' AND o.ref_date > $2 - 14)
             GROUP BY u.id",
        )
        .bind(zone.id)
        .bind(today)
        .fetch_all(&s.db)
        .await?;
        for (user, channels) in accounts {
            let Some(rise) = standby::of(&s.db, user, zone, now).await?.rise else { continue };
            let msg = messages::standby_rise(&rise);
            for channel in channels {
                notify::enqueue(&s.db, channel, "standby", today, &msg).await?;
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
                    tracing::warn!(user = %a.user_id, error = format!("{e:#}"), "tariff not sent");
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

/// A source with its active meters, in the same order in all three lists.
#[derive(sqlx::FromRow)]
struct MeterSource {
    id: Uuid,
    user_id: Uuid,
    kind: String,
    server: String,
    auth_key_enc: Vec<u8>,
    ids: Vec<Uuid>,
    external_ids: Vec<String>,
    channels: Vec<i16>,
}

impl MeterSource {
    /// Reads every meter. Fails as a whole if the source fails; otherwise, each meter separately.
    async fn read(&self, s: &AppState) -> anyhow::Result<Vec<(Uuid, anyhow::Result<Reading>)>> {
        let key = s.cipher.decrypt(self.user_id, "auth_key", &self.auth_key_enc)?;
        // Several channels may belong to the same device: it is requested only once.
        let mut devices: Vec<&str> = self.external_ids.iter().map(String::as_str).collect();
        devices.sort_unstable_by_key(|d| d.to_lowercase());
        devices.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        let results = if self.kind == "shelly_local" {
            let (mac, readings) = s.shelly.read_local(s.config.local_network, &self.server, &key).await?;
            // The router may have given the address to another Shelly: its usage isn't this meter's.
            let check = |d: &&str| match same_device(d, &mac) {
                true => Ok(readings.clone()),
                false => Err(anyhow::anyhow!("En {} ahora hay otro Shelly", self.server)),
            };
            devices.iter().map(check).collect()
        } else {
            s.shelly.read_many(&self.server, &key, &devices).await?
        };
        Ok(self
            .ids
            .iter()
            .zip(&self.external_ids)
            .zip(&self.channels)
            .map(|((id, device), channel)| {
                let i =
                    devices.iter().position(|d| d.eq_ignore_ascii_case(device)).expect("it is in the list");
                let reading = match &results[i] {
                    Ok(list) => list
                        .iter()
                        .find(|r| r.channel == *channel)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("El canal {} no existe", channel + 1)),
                    Err(e) => Err(anyhow::anyhow!("{e:#}")),
                };
                (*id, reading)
            })
            .collect())
    }
}

/// Applies `job` to each source, several at a time. One that fails doesn't stop the others.
async fn for_each_source<F, Fut>(s: &AppState, sources: Vec<MeterSource>, job: F) -> anyhow::Result<()>
where
    F: Fn(AppState, MeterSource) -> Fut,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let mut first_error = Ok(());
    let mut keep = |r: Result<anyhow::Result<()>, tokio::task::JoinError>| {
        if let Err(e) = r.map_err(anyhow::Error::from).flatten()
            && first_error.is_ok()
        {
            first_error = Err(e);
        }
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
    first_error
}

pub async fn poll_meters(s: &AppState) -> anyhow::Result<()> {
    let sources: Vec<MeterSource> = sqlx::query_as(
        "SELECT a.id, a.user_id, a.kind, a.server, a.auth_key_enc, array_agg(d.id ORDER BY d.id) AS ids,
                array_agg(d.external_id ORDER BY d.id) AS external_ids,
                array_agg(d.channel ORDER BY d.id) AS channels
         FROM sources a JOIN devices d ON d.source_id = a.id AND d.retired_at IS NULL
         WHERE a.auth_key_enc IS NOT NULL GROUP BY a.id",
    )
    .fetch_all(&s.db)
    .await?;
    for_each_source(s, sources, |s, a| async move {
        let results = match a.read(&s).await {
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
                tracing::warn!(user = %a.user_id, device = %id, error = e, "meter not read");
            }
            sqlx::query(
                "UPDATE devices SET last_poll_error = $2,
                   last_poll_at = CASE WHEN $2 IS NULL THEN $3 ELSE last_poll_at END WHERE id = $1",
            )
            .bind(id)
            .bind(error)
            .bind(at)
            .execute(&s.db)
            .await?;
        }
        Ok(())
    })
    .await
}

/// Power every 10 seconds, only in accounts with the assistant turned on.
pub async fn poll_fine(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let sources: Vec<MeterSource> = sqlx::query_as(
        "SELECT a.id, a.user_id, a.kind, a.server, a.auth_key_enc, array_agg(d.id ORDER BY d.id) AS ids,
                array_agg(d.external_id ORDER BY d.id) AS external_ids,
                array_agg(d.channel ORDER BY d.id) AS channels
         FROM sources a JOIN users u ON u.id = a.user_id AND u.assistant_enabled
         JOIN devices d ON d.source_id = a.id AND d.retired_at IS NULL
         WHERE a.auth_key_enc IS NOT NULL
           AND (a.retry_at IS NULL OR a.retry_at <= $1) GROUP BY a.id",
    )
    .bind(now)
    .fetch_all(&s.db)
    .await?;
    for_each_source(s, sources, move |s, a| async move {
        let results = match a.read(&s).await {
            Ok(r) => r,
            Err(e) => {
                // 20 s, 40 s, 80 s... up to 10 minutes.
                tracing::warn!(user = %a.user_id, error = format!("{e:#}"), "fast reading failed");
                sqlx::query(
                    "UPDATE sources SET failures = failures + 1,
                       retry_at = $2 + least(600, 20 * power(2, least(failures, 10)))
                                       * interval '1 second' WHERE id = $1",
                )
                .bind(a.id)
                .bind(now)
                .execute(&s.db)
                .await?;
                return Ok(());
            }
        };
        let at = Utc::now();
        // A disconnected meter is already recorded by the 5-minute reading.
        for (id, r) in results.into_iter().filter_map(|(id, r)| Some((id, r.ok()?))) {
            // If the assistant was turned off or the meter removed in the meantime, nothing is stored.
            sqlx::query(
                "INSERT INTO power_fine (device_id, taken_at, power_w, apparent_va, voltage)
                 SELECT d.id, $2, $3, $4, $5 FROM devices d JOIN users u ON u.id = d.user_id
                 WHERE d.id = $1 AND d.retired_at IS NULL AND u.assistant_enabled ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(at)
            .bind(r.power_w as f32)
            .bind(r.apparent_va.map(|v| v as f32))
            .bind(r.voltage.map(|v| v as f32))
            .execute(&s.db)
            .await?;
        }
        sqlx::query("UPDATE sources SET failures = 0, retry_at = NULL WHERE id = $1 AND failures > 0")
            .bind(a.id)
            .execute(&s.db)
            .await?;
        Ok(())
    })
    .await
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
        "DELETE FROM power_fine WHERE taken_at < now() - interval '14 days'",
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
