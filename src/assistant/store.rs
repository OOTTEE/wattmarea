//! Uses, answers and questions in the database.

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use sqlx::{PgConnection, PgPool, types::Json};
use uuid::Uuid;

use super::{
    ASK_WH, Activation, EXPIRY, Example, Labels, Meter, PROFILE, Placed, Progress, Signal, Use,
    classify::{self, SURE, UNKNOWN},
    estimates::{self, Identified},
    fridge,
    known::{self, Hours, Known},
    split,
};
use crate::{
    energy::{self, DeviceHour, HourCost},
    lang::Lang,
    prices::Zone,
    usage,
};

pub(super) async fn signals(
    db: &PgPool,
    user: Uuid,
    owned: &[String],
    from: DateTime<Utc>,
) -> anyhow::Result<Vec<Signal>> {
    let meters: Vec<Meter> = sqlx::query_as(
        "-- Los medidores antiguos tienen fecha de alta infinita, que no cabe en DateTime.
         SELECT id, role = 'main' AS main, appliances, greatest(created_at, $2) AS created_at, retired_at FROM devices
         WHERE user_id = $1 AND (retired_at IS NULL OR retired_at > $2)",
    )
    .bind(user)
    .bind(from)
    .fetch_all(db)
    .await?;
    let rows: Vec<(DateTime<Utc>, Uuid, f32)> = sqlx::query_as(
        "SELECT taken_at, device_id, power_w FROM power_fine
         WHERE device_id = ANY($1) AND taken_at >= $2 ORDER BY taken_at",
    )
    .bind(meters.iter().map(|m| m.id).collect::<Vec<_>>())
    .bind(from)
    .fetch_all(db)
    .await?;
    Ok(split(&meters, owned, &rows))
}

/// Accounts with the assistant turned on, with the appliances they have.
pub(super) async fn enabled(db: &PgPool) -> sqlx::Result<Vec<(Uuid, Vec<String>, String)>> {
    sqlx::query_as("SELECT id, assistant_appliances, zone FROM users WHERE assistant_enabled")
        .fetch_all(db)
        .await
}

/// Whether it already has uses, and the version that reviewed them.
pub(super) async fn reviewed(db: &PgPool, user: Uuid) -> sqlx::Result<(bool, i32)> {
    let known = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM activations WHERE user_id = $1)")
        .bind(user)
        .fetch_one(db)
        .await?;
    let version = sqlx::query_scalar("SELECT assistant_version FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(db)
        .await?;
    Ok((known, version))
}

pub(super) async fn set_reviewed(db: &PgPool, user: Uuid, version: i32) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET assistant_version = $2 WHERE id = $1")
        .bind(user)
        .bind(version)
        .execute(db)
        .await?;
    Ok(())
}

/// Answers with their date. «Otro» teaches too: what not to confuse.
pub(super) async fn examples(db: &PgPool, user: Uuid) -> anyhow::Result<Vec<Example>> {
    // The most recent ones: a new appliance replaces the previous one.
    let rows: Vec<(DateTime<Utc>, String, Vec<f64>)> = sqlx::query_as(
        "SELECT started_at, label, features FROM (
             SELECT started_at, label, features, row_number() OVER (PARTITION BY label ORDER BY started_at DESC) AS n
             FROM activations WHERE user_id = $1 AND label IS NOT NULL AND NOT cut
         ) t WHERE n <= 20",
    )
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().filter_map(|(t, l, f)| Some((t, l, f.try_into().ok()?))).collect())
}

/// Answers since `from` in one place. They stay locked until the pass ends.
pub(super) async fn labels(
    tx: &mut PgConnection,
    user: Uuid,
    device: Option<Uuid>,
    from: DateTime<Utc>,
) -> sqlx::Result<Labels> {
    let rows: Vec<(DateTime<Utc>, String)> = sqlx::query_as(
        "SELECT started_at, label FROM activations
             WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2 AND started_at >= $3
               AND label IS NOT NULL FOR UPDATE",
    )
    .bind(user)
    .bind(device)
    .bind(from)
    .fetch_all(tx)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Stores a use or updates it. With `review`, also what was thought of the ones already answered.
pub(super) async fn save(
    tx: &mut PgConnection,
    user: Uuid,
    device: Option<Uuid>,
    u: &Use,
    review: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO activations
                     (user_id, device_id, started_at, ended_at, running, cut, wh, heats, features, guesses)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                 ON CONFLICT (user_id, device_id, started_at) DO UPDATE SET
                     ended_at = excluded.ended_at, running = excluded.running, cut = excluded.cut,
                     wh = excluded.wh, heats = excluded.heats, features = excluded.features,
                     guesses = CASE WHEN activations.label IS NULL OR $11 THEN excluded.guesses
                                    ELSE activations.guesses END",
    )
    .bind(user)
    .bind(device)
    .bind(u.started_at)
    .bind(u.ended_at)
    .bind(u.running)
    .bind(u.cut)
    .bind(u.wh)
    .bind(Json(&u.heats))
    .bind(u.features.to_vec())
    .bind(Json(&u.guesses))
    .bind(review)
    .execute(&mut *tx)
    .await?;
    let Some(meal) = &u.meal else { return Ok(()) };
    sqlx::query(
        "UPDATE activations SET label = $5
                 WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2 AND started_at = $3
                   AND label IS NULL AND $4",
    )
    .bind(user)
    .bind(device)
    .bind(u.started_at)
    .bind(meal.answered)
    .bind(&meal.kind)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM activations
                 WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2 AND started_at = ANY($3)",
    )
    .bind(user)
    .bind(device)
    .bind(&meal.pieces)
    .execute(tx)
    .await?;
    Ok(())
}

/// With more readings, a loose stretch may turn out to be part of another. Answered ones aren't deleted.
pub(super) async fn drop_loose(
    tx: &mut PgConnection,
    user: Uuid,
    device: Option<Uuid>,
    trusted: DateTime<Utc>,
    first_reading: DateTime<Utc>,
    uses: &[Use],
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM activations a WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2
               AND started_at >= greatest($3, $4) AND label IS NULL AND started_at <> ALL($5)
               AND NOT EXISTS (SELECT 1 FROM assistant_questions q WHERE q.activation_id = a.id)",
    )
    .bind(user)
    .bind(device)
    .bind(trusted)
    // The readings may start later than the window.
    .bind(first_reading)
    .bind(uses.iter().map(|u| u.started_at).collect::<Vec<_>>())
    .execute(tx)
    .await?;
    Ok(())
}

/// Applies /perfilar to the first use that ends after the announcement.
pub(super) async fn learn_announced(db: &PgPool, user: Uuid, now: DateTime<Utc>) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    let announced: Option<(String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT profile_kind, profile_at FROM users
         WHERE id = $1 AND profile_kind IS NOT NULL AND profile_at IS NOT NULL FOR UPDATE",
    )
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((kind, since)) = announced else { return Ok(()) };
    let done = sqlx::query(
        "UPDATE activations SET label = $2 WHERE id = (
             SELECT a.id FROM activations a LEFT JOIN devices d ON d.id = a.device_id
             WHERE a.user_id = $1 AND a.label IS NULL AND NOT a.running AND a.started_at >= $3
               -- Solo donde está ese aparato: su pinza o, si ninguna lo tiene, el resto de la casa.
               AND CASE WHEN EXISTS (SELECT 1 FROM devices m WHERE m.user_id = $1 AND m.role = 'sub'
                                     AND m.retired_at IS NULL AND $2 = ANY(m.appliances))
                        THEN $2 = ANY(d.appliances) ELSE a.device_id IS NULL END
               -- Un hervidor de por medio no debe servir de ejemplo de lavadora.
               AND ($2 = 'microwave' OR a.wh >= $4)
             ORDER BY a.started_at LIMIT 1)",
    )
    .bind(user)
    .bind(&kind)
    .bind(since - TimeDelta::minutes(5))
    .bind(ASK_WH)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() > 0 || now - since > PROFILE {
        sqlx::query("UPDATE users SET profile_kind = NULL, profile_at = NULL WHERE id = $1")
            .bind(user)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// What a person has confirmed and what is recognized with confidence. Doubtful uses don't count.
pub async fn recognized(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<Known>> {
    let rows: Vec<known::Row> = sqlx::query_as(
        "SELECT coalesce(a.label, a.guesses->0->>0) AS kind,
                lower(d.external_id) || ':' || d.channel AS meter, d.name AS meter_name, a.heats
         FROM activations a LEFT JOIN devices d ON d.id = a.device_id
         WHERE a.user_id = $1 AND a.ended_at > $2 AND a.started_at < $3
           AND CASE WHEN a.label IS NOT NULL THEN a.label <> 'other'
                    ELSE a.guesses->0->>0 <> $4 AND (a.guesses->0->>1)::float8 >= $5 END
         ORDER BY a.started_at",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .bind(classify::UNKNOWN)
    .bind(classify::SURE)
    .fetch_all(db)
    .await?;
    Ok(known::group(rows, from, to))
}

/// Recent uses, from last to first.
pub async fn recent(db: &PgPool, user: Uuid, from: DateTime<Utc>) -> sqlx::Result<Vec<Activation>> {
    sqlx::query_as(
        "SELECT a.id, d.name AS meter, started_at, ended_at, running, cut, wh, heats, guesses, label
         FROM activations a LEFT JOIN devices d ON d.id = a.device_id
         WHERE a.user_id = $1 AND started_at >= $2 ORDER BY started_at DESC LIMIT 200",
    )
    .bind(user)
    .bind(from)
    .fetch_all(db)
    .await
}

/// Every use in a period, also the doubtful ones.
pub async fn during(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> sqlx::Result<Vec<Placed>> {
    sqlx::query_as(
        "SELECT a.device_id, a.id, d.name AS meter, started_at, ended_at, running, cut, wh, heats, guesses, label
         FROM activations a LEFT JOIN devices d ON d.id = a.device_id
         WHERE a.user_id = $1 AND started_at < $3 AND ended_at > $2 ORDER BY started_at",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await
}

/// Accuracy per appliance on what already has an answer: (appliance, right, answered).
pub async fn hits(db: &PgPool, user: Uuid) -> sqlx::Result<Vec<(String, i64, i64)>> {
    sqlx::query_as(
        "SELECT label, count(*) FILTER (WHERE guesses->0->>0 = label), count(*)
         FROM activations WHERE user_id = $1 AND label IS NOT NULL AND label <> 'other'
         GROUP BY label ORDER BY count(*) DESC, label",
    )
    .bind(user)
    .fetch_all(db)
    .await
}

pub async fn progress(db: &PgPool, user: Uuid) -> sqlx::Result<Progress> {
    let (answered, sure, right): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE sure), count(*) FILTER (WHERE sure AND guesses->0->>0 = label)
         FROM (SELECT label, guesses, guesses->0->>0 <> $2 AND (guesses->0->>1)::float8 >= $3 AS sure
               FROM activations WHERE user_id = $1 AND label IS NOT NULL) t",
    )
    .bind(user)
    .bind(UNKNOWN)
    .bind(SURE)
    .fetch_one(db)
    .await?;
    Ok(Progress::new(answered, sure, right))
}

/// Stores what a person says. `None` removes the previous answer.
pub async fn set_label(db: &PgPool, user: Uuid, id: Uuid, label: Option<&str>) -> sqlx::Result<bool> {
    let r = sqlx::query("UPDATE activations SET label = $3 WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user)
        .bind(label)
        .execute(db)
        .await?;
    Ok(r.rows_affected() == 1)
}

/// Who is asked, and where.
#[derive(sqlx::FromRow)]
pub(super) struct Asked {
    pub channel: Uuid,
    pub address: String,
    pub language: Lang,
    pub zone: String,
    pub user_id: Uuid,
}

pub(super) async fn asked(db: &PgPool) -> sqlx::Result<Vec<Asked>> {
    sqlx::query_as(
        "SELECT c.id AS channel, c.address, c.language, u.zone, u.id AS user_id
         FROM users u JOIN notification_channels c ON c.id = u.assistant_channel AND c.user_id = u.id
         WHERE u.assistant_enabled AND c.kind = 'telegram' AND c.verified_at IS NOT NULL",
    )
    .fetch_all(db)
    .await
}

pub(super) async fn questions_since(db: &PgPool, channel: Uuid, from: DateTime<Utc>) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM assistant_questions WHERE channel_id = $1 AND asked_at >= $2")
        .bind(channel)
        .bind(from)
        .fetch_one(db)
        .await
}

/// The use without an answer that consumed the most, if it is worth asking.
pub(super) async fn next_question(
    db: &PgPool,
    user: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<Activation>> {
    sqlx::query_as(
        "SELECT a.id, d.name AS meter, started_at, ended_at, running, cut, wh, heats, guesses, label
             FROM activations a LEFT JOIN devices d ON d.id = a.device_id
             WHERE a.user_id = $1 AND a.label IS NULL AND NOT a.running AND a.wh >= $2
               AND a.ended_at > $3 AND a.ended_at <= $4
               AND NOT EXISTS (SELECT 1 FROM assistant_questions q WHERE q.activation_id = a.id)
               -- De lo que ya se asigna solo, uno de cada diez: así también salen los errores seguros.
               AND (guesses->0->>0 = $5 OR (guesses->0->>1)::float8 < $6 OR abs(hashtext(a.id::text)) % 10 = 0)
             ORDER BY a.wh DESC LIMIT 1",
    )
    .bind(user)
    .bind(ASK_WH)
    .bind(now - EXPIRY)
    .bind(now)
    .bind(UNKNOWN)
    .bind(SURE)
    .fetch_optional(db)
    .await
}

/// Returns whether it is new: each use is only asked about once.
pub(super) async fn save_question(
    db: &PgPool,
    activation: Uuid,
    channel: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let new = sqlx::query(
        "INSERT INTO assistant_questions (activation_id, channel_id, asked_at)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(activation)
    .bind(channel)
    .bind(now)
    .execute(db)
    .await?;
    Ok(new.rows_affected() > 0)
}

/// When it was asked in this chat and whether it already has an answer. Locked until the transaction ends.
pub(super) async fn question(
    tx: &mut PgConnection,
    activation: Uuid,
    chat: &str,
) -> sqlx::Result<Option<(DateTime<Utc>, bool)>> {
    sqlx::query_as(
        "SELECT q.asked_at, q.answered_at IS NOT NULL FROM assistant_questions q
                 JOIN notification_channels c ON c.id = q.channel_id
                 WHERE q.activation_id = $1 AND c.kind = 'telegram' AND c.address = $2
                   AND c.verified_at IS NOT NULL FOR UPDATE OF q",
    )
    .bind(activation)
    .bind(chat)
    .fetch_optional(tx)
    .await
}

/// Start of a use and the account's zone.
pub(super) async fn started(
    tx: &mut PgConnection,
    activation: Uuid,
) -> sqlx::Result<(DateTime<Utc>, String)> {
    sqlx::query_as(
        "SELECT a.started_at, u.zone FROM activations a JOIN users u ON u.id = a.user_id WHERE a.id = $1",
    )
    .bind(activation)
    .fetch_one(tx)
    .await
}

/// Closes the question. Without a label, the person doesn't know.
pub(super) async fn save_answer(
    tx: &mut PgConnection,
    activation: Uuid,
    label: Option<&str>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE assistant_questions SET answered_at = $2 WHERE activation_id = $1")
        .bind(activation)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    if let Some(label) = label {
        sqlx::query("UPDATE activations SET label = $2 WHERE id = $1")
            .bind(activation)
            .bind(label)
            .execute(tx)
            .await?;
    }
    Ok(())
}

/// Waits for the next use of an appliance. Returns whether the chat is the one chosen in Ajustes.
pub(super) async fn announce(db: &PgPool, chat: &str, kind: &str, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE users u SET profile_kind = $2, profile_at = $3 FROM notification_channels c
                 WHERE c.id = u.assistant_channel AND c.kind = 'telegram' AND c.address = $1
                   AND c.verified_at IS NOT NULL AND u.assistant_enabled",
    )
    .bind(chat)
    .bind(kind)
    .bind(now)
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Appliances of the account that uses this chat: the ones it marked and the ones on its clamps.
pub(super) async fn appliances_of(
    db: &PgPool,
    chat: &str,
) -> sqlx::Result<Option<(Vec<String>, Vec<String>)>> {
    let row: Option<(Uuid, Vec<String>)> = sqlx::query_as(
        "SELECT u.id, u.assistant_appliances FROM users u JOIN notification_channels c ON c.id = u.assistant_channel
         WHERE c.kind = 'telegram' AND c.address = $1 AND c.verified_at IS NOT NULL AND u.assistant_enabled",
    )
    .bind(chat)
    .fetch_optional(db)
    .await?;
    let Some((user, owned)) = row else { return Ok(None) };
    let grouped = sqlx::query_scalar(
        "SELECT DISTINCT unnest(appliances) FROM devices WHERE user_id = $1 AND retired_at IS NULL",
    )
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(Some((owned, grouped)))
}

/// Nights already looked at since `from`.
pub(super) async fn fridge_done(db: &PgPool, user: Uuid, from: NaiveDate) -> sqlx::Result<Vec<NaiveDate>> {
    sqlx::query_scalar("SELECT day FROM fridge_days WHERE user_id = $1 AND day >= $2")
        .bind(user)
        .bind(from)
        .fetch_all(db)
        .await
}

/// Uses in the rest of the home that end after `from`.
pub(super) async fn busy(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
) -> sqlx::Result<Vec<(DateTime<Utc>, DateTime<Utc>)>> {
    sqlx::query_as(
        "SELECT started_at, ended_at FROM activations
         WHERE user_id = $1 AND device_id IS NULL AND ended_at > $2",
    )
    .bind(user)
    .bind(from)
    .fetch_all(db)
    .await
}

/// Without watts, the night was looked at and nothing was recognized.
pub(super) async fn save_night(
    db: &PgPool,
    user: Uuid,
    day: NaiveDate,
    watts: Option<f64>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO fridge_days (user_id, day, watts) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
        .bind(user)
        .bind(day)
        .bind(watts)
        .execute(db)
        .await?;
    Ok(())
}

/// Estimated usage of the fridge in each of the `measured` hours.
pub(super) async fn fridge_hours(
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
    let nights: Vec<(NaiveDate, f64)> = sqlx::query_as(
        "SELECT day, watts FROM fridge_days
         WHERE user_id = $1 AND watts IS NOT NULL AND day >= $2 AND day <= $3",
    )
    .bind(user)
    .bind(fridge::first_useful(zone.today(from)))
    .bind(zone.today(to))
    .fetch_all(db)
    .await?;
    if nights.is_empty() {
        return Ok(Hours::new());
    }
    // Old meters have an infinite start date, which doesn't fit in DateTime.
    let meters: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT greatest(created_at, $3), least(coalesce(retired_at, $4), $4) FROM devices
         WHERE user_id = $1 AND role = 'sub' AND $2 = ANY(appliances)
           AND created_at < $4 AND (retired_at IS NULL OR retired_at > $3)",
    )
    .bind(user)
    .bind(fridge::KIND)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?;
    Ok(fridge::hours(&nights.into_iter().collect(), &meters, measured, zone, Utc::now()))
}

/// Appliances recognized by the assistant, with their usage in each hour.
/// `measured` is what each excluded clamp measures; it is used to avoid counting too much.
pub async fn estimates(
    db: &PgPool,
    user: Uuid,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    measured: &[DeviceHour],
) -> anyhow::Result<Vec<(Known, Vec<HourCost>)>> {
    let house = energy::hours(db, user, from, to).await?;
    let recognized = recognized(db, user, from, to).await?;
    let fridge = fridge_hours(db, user, house.iter().map(|h| h.hour), (from, to)).await?;
    if recognized.is_empty() && fridge.is_empty() {
        return Ok(Vec::new());
    }
    let prices = usage::hour_prices(db, user, from, to).await?;
    Ok(estimates::share_out(recognized, fridge, &house, measured, &prices))
}

/// Share of the home's usage known to belong to some appliance, since there are fast readings.
pub async fn identified(db: &PgPool, user: Uuid, now: DateTime<Utc>) -> anyhow::Result<Option<Identified>> {
    let first: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT min(f.taken_at) FROM power_fine f JOIN devices d ON d.id = f.device_id WHERE d.user_id = $1",
    )
    .bind(user)
    .fetch_one(db)
    .await?;
    let Some(from) = first.map(known::hour) else { return Ok(None) };
    let house = energy::hours(db, user, from, now).await?;
    let measured = energy::device_hours(db, user, from, now).await?;
    let detected = estimates(db, user, (from, now), &measured).await?;
    let devices = energy::devices(db, user).await?;
    Ok(Identified::of(from, &house, &measured, &detected, devices))
}
