//! Price notices, spending summaries, standby warnings, their delivery and the Telegram bot.

use std::{
    collections::{HashMap, hash_map::Entry},
    time::Duration,
};

use chrono::{DateTime, Days, NaiveTime, Utc};
use rust_decimal::Decimal;
use tokio::task::JoinSet;
use uuid::Uuid;

use super::every;
use crate::{
    AppState,
    account::User,
    bot, energy,
    lang::Lang,
    notify::{self, messages},
    prices::{ZONES, day_bounds},
    standby, tariff,
};

const SUMMARY_TIME: NaiveTime = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
const SUMMARY_DEADLINE: NaiveTime = NaiveTime::from_hms_opt(12, 0, 0).unwrap();

pub(super) fn start(s: &AppState, jobs: &mut JoinSet<()>) {
    every(jobs, "avisos", 60, s, |s| async move { enqueue_daily(&s, Utc::now()).await });
    every(jobs, "resumen", 60, s, |s| async move { enqueue_summaries(&s, Utc::now()).await });
    every(jobs, "fantasma", 3600, s, |s| async move { enqueue_standby(&s, Utc::now()).await });
    every(jobs, "envios", 10, s, |s| async move { notify::deliver_due(&s, Utc::now()).await.map(drop) });
    if s.notifiers.telegram.is_some() {
        jobs.spawn(run_bot(s.clone()));
    }
}

async fn run_bot(s: AppState) {
    let Some(tg) = &s.notifiers.telegram else { return };
    if let Err(e) = bot::publish_menu(tg).await {
        tracing::warn!(error = format!("{e:#}"), "could not publish the bot menu");
    }
    let mut offset = 0;
    loop {
        if let Err(e) = bot::poll(&s, &mut offset).await {
            tracing::warn!(source = "telegram", error = format!("{e:#}"), "Telegram is not responding");
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }
}

/// An account with the channels of a language still waiting for tomorrow's prices.
#[derive(sqlx::FromRow)]
struct PriceAccount {
    #[sqlx(flatten)]
    user: User,
    language: Lang,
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
            "SELECT u.id, u.email, u.zone, u.electricity_tax_pct, u.vat_pct,
                    c.language, array_agg(c.id) AS channels
             FROM notification_channels c JOIN users u ON u.id = c.user_id
             WHERE c.verified_at IS NOT NULL AND c.receives_prices AND u.zone = $1 AND NOT EXISTS (
                 SELECT 1 FROM notification_outbox o
                 WHERE o.channel_id = c.id AND o.kind = 'daily' AND o.ref_date = $2)
             GROUP BY u.id, c.language",
        )
        .bind(zone.id)
        .bind(date)
        .fetch_all(&s.db)
        .await?;
        let (from, to) = day_bounds(date, zone.tz);
        // Same prices, taxes and language, same message: the chart is drawn only once.
        let mut ready: HashMap<(Decimal, Lang, Vec<Decimal>), notify::Message> = HashMap::new();
        for a in accounts {
            let prices = tariff::day(&s.db, &s.prices, &a.user, date, now).await?;
            let covered: i64 = prices.iter().map(|p| p.duration_secs as i64).sum();
            // With the same price all day there is nothing to tell. An incomplete day waits.
            if covered != (to - from).num_seconds() || tariff::is_flat(&prices) {
                continue;
            }
            let factor = a.user.factor();
            let same = (factor, a.language, prices.iter().map(|p| p.price_mwh).collect());
            let msg = match ready.entry(same) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => {
                    e.insert(messages::day_prices(zone, date, &prices, factor, a.language).await)
                }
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
        let channels: Vec<(Uuid, Uuid, Lang)> = sqlx::query_as(
            "SELECT c.id, u.id, c.language FROM notification_channels c JOIN users u ON u.id = c.user_id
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
        for (channel, user, lang) in channels {
            let hours = energy::hours(&s.db, user, from, to).await?;
            if let Some(msg) = messages::summary(zone, yesterday, &hours, lang) {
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
        let accounts: Vec<(Uuid, Lang, Vec<Uuid>)> = sqlx::query_as(
            "SELECT u.id, c.language, array_agg(c.id) FROM notification_channels c JOIN users u ON u.id = c.user_id
             WHERE c.verified_at IS NOT NULL AND c.receives_spending AND u.zone = $1
               AND EXISTS (SELECT 1 FROM devices d
                           WHERE d.user_id = u.id AND d.role = 'main' AND d.retired_at IS NULL)
               AND NOT EXISTS (SELECT 1 FROM notification_outbox o
                   WHERE o.channel_id = c.id AND o.kind = 'standby' AND o.ref_date > $2 - 14)
             GROUP BY u.id, c.language",
        )
        .bind(zone.id)
        .bind(today)
        .fetch_all(&s.db)
        .await?;
        for (user, lang, channels) in accounts {
            let Some(rise) = standby::of(&s.db, user, zone, now).await?.rise else { continue };
            let msg = messages::standby_rise(&rise, lang);
            for channel in channels {
                notify::enqueue(&s.db, channel, "standby", today, &msg).await?;
            }
        }
    }
    Ok(())
}
