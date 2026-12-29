//! Sources in the database, and what happened when reading them.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::MeterSource;
use crate::meters::Reading;

/// Sources of these kinds with a key and active meters. With `fast`, only those of accounts with the
/// assistant turned on that aren't waiting after a failure.
pub async fn active(
    db: &PgPool,
    kinds: &[&str],
    fast: Option<DateTime<Utc>>,
) -> sqlx::Result<Vec<MeterSource>> {
    sqlx::query_as(
        "SELECT a.id, a.user_id, a.kind, a.server, a.auth_key_enc, array_agg(d.id ORDER BY d.id) AS ids,
                array_agg(d.external_id ORDER BY d.id) AS external_ids,
                array_agg(d.channel ORDER BY d.id) AS channels
         FROM sources a JOIN users u ON u.id = a.user_id
         JOIN devices d ON d.source_id = a.id AND d.retired_at IS NULL
         WHERE a.kind = ANY($1) AND a.auth_key_enc IS NOT NULL
           AND ($2::timestamptz IS NULL
                OR u.assistant_enabled AND (a.retry_at IS NULL OR a.retry_at <= $2))
         GROUP BY a.id",
    )
    .bind(kinds)
    .bind(fast)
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
