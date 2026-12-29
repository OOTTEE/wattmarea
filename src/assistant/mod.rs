//! Recognizes appliances by the shape of their consumption and learns from the answers.

pub mod classify;
pub mod detect;
pub mod estimates;
pub mod fridge;
pub mod known;

use std::collections::BTreeMap;

use anyhow::Context;
use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    api::openapi::{Appliance, Guess},
    prices::{Zone, day_bounds},
};
use classify::{Features, LIKELY, SURE, UNKNOWN};
use detect::{Cycle, Heat, Sample};

/// Raise it when changing how it detects or classifies: all the stored readings are reviewed again.
const VERSION: i32 = 1;
/// Readings reviewed on each pass.
const WINDOW: TimeDelta = TimeDelta::hours(24);
/// The first time, all the ones that are kept.
const FIRST_WINDOW: TimeDelta = TimeDelta::days(14);
/// What starts at the edge of the window may come from before: leave it alone. More than `detect::HEAT_GAP`.
const EDGE: TimeDelta = TimeDelta::hours(3);
/// Time without consuming to consider a use finished. If it heats again, it is added to the same one.
const QUIET: TimeDelta = TimeDelta::minutes(20);
/// With the end of the spin in sight, less is enough.
const QUIET_MOTOR: TimeDelta = TimeDelta::minutes(10);
/// After cooling the clothes, what remains are tumbles so that they don't crease.
const QUIET_COOLED: TimeDelta = TimeDelta::minutes(5);
/// They have several heating elements that turn on separately, at once or in turns.
const MANY_PARTS: &[&str] = &["hob", "oven"];
/// While cooking, rings go on and off: with a shorter pause than this it is the same meal.
const COOKING_GAP: TimeDelta = TimeDelta::minutes(10);
/// From here on, a single heating phase may be the first half of a dishwasher cycle.
const HALF_DISHWASHER: f64 = 0.3;
/// Less than this doesn't deserve a line.
const MIN_WH: f64 = 15.0;
/// A missing reading on a clamp is replaced by the previous one for this long.
const HOLD: TimeDelta = TimeDelta::minutes(5);

const MAX_QUESTIONS: i64 = 3;
/// Minimum usage worth bothering someone for.
const ASK_WH: f64 = 100.0;
const ASK_FROM: NaiveTime = NaiveTime::from_hms_opt(9, 0, 0).unwrap();
const ASK_UNTIL: NaiveTime = NaiveTime::from_hms_opt(22, 0, 0).unwrap();
const EXPIRY: TimeDelta = TimeDelta::hours(24);
/// How long to wait for the cycle announced with /perfilar.
const PROFILE: TimeDelta = TimeDelta::hours(6);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, ToSchema)]
#[schema(as = Heat)]
pub struct Span {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub watts: f64,
    /// Motor after heating, not a heating phase.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub motor: bool,
}

pub type Guesses = Vec<(String, f64)>;

#[derive(Debug, Clone, sqlx::FromRow, Serialize, ToSchema)]
pub struct Activation {
    pub id: Uuid,
    /// Clamp where it was seen, if it isn't the main one.
    pub meter: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub running: bool,
    pub cut: bool,
    pub wh: f64,
    #[schema(value_type = Vec<Span>)]
    pub heats: Json<Vec<Span>>,
    /// From most to least likely.
    #[schema(value_type = Vec<(Guess, f64)>)]
    pub guesses: Json<Guesses>,
    /// What a person said.
    #[schema(value_type = Option<Appliance>)]
    pub label: Option<String>,
}

impl Activation {
    /// The most likely one, not counting "unknown" if it doesn't reach likely.
    pub fn best(&self) -> Option<(&str, f64)> {
        self.guesses.first().filter(|g| g.0 != UNKNOWN && g.1 >= LIKELY).map(|g| (g.0.as_str(), g.1))
    }
}

/// An appliance's name in Spanish.
pub fn name(kind: &str) -> &'static str {
    match kind {
        "washer" => "Lavadora",
        "dryer" => "Secadora",
        "dishwasher" => "Lavavajillas",
        "oven" => "Horno",
        "hob" => "Vitro o inducción",
        "microwave" => "Microondas",
        "hair_dryer" => "Secador de pelo",
        "fridge" => "Nevera",
        "water_heater" => "Termo",
        "air" => "Aire o calefacción",
        _ => "Otro",
    }
}

/// What can be answered.
pub fn is_label(kind: &str) -> bool {
    kind == "other" || classify::kinds().any(|k| k == kind)
}

/// Power of a place with several appliances to recognize.
struct Signal {
    device: Option<Uuid>,
    candidates: Vec<&'static str>,
    samples: Vec<Sample>,
}

#[derive(sqlx::FromRow)]
struct Meter {
    id: Uuid,
    main: bool,
    appliances: Vec<String>,
    created_at: DateTime<Utc>,
    retired_at: Option<DateTime<Utc>>,
}

async fn signals(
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

/// Separates the home, minus what other clamps measure, from each clamp with several appliances.
fn split(meters: &[Meter], owned: &[String], rows: &[(DateTime<Utc>, Uuid, f32)]) -> Vec<Signal> {
    let live = |m: &Meter, at| m.created_at <= at && m.retired_at.is_none_or(|r| r > at);
    let now = |m: &&Meter| m.retired_at.is_none();
    let elsewhere =
        |kind: &str| meters.iter().filter(now).any(|m| !m.main && m.appliances.iter().any(|a| a == kind));
    let mut house = Signal {
        device: None,
        candidates: classify::kinds()
            .filter(|k| !elsewhere(k) && (owned.is_empty() || owned.iter().any(|o| o == k)))
            .collect(),
        samples: Vec::new(),
    };
    // With a single appliance there is nothing to guess: it is already seen separately.
    let mut groups: Vec<Signal> = meters
        .iter()
        .filter(|m| !m.main && m.appliances.len() > 1)
        .map(|m| Signal {
            device: Some(m.id),
            candidates: classify::kinds().filter(|k| m.appliances.iter().any(|a| a == k)).collect(),
            samples: Vec::new(),
        })
        .collect();

    let mut last: BTreeMap<Uuid, (DateTime<Utc>, f64)> = BTreeMap::new();
    for chunk in rows.chunk_by(|a, b| a.0 == b.0) {
        let at = chunk[0].0;
        for (_, id, w) in chunk {
            // Negative: a reversed clamp. It doesn't subtract usage from the home.
            last.insert(*id, (at, f64::from(*w).max(0.0)));
            if let Some(g) = groups.iter_mut().find(|g| g.device == Some(*id)) {
                g.samples.push(Sample { at, watts: f64::from(*w).max(0.0) });
            }
        }
        // Every one that adds up must have responded; otherwise the total would seem to drop.
        if meters.iter().any(|m| m.main && live(m, at) && last.get(&m.id).is_none_or(|l| l.0 != at)) {
            continue;
        }
        let mut watts = 0.0;
        for m in meters.iter().filter(|m| live(m, at)) {
            if let Some((_, w)) = last.get(&m.id).filter(|l| at - l.0 <= HOLD) {
                watts += if m.main { *w } else { -w };
            }
        }
        if meters.iter().any(|m| m.main && live(m, at)) {
            house.samples.push(Sample { at, watts: watts.max(0.0) });
        }
    }
    groups.push(house);
    groups
}

/// Finds new uses and updates the recent ones, in accounts with the assistant turned on.
pub async fn detect(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let users: Vec<(Uuid, Vec<String>)> =
        sqlx::query_as("SELECT id, assistant_appliances FROM users WHERE assistant_enabled")
            .fetch_all(&s.db)
            .await?;
    for (user, owned) in users {
        if let Err(e) = detect_user(&s.db, user, &owned, now).await {
            tracing::error!(%user, error = format!("{e:#}"), "could not look for appliances");
        }
    }
    Ok(())
}

/// Time without consuming until a use is considered finished.
fn patience(c: &Cycle, guesses: &Guesses) -> TimeDelta {
    let half = c.heats.len() == 1 && guesses.iter().any(|g| g.0 == "dishwasher" && g.1 >= HALF_DISHWASHER);
    if c.motor.is_some() {
        QUIET_MOTOR
    } else if c.cooled {
        QUIET_COOLED
    } else if half {
        detect::HEAT_GAP
    } else {
        QUIET
    }
}

/// A use with its probabilities and the starts of the pieces it has absorbed.
struct Found {
    cycle: Cycle,
    guesses: Guesses,
    absorbed: Vec<DateTime<Utc>>,
}

/// The most likely of the known ones, even if only slightly.
fn top(guesses: &Guesses) -> Option<&str> {
    guesses.iter().find(|g| g.0 != UNKNOWN).map(|g| g.0.as_str())
}

/// Another oven element, even if on its own it looks like a microwave: it is within its use and pulses
/// several times or changes just when the oven does. A microwave at the same time does neither.
fn is_element(c: &Cycle, oven: &[Cycle]) -> bool {
    let start = oven.iter().map(Cycle::start).min();
    let end = oven.iter().map(Cycle::end).max();
    if start.is_none_or(|s| c.start() < s) || end.is_none_or(|e| c.end() > e) {
        return false;
    }
    let near = |t: DateTime<Utc>| {
        let mut edges = oven.iter().flat_map(|o| &o.heats).flat_map(|h| [h.from, h.to]);
        edges.any(|e| (e - t).abs() <= TimeDelta::seconds(10))
    };
    c.heats.len() > 1 || near(c.start()) || near(c.end())
}

/// Joins the parts of a single use of the hob or the oven (`kind`): at once or almost in a row. What a
/// person answered wins, and at least one has to be clearly that appliance.
fn join_cooking(
    kind: &str,
    list: Vec<Found>,
    labels: &BTreeMap<DateTime<Utc>, String>,
    classify: impl Fn(&Cycle) -> Guesses,
) -> Vec<Found> {
    let label = |f: &Found| labels.get(&f.cycle.start()).map(String::as_str);
    let share = |g: &Guesses| g.iter().find(|g| g.0 == kind).map_or(0.0, |g| g.1);
    let (mut fires, mut out): (Vec<Found>, Vec<Found>) = list.into_iter().partition(|f| match label(f) {
        Some(l) => l == kind,
        None => top(&f.guesses) == Some(kind),
    });
    fires.sort_by_key(|f| f.cycle.start());
    let mut meals: Vec<(DateTime<Utc>, Vec<Found>)> = Vec::new();
    for f in fires {
        let end = f.cycle.end();
        match meals.last_mut() {
            Some((until, meal)) if f.cycle.start() - *until <= COOKING_GAP => {
                *until = end.max(*until);
                meal.push(f);
            }
            _ => meals.push((end, vec![f])),
        }
    }
    for (_, mut meal) in meals {
        if kind == "oven" && meal.iter().any(|f| label(f).is_some() || share(&f.guesses) >= LIKELY) {
            let main: Vec<Cycle> = meal.iter().map(|f| f.cycle.clone()).collect();
            let (parts, rest) =
                out.into_iter().partition(|f| label(f).is_none() && is_element(&f.cycle, &main));
            out = rest;
            meal.extend::<Vec<Found>>(parts);
            meal.sort_by_key(|f| f.cycle.start());
        }
        if meal.len() == 1 || !meal.iter().any(|f| label(f).is_some() || share(&f.guesses) >= LIKELY) {
            out.extend(meal);
            continue;
        }
        let absorbed = meal[1..].iter().map(|f| f.cycle.start()).collect();
        let best = meal.iter().map(|f| &f.guesses).max_by(|a, b| share(a).total_cmp(&share(b)));
        let best = best.expect("there are at least two").clone();
        let cycle = detect::join(meal.into_iter().map(|f| f.cycle).collect());
        // Whole, it looks more like the examples, which are also whole uses.
        let whole = classify(&cycle);
        let better = top(&whole) == Some(kind) && share(&whole) >= share(&best);
        let guesses = if better { whole } else { best };
        out.push(Found { cycle, guesses, absorbed });
    }
    out
}

/// Answers with their date. «Otro» teaches too: what not to confuse.
async fn examples(db: &PgPool, user: Uuid) -> anyhow::Result<Vec<(DateTime<Utc>, String, Features)>> {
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

async fn detect_user(db: &PgPool, user: Uuid, owned: &[String], now: DateTime<Utc>) -> anyhow::Result<()> {
    let known: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM activations WHERE user_id = $1)")
        .bind(user)
        .fetch_one(db)
        .await?;
    let version: i32 = sqlx::query_scalar("SELECT assistant_version FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(db)
        .await?;
    if version < VERSION {
        // The first round joins loose pieces that served as examples; the second no longer uses them.
        for _ in 0..2 {
            look(db, user, owned, now, known, true).await?;
        }
        sqlx::query("UPDATE users SET assistant_version = $2 WHERE id = $1")
            .bind(user)
            .bind(VERSION)
            .execute(db)
            .await?;
    } else {
        look(db, user, owned, now, known, false).await?;
    }
    learn_announced(db, user, now).await
}

/// One pass. With `review` it looks at all the stored readings and also redoes what was thought of the
/// uses already answered, only with the answers before each one: that is how accuracy is measured.
async fn look(
    db: &PgPool,
    user: Uuid,
    owned: &[String],
    now: DateTime<Utc>,
    known: bool,
    review: bool,
) -> anyhow::Result<()> {
    let from = now - if known && !review { WINDOW } else { FIRST_WINDOW };
    let trusted = if known { from + EDGE } else { from };
    let examples = examples(db, user).await?;
    for sig in signals(db, user, owned, from).await? {
        let Some(last) = sig.samples.last().map(|x| x.at) else { continue };
        let heats = detect::heats(&sig.samples);
        // On an appliance clamp, what uses little is also one of them.
        let quiet = if sig.device.is_some() { detect::quiet_runs(&sig.samples, &heats) } else { Vec::new() };
        let mut tx = db.begin().await?;
        let labels: BTreeMap<DateTime<Utc>, String> = sqlx::query_as::<_, (DateTime<Utc>, String)>(
            "SELECT started_at, label FROM activations
             WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2 AND started_at >= $3
               AND label IS NOT NULL FOR UPDATE",
        )
        .bind(user)
        .bind(sig.device)
        .bind(from)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        let guess = |c: &Cycle| {
            let x = classify::features(c, detect::motion(&sig.samples, c));
            let past = labels.contains_key(&c.start());
            let usable: Vec<_> = examples
                .iter()
                .filter(|e| !past || e.0 < c.start())
                .map(|(_, label, x)| (label.clone(), *x))
                .collect();
            classify::classify(&x, &sig.candidates, &usable, c.cut(), c.cooled)
        };
        let mut found: Vec<Found> = detect::cycles(heats, &sig.samples)
            .into_iter()
            .chain(quiet)
            .filter(|c| c.wh() >= MIN_WH)
            .map(|c| {
                let guesses = guess(&c);
                Found { cycle: c, guesses, absorbed: Vec::new() }
            })
            .collect();
        // Join first and discard the edge afterwards: the other way around, a meal split by it would be repeated.
        for kind in MANY_PARTS {
            found = join_cooking(kind, found, &labels, guess);
        }
        found.retain(|f| f.cycle.start() >= trusted);
        for Found { cycle: c, guesses, absorbed } in &mut found {
            let x = classify::features(c, detect::motion(&sig.samples, c));
            if guesses[0].0 == "washer" && !c.open() {
                c.motor = detect::motor(&sig.samples, c.heat_end());
            }
            let span = |h: &Heat, motor| Span { from: h.from, to: h.to, watts: h.watts, motor };
            let heats: Vec<Span> =
                c.heats.iter().map(|h| span(h, false)).chain(c.motor.iter().map(|m| span(m, true))).collect();
            let wh: f64 = heats.iter().map(|h| h.watts * (h.to - h.from).as_seconds_f64() / 3600.0).sum();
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
            .bind(sig.device)
            .bind(c.start())
            .bind(c.end())
            .bind(c.open() || last - c.end() < patience(c, guesses))
            .bind(c.cut())
            .bind(wh)
            .bind(Json(heats))
            .bind(x.to_vec())
            .bind(Json(&*guesses))
            .bind(review)
            .execute(&mut *tx)
            .await?;
            let kind = match labels.get(&c.start()) {
                Some(l) => Some(l.as_str()),
                None if !absorbed.is_empty() || guesses[0].1 >= LIKELY => top(guesses),
                None => None,
            };
            let Some(kind) = kind.filter(|k| MANY_PARTS.contains(k)) else { continue };
            // Pieces of the same meal that were stored separately. The cleanup below doesn't delete what was
            // answered, and it would count twice: its answer moves to the whole meal.
            let inside: Vec<_> = labels
                .iter()
                .filter(|(t, l)| **t > c.start() && **t <= c.end() && *l == kind)
                .map(|(t, _)| *t)
                .collect();
            sqlx::query(
                "UPDATE activations SET label = $5
                 WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2 AND started_at = $3
                   AND label IS NULL AND $4",
            )
            .bind(user)
            .bind(sig.device)
            .bind(c.start())
            .bind(!inside.is_empty())
            .bind(kind)
            .execute(&mut *tx)
            .await?;
            absorbed.extend(inside);
            sqlx::query(
                "DELETE FROM activations
                 WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2 AND started_at = ANY($3)",
            )
            .bind(user)
            .bind(sig.device)
            .bind(&*absorbed)
            .execute(&mut *tx)
            .await?;
        }
        // With more readings, a loose stretch may turn out to be part of another. Answered ones aren't deleted.
        sqlx::query(
            "DELETE FROM activations a WHERE user_id = $1 AND device_id IS NOT DISTINCT FROM $2
               AND started_at >= greatest($3, $4) AND label IS NULL AND started_at <> ALL($5)
               AND NOT EXISTS (SELECT 1 FROM assistant_questions q WHERE q.activation_id = a.id)",
        )
        .bind(user)
        .bind(sig.device)
        .bind(trusted)
        // The readings may start later than the window.
        .bind(sig.samples[0].at)
        .bind(found.iter().map(|f| f.cycle.start()).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Applies /perfilar to the first use that ends after the announcement.
async fn learn_announced(db: &PgPool, user: Uuid, now: DateTime<Utc>) -> anyhow::Result<()> {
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

/// Answers and assignments needed to trust it.
const READY_ANSWERS: i64 = 20;
const READY_SURE: i64 = 5;

/// How much is left before it stops being in testing.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = AssistantProgress)]
pub struct Progress {
    pub answered: i64,
    pub answered_needed: i64,
    /// Of the answered ones, those that would have been assigned automatically, and how many were right.
    pub sure: i64,
    pub sure_right: i64,
    pub sure_needed: i64,
    pub ready: bool,
}

impl Progress {
    fn new(answered: i64, sure: i64, sure_right: i64) -> Self {
        let ready = answered >= READY_ANSWERS && sure >= READY_SURE && sure_right * 10 >= sure * 9;
        Self { answered, answered_needed: READY_ANSWERS, sure, sure_right, sure_needed: READY_SURE, ready }
    }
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

#[derive(sqlx::FromRow)]
struct Asked {
    channel: Uuid,
    address: String,
    zone: String,
    user_id: Uuid,
}

/// Asks on Telegram what used the most, with a daily limit and without disturbing at night.
pub async fn ask(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let Some(tg) = &s.notifiers.telegram else { return Ok(()) };
    let people: Vec<Asked> = sqlx::query_as(
        "SELECT c.id AS channel, c.address, u.zone, u.id AS user_id
         FROM users u JOIN notification_channels c ON c.id = u.assistant_channel AND c.user_id = u.id
         WHERE u.assistant_enabled AND c.kind = 'telegram' AND c.verified_at IS NOT NULL",
    )
    .fetch_all(&s.db)
    .await?;
    for p in people {
        let zone = crate::account::zone_of(&p.zone);
        let time = now.with_timezone(&zone.tz).time();
        if time < ASK_FROM || time >= ASK_UNTIL {
            continue;
        }
        let asked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM assistant_questions WHERE channel_id = $1 AND asked_at >= $2",
        )
        .bind(p.channel)
        .bind(day_bounds(zone.today(now), zone.tz).0)
        .fetch_one(&s.db)
        .await?;
        if asked >= MAX_QUESTIONS {
            continue;
        }
        let next: Option<Activation> = sqlx::query_as(
            "SELECT a.id, d.name AS meter, started_at, ended_at, running, cut, wh, heats, guesses, label
             FROM activations a LEFT JOIN devices d ON d.id = a.device_id
             WHERE a.user_id = $1 AND a.label IS NULL AND NOT a.running AND a.wh >= $2
               AND a.ended_at > $3 AND a.ended_at <= $4
               AND NOT EXISTS (SELECT 1 FROM assistant_questions q WHERE q.activation_id = a.id)
               -- De lo que ya se asigna solo, uno de cada diez: así también salen los errores seguros.
               AND (guesses->0->>0 = $5 OR (guesses->0->>1)::float8 < $6 OR abs(hashtext(a.id::text)) % 10 = 0)
             ORDER BY a.wh DESC LIMIT 1",
        )
        .bind(p.user_id)
        .bind(ASK_WH)
        .bind(now - EXPIRY)
        .bind(now)
        .bind(UNKNOWN)
        .bind(SURE)
        .fetch_optional(&s.db)
        .await?;
        let Some(a) = next else { continue };
        // Recorded before sending: a partial failure must not repeat the question endlessly.
        let new = sqlx::query(
            "INSERT INTO assistant_questions (activation_id, channel_id, asked_at)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(a.id)
        .bind(p.channel)
        .bind(now)
        .execute(&s.db)
        .await?;
        if new.rows_affected() == 0 {
            continue;
        }
        if let Err(e) = tg.ask(&p.address, &question(&a, zone, now), &buttons(&a)).await {
            tracing::warn!(error = format!("{e:#}"), "could not ask about an appliance");
        }
    }
    Ok(())
}

/// «2 veces, 15 min en total, a unos 2.050 W»
pub fn describe(a: &Activation) -> String {
    let secs = |h: &Span| (h.to - h.from).num_seconds();
    let heats: Vec<&Span> = a.heats.iter().filter(|h| !h.motor).collect();
    let total: i64 = heats.iter().map(|h| secs(h)).sum();
    let watts = heats.iter().map(|h| h.watts * secs(h) as f64).sum::<f64>() / total.max(1) as f64;
    let minutes = |secs: i64| match (secs + 30) / 60 {
        0 => "menos de 1 min".to_owned(),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    };
    let long = minutes(total);
    // Rounded to 50 W: more detail doesn't help to remember what it was.
    let watts = (watts / 50.0).round() * 50.0;
    let text = match heats.len() {
        1 => format!("{long} a unos {watts:.0} W"),
        n => format!("{n} veces, {long} en total, a unos {watts:.0} W"),
    };
    match a.heats.iter().find(|h| h.motor) {
        Some(m) => format!("{text}, y {} más de motor", minutes(secs(m))),
        None => text,
    }
}

fn question(a: &Activation, zone: &Zone, now: DateTime<Utc>) -> String {
    let start = a.started_at.with_timezone(&zone.tz);
    let when = if start.date_naive() == zone.today(now) { "Hoy" } else { "Ayer" };
    let place = a.meter.as_ref().map(|m| format!(" en «{m}»")).unwrap_or_default();
    let guess = a.best().map(|(k, p)| format!("\n\nCreo que era: {} ({:.0} %).", name(k), p * 100.0));
    format!(
        "{when} a las {} se encendió algo{place}: {}.{}\n\n¿Qué era?",
        start.format("%H:%M"),
        describe(a),
        guess.unwrap_or_default()
    )
}

/// The three most likely and the rest of the list behind «Otro».
fn buttons(a: &Activation) -> Vec<(String, String)> {
    let data = |k: &str| format!("a:{}:{k}", a.id);
    let mut out: Vec<_> = a
        .guesses
        .iter()
        .filter(|g| g.0 != UNKNOWN)
        .take(3)
        .map(|g| (name(&g.0).to_owned(), data(&g.0)))
        .collect();
    out.push(("Otro…".into(), data("more")));
    out.push(("No lo sé".into(), data("skip")));
    out
}

/// Every appliance: it may be one that isn't marked in Ajustes.
fn all_buttons(id: Uuid) -> Vec<(String, String)> {
    let data = |k: &str| format!("a:{id}:{k}");
    let mut out: Vec<_> = classify::kinds().map(|k| (name(k).to_owned(), data(k))).collect();
    out.push(("Ninguno de estos".into(), data("other")));
    out.push(("No lo sé".into(), data("skip")));
    out
}

/// What replaces a message when one of its buttons is pressed.
#[derive(Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    pub buttons: Vec<(String, String)>,
}

impl From<String> for Reply {
    fn from(text: String) -> Self {
        Self { text, buttons: Vec::new() }
    }
}

/// Handles a button. Returns what replaces the question, or `None` if it isn't for this chat.
pub async fn press(
    s: &AppState,
    chat: &str,
    data: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<Reply>> {
    let mut parts = data.split(':');
    let (what, arg, kind) = (parts.next(), parts.next(), parts.next());
    match (what, arg, kind) {
        (Some("a"), Some(id), Some(kind)) if matches!(kind, "skip" | "more") || is_label(kind) => {
            let Ok(id) = id.parse::<Uuid>() else { return Ok(None) };
            let mut tx = s.db.begin().await?;
            // Only the answer from the chat that was asked counts, and only once.
            let row: Option<(DateTime<Utc>, bool)> = sqlx::query_as(
                "SELECT q.asked_at, q.answered_at IS NOT NULL FROM assistant_questions q
                 JOIN notification_channels c ON c.id = q.channel_id
                 WHERE q.activation_id = $1 AND c.kind = 'telegram' AND c.address = $2
                   AND c.verified_at IS NOT NULL FOR UPDATE OF q",
            )
            .bind(id)
            .bind(chat)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((asked, answered)) = row else { return Ok(None) };
            if answered {
                return Ok(Some(String::from("Ya estaba respondida. Puedes corregirla en la web.").into()));
            }
            if now - asked > EXPIRY {
                return Ok(Some(
                    String::from("Esta pregunta ha caducado. Puedes responderla en la web.").into(),
                ));
            }
            let (started, zone): (DateTime<Utc>, String) = sqlx::query_as(
                "SELECT a.started_at, u.zone FROM activations a JOIN users u ON u.id = a.user_id WHERE a.id = $1",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            let hour = started.with_timezone(&crate::account::zone_of(&zone).tz).format("%H:%M");
            if kind == "more" {
                return Ok(Some(Reply {
                    text: format!("¿Qué era lo de las {hour}?"),
                    buttons: all_buttons(id),
                }));
            }
            sqlx::query("UPDATE assistant_questions SET answered_at = $2 WHERE activation_id = $1")
                .bind(id)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            if kind != "skip" {
                sqlx::query("UPDATE activations SET label = $2 WHERE id = $1")
                    .bind(id)
                    .bind(kind)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(Some(
                match kind {
                    "skip" => format!("Lo de las {hour} queda sin identificar."),
                    "other" => format!("Anotado: lo de las {hour} era otro aparato."),
                    k => format!(
                        "Anotado: lo de las {hour} era {}. Lo usaré como ejemplo.",
                        name(k).to_lowercase()
                    ),
                }
                .into(),
            ))
        }
        (Some("p"), Some(kind), None) if is_label(kind) && kind != "other" => {
            let done = sqlx::query(
                "UPDATE users u SET profile_kind = $2, profile_at = $3 FROM notification_channels c
                 WHERE c.id = u.assistant_channel AND c.kind = 'telegram' AND c.address = $1
                   AND c.verified_at IS NOT NULL AND u.assistant_enabled",
            )
            .bind(chat)
            .bind(kind)
            .bind(now)
            .execute(&s.db)
            .await?;
            Ok((done.rows_affected() == 1).then(|| {
                format!(
                    "Enciende ahora: {}. Usaré el siguiente ciclo como ejemplo. Evita encender otra cosa potente \
                     mientras tanto. Si no lo veo en 6 horas, lo olvido.",
                    name(kind).to_lowercase()
                )
                .into()
            }))
        }
        _ => Ok(None),
    }
}

/// Appliances that can be announced with /perfilar. `None` if the chat isn't the one chosen in Ajustes.
pub async fn profile_menu(db: &PgPool, chat: &str) -> anyhow::Result<Option<Vec<(String, String)>>> {
    let row: Option<(Uuid, Vec<String>)> = sqlx::query_as(
        "SELECT u.id, u.assistant_appliances FROM users u JOIN notification_channels c ON c.id = u.assistant_channel
         WHERE c.kind = 'telegram' AND c.address = $1 AND c.verified_at IS NOT NULL AND u.assistant_enabled",
    )
    .bind(chat)
    .fetch_optional(db)
    .await?;
    let Some((user, owned)) = row else { return Ok(None) };
    let grouped: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT unnest(appliances) FROM devices WHERE user_id = $1 AND retired_at IS NULL",
    )
    .bind(user)
    .fetch_all(db)
    .await?;
    let has = |k: &str| owned.is_empty() || owned.iter().chain(&grouped).any(|o| o == k);
    Ok(Some(classify::kinds().filter(|k| has(k)).map(|k| (name(k).into(), format!("p:{k}"))).collect()))
}

/// Settings the web app accepts.
pub fn check_owned(list: &[String]) -> anyhow::Result<()> {
    list.iter().all(|k| classify::kinds().any(|x| x == k)).then_some(()).context("Ese aparato no existe.")
}
