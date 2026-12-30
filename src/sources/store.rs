//! Sources in the database, and what happened when reading them.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    MeterSource,
    push::{MIN_GAP, PushMeter, Pushed},
};
use crate::meters::Reading;

/// Sources of these kinds with a key and active meters, if the account's plan says it is time. With `fast`,
/// only those of accounts with the assistant turned on that aren't waiting after a failure.
pub async fn active(
    db: &PgPool,
    kinds: &[&str],
    fast: bool,
    now: DateTime<Utc>,
) -> sqlx::Result<Vec<MeterSource>> {
    // At the pace of the jobs, 5 minutes and 10 seconds, it is always time. With a slower one, half a turn
    // of margin: the time stored is when the reading ended. A failed one is tried again on the next turn.
    sqlx::query_as(
        "SELECT a.id, a.user_id, a.kind, a.server, a.auth_key_enc, array_agg(d.id ORDER BY d.id) AS ids,
                array_agg(d.external_id ORDER BY d.id) AS external_ids,
                array_agg(d.channel ORDER BY d.id) AS channels
         FROM sources a JOIN users u ON u.id = a.user_id JOIN plans p ON p.id = u.plan
         JOIN devices d ON d.source_id = a.id AND d.retired_at IS NULL
         WHERE a.kind = ANY($1) AND a.auth_key_enc IS NOT NULL
           AND (NOT $2 OR u.assistant_enabled AND (a.retry_at IS NULL OR a.retry_at <= $3)
                AND (p.fast_seconds <= 10 OR NOT EXISTS (
                    SELECT 1 FROM devices m JOIN power_fine f ON f.device_id = m.id
                    WHERE m.source_id = a.id AND m.retired_at IS NULL
                      AND f.taken_at > $3 - (p.fast_seconds - 5) * interval '1 second')))
         GROUP BY a.id, p.id
         HAVING $2 OR p.poll_minutes <= 5 OR max(d.last_poll_at) IS NULL
             OR max(d.last_poll_at) <= $3 - (p.poll_minutes - 2.5) * interval '1 minute'",
    )
    .bind(kinds)
    .bind(fast)
    .bind(now)
    .fetch_all(db)
    .await
}

/// Records how reading a meter went.
pub async fn polled(db: &PgPool, device: Uuid, at: DateTime<Utc>, error: Option<String>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE devices SET last_poll_error = $2,
           last_poll_at = CASE WHEN $2 IS NULL THEN $3 ELSE last_poll_at END WHERE id = $1",
    )
    .bind(device)
    .bind(error)
    .bind(at)
    .execute(db)
    .await?;
    Ok(())
}

/// Makes the fast readings of a source wait: 20 s, 40 s, 80 s... up to 10 minutes.
pub async fn failed(db: &PgPool, source: Uuid, now: DateTime<Utc>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sources SET failures = failures + 1,
           retry_at = $2 + least(600, 20 * power(2, least(failures, 10)))
                           * interval '1 second' WHERE id = $1",
    )
    .bind(source)
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn recovered(db: &PgPool, source: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE sources SET failures = 0, retry_at = NULL WHERE id = $1 AND failures > 0")
        .bind(source)
        .execute(db)
        .await?;
    Ok(())
}

/// Stores a fast reading. If the assistant was turned off or the meter removed in the meantime,
/// nothing is stored.
pub async fn save_power(db: &PgPool, device: Uuid, at: DateTime<Utc>, r: &Reading) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO power_fine (device_id, taken_at, power_w, apparent_va, voltage)
         SELECT d.id, $2, $3, $4, $5 FROM devices d JOIN users u ON u.id = d.user_id
         WHERE d.id = $1 AND d.retired_at IS NULL AND u.assistant_enabled ON CONFLICT DO NOTHING",
    )
    .bind(device)
    .bind(at)
    .bind(r.power_w as f32)
    .bind(r.apparent_va.map(|v| v as f32))
    .bind(r.voltage.map(|v| v as f32))
    .execute(db)
    .await?;
    Ok(())
}

/// Channels remembered for each gateway, so that it can't fill the database.
const MAX_SEEN: i64 = 50;

/// The active meters of a gateway. `oldest`: nothing from before is accepted.
pub async fn push_meters(db: &PgPool, source: Uuid, oldest: DateTime<Utc>) -> sqlx::Result<Vec<PushMeter>> {
    // The oldest meters were added at minus infinity, which doesn't fit in DateTime.
    sqlx::query_as(
        "SELECT d.id, d.external_id, d.channel, greatest(d.created_at, $2) AS since,
                (SELECT max(taken_at) FROM energy_samples WHERE device_id = d.id) AS last
         FROM devices d WHERE d.source_id = $1 AND d.retired_at IS NULL ORDER BY d.id",
    )
    .bind(source)
    .bind(oldest)
    .fetch_all(db)
    .await
}

/// Records the last reading of a meter that sends them. A late batch doesn't turn it back.
pub async fn pushed(db: &PgPool, device: Uuid, at: DateTime<Utc>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE devices SET last_poll_error = NULL, last_poll_at = greatest(last_poll_at, $2) WHERE id = $1",
    )
    .bind(device)
    .bind(at)
    .execute(db)
    .await?;
    Ok(())
}

/// Like `save_power`, with many at once. Those next to one already stored are left out.
pub async fn save_powers(db: &PgPool, list: &[(Uuid, Pushed)]) -> sqlx::Result<()> {
    let column = |f: fn(&Pushed) -> Option<f64>| -> Vec<Option<f32>> {
        list.iter().map(|x| f(&x.1).map(|v| v as f32)).collect()
    };
    sqlx::query(
        "INSERT INTO power_fine (device_id, taken_at, power_w, apparent_va, voltage)
         SELECT d.id, r.at, r.power_w, r.apparent_va, r.voltage
         FROM unnest($1::uuid[], $2::timestamptz[], $3::real[], $4::real[], $5::real[])
              AS r (device, at, power_w, apparent_va, voltage)
         JOIN devices d ON d.id = r.device JOIN users u ON u.id = d.user_id
         WHERE d.retired_at IS NULL AND u.assistant_enabled AND NOT EXISTS (
             SELECT 1 FROM power_fine f WHERE f.device_id = d.id
               AND f.taken_at > r.at - $6 * interval '1 second' AND f.taken_at < r.at + $6 * interval '1 second')
         ON CONFLICT DO NOTHING",
    )
    .bind(list.iter().map(|x| x.0).collect::<Vec<_>>())
    .bind(list.iter().map(|x| x.1.taken_at).collect::<Vec<_>>())
    .bind(column(|r| Some(r.power_w)))
    .bind(column(|r| r.apparent_va))
    .bind(column(|r| r.voltage))
    .bind(MIN_GAP.num_seconds() as f64)
    .execute(db)
    .await?;
    Ok(())
}

/// Remembers what a gateway sends that isn't a meter yet. Only the most recent.
pub async fn save_seen(db: &PgPool, source: Uuid, list: &[Pushed]) -> sqlx::Result<()> {
    for r in list {
        sqlx::query(
            "INSERT INTO gateway_seen (source_id, external_id, channel, taken_at, power_w, total_wh)
             SELECT id, $2, $3, $4, $5, $6 FROM sources WHERE id = $1 AND token_hash IS NOT NULL
             ON CONFLICT (source_id, external_id, channel) DO UPDATE SET taken_at = excluded.taken_at,
               power_w = excluded.power_w, total_wh = excluded.total_wh
             WHERE gateway_seen.taken_at < excluded.taken_at",
        )
        .bind(source)
        .bind(&r.device)
        .bind(r.channel)
        .bind(r.taken_at)
        .bind(r.power_w)
        .bind(r.total_wh)
        .execute(db)
        .await?;
    }
    sqlx::query(
        "DELETE FROM gateway_seen g WHERE source_id = $1 AND (external_id, channel) IN (
             SELECT external_id, channel FROM gateway_seen WHERE source_id = $1
             ORDER BY taken_at DESC, external_id, channel OFFSET $2)",
    )
    .bind(source)
    .bind(MAX_SEEN)
    .execute(db)
    .await?;
    Ok(())
}
