//! Recognizes appliances by the shape of their consumption and learns from the answers.

pub mod classify;
pub mod detect;
pub mod estimates;
pub mod fridge;
pub mod known;
mod long;
mod run;
mod store;

use std::collections::BTreeMap;

use anyhow::Context;
use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    lang::{Lang, say},
    prices::Zone,
    schema::{Appliance, Guess},
};
use classify::{Features, LIKELY, UNKNOWN};
use detect::{Cycle, Heat, Sample};
pub use run::{ask, detect, estimate_fridge, press, profile_menu};
pub use store::{during, estimates, hits, identified, progress, recent, recognized, set_label};

/// Raise it when changing how it detects or classifies: all the stored readings are reviewed again.
const VERSION: i32 = 2;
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

/// A use and the clamp it was seen in. Without it, in the rest of the home.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Placed {
    pub device_id: Option<Uuid>,
    #[sqlx(flatten)]
    pub activation: Activation,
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
        long::KIND => "Ordenador",
        _ => "Otro",
    }
}

/// How an appliance is called in the messages.
fn called(kind: &str, lang: Lang) -> String {
    lang.text(name(kind)).into_owned()
}

/// What can be answered.
pub fn is_label(kind: &str) -> bool {
    kind == "other" || classify::kinds().any(|k| k == kind)
}

/// Whether to look for an appliance given the ones marked in Ajustes. With none marked, all of them except
/// the computer: other things have its shape, so it is only looked for where there is one.
fn has(owned: &[String], kind: &str) -> bool {
    if owned.is_empty() { kind != long::KIND } else { owned.iter().any(|o| o == kind) }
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

/// Separates the home, minus what other clamps measure, from each clamp with several appliances.
fn split(meters: &[Meter], owned: &[String], rows: &[(DateTime<Utc>, Uuid, f32)]) -> Vec<Signal> {
    let live = |m: &Meter, at| m.created_at <= at && m.retired_at.is_none_or(|r| r > at);
    let now = |m: &&Meter| m.retired_at.is_none();
    let elsewhere =
        |kind: &str| meters.iter().filter(now).any(|m| !m.main && m.appliances.iter().any(|a| a == kind));
    let mut house = Signal {
        device: None,
        candidates: classify::kinds().filter(|k| !elsewhere(k) && has(owned, k)).collect(),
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
    labels: &Labels,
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

/// Answers of a place, by the start of the use.
type Labels = BTreeMap<DateTime<Utc>, String>;
/// Start of an answered use, its answer and its shape.
type Example = (DateTime<Utc>, String, Features);

/// What a pass decides about a use, ready to be stored.
struct Use {
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    running: bool,
    cut: bool,
    wh: f64,
    heats: Vec<Span>,
    features: Features,
    guesses: Guesses,
    meal: Option<Meal>,
}

/// Pieces of the same meal that were stored separately and are now part of a use.
struct Meal {
    kind: String,
    /// Some piece had an answer: it moves to the whole meal, or it would count twice.
    answered: bool,
    pieces: Vec<DateTime<Utc>>,
}

/// Everything that heats or moves in a place and deserves a line.
fn cycles(sig: &Signal) -> Vec<Cycle> {
    let heats = detect::heats(&sig.samples);
    // On an appliance clamp, what uses little is also one of them.
    let quiet = if sig.device.is_some() { detect::quiet_runs(&sig.samples, &heats) } else { Vec::new() };
    let mut all: Vec<Cycle> = detect::cycles(heats, &sig.samples).into_iter().chain(quiet).collect();
    if sig.device.is_none() && sig.candidates.contains(&long::KIND) {
        all = long::add(all, long::runs(&sig.samples));
    }
    all.retain(|c| c.wh() >= MIN_WH);
    all
}

/// Gives a name to the cycles of a place. What starts before `trusted` is left alone.
fn recognize(
    sig: &Signal,
    cycles: Vec<Cycle>,
    labels: &Labels,
    examples: &[Example],
    trusted: DateTime<Utc>,
) -> Vec<Use> {
    let Some(last) = sig.samples.last().map(|x| x.at) else { return Vec::new() };
    let guess = |c: &Cycle| {
        let x = classify::features(c, detect::motion(&sig.samples, c));
        let past = labels.contains_key(&c.start());
        let usable: Vec<_> = examples
            .iter()
            .filter(|e| !past || e.0 < c.start())
            .map(|(_, label, x)| (label.clone(), *x))
            .collect();
        let mut candidates = sig.candidates.clone();
        candidates.retain(|k| *k != long::KIND || long::fits(c, sig.device.is_some()));
        classify::classify(&x, &candidates, &usable, c.cut(), c.cooled)
    };
    let mut found: Vec<Found> = cycles
        .into_iter()
        .map(|c| {
            let guesses = guess(&c);
            Found { cycle: c, guesses, absorbed: Vec::new() }
        })
        .collect();
    // Join first and discard the edge afterwards: the other way around, a meal split by it would be repeated.
    for kind in MANY_PARTS {
        found = join_cooking(kind, found, labels, guess);
    }
    found.retain(|f| f.cycle.start() >= trusted);
    found.into_iter().map(|f| finish(f, sig, labels, last)).collect()
}

/// Works out what is stored of a use. `last` is the latest reading.
fn finish(f: Found, sig: &Signal, labels: &Labels, last: DateTime<Utc>) -> Use {
    let Found { cycle: mut c, guesses, absorbed: mut pieces } = f;
    let features = classify::features(&c, detect::motion(&sig.samples, &c));
    if guesses[0].0 == "washer" && !c.open() {
        c.motor = detect::motor(&sig.samples, c.heat_end());
    }
    let span = |h: &Heat, motor| Span { from: h.from, to: h.to, watts: h.watts, motor };
    let heats: Vec<Span> =
        c.heats.iter().map(|h| span(h, false)).chain(c.motor.iter().map(|m| span(m, true))).collect();
    let kind = match labels.get(&c.start()) {
        Some(l) => Some(l.as_str()),
        None if !pieces.is_empty() || guesses[0].1 >= LIKELY => top(&guesses),
        None => None,
    };
    let meal = kind.filter(|k| MANY_PARTS.contains(k)).map(|kind| {
        // The cleanup doesn't delete what was answered.
        let inside = labels.iter().filter(|(t, l)| **t > c.start() && **t <= c.end() && *l == kind);
        let before = pieces.len();
        pieces.extend(inside.map(|(t, _)| *t));
        Meal { kind: kind.to_owned(), answered: pieces.len() > before, pieces }
    });
    Use {
        started_at: c.start(),
        ended_at: c.end(),
        running: c.open() || last - c.end() < patience(&c, &guesses),
        cut: c.cut(),
        wh: heats.iter().map(|h| h.watts * (h.to - h.from).as_seconds_f64() / 3600.0).sum(),
        heats,
        features,
        meal,
        guesses,
    }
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

/// «2 veces, 15 min en total, a unos 2.050 W»
fn describe(a: &Activation, lang: Lang) -> String {
    let secs = |h: &Span| (h.to - h.from).num_seconds();
    let heats: Vec<&Span> = a.heats.iter().filter(|h| !h.motor).collect();
    let total: i64 = heats.iter().map(|h| secs(h)).sum();
    let watts = heats.iter().map(|h| h.watts * secs(h) as f64).sum::<f64>() / total.max(1) as f64;
    let minutes = |secs: i64| match (secs + 30) / 60 {
        0 => say!(lang, "menos de 1 min", "less than 1 min"),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    };
    let long = minutes(total);
    // Rounded to 50 W: more detail doesn't help to remember what it was.
    let watts = (watts / 50.0).round() * 50.0;
    let text = match heats.len() {
        1 => say!(lang, "{long} a unos {watts:.0} W", "{long} at about {watts:.0} W"),
        n => say!(
            lang,
            "{n} veces, {long} en total, a unos {watts:.0} W",
            "{n} times, {long} in total, at about {watts:.0} W"
        ),
    };
    match a.heats.iter().find(|h| h.motor) {
        Some(m) => say!(lang, "{text}, y {} más de motor", "{text}, and {} more of motor", minutes(secs(m))),
        None => text,
    }
}

fn question(a: &Activation, zone: &Zone, now: DateTime<Utc>, lang: Lang) -> String {
    let start = a.started_at.with_timezone(&zone.tz);
    let when = if start.date_naive() == zone.today(now) {
        say!(lang, "Hoy", "Today")
    } else {
        say!(lang, "Ayer", "Yesterday")
    };
    let place = a.meter.as_ref().map(|m| say!(lang, " en «{m}»", " on “{m}”")).unwrap_or_default();
    let guess = a.best().map(|(k, p)| {
        say!(
            lang,
            "\n\nCreo que era: {} ({:.0} %).",
            "\n\nI think it was: {} ({:.0}%).",
            called(k, lang),
            p * 100.0
        )
    });
    say!(
        lang,
        "{when} a las {} se encendió algo{place}: {}.{}\n\n¿Qué era?",
        "{when} at {} something turned on{place}: {}.{}\n\nWhat was it?",
        start.format("%H:%M"),
        describe(a, lang),
        guess.unwrap_or_default()
    )
}

/// The three most likely and the rest of the list behind «Otro».
fn buttons(a: &Activation, lang: Lang) -> Vec<(String, String)> {
    let data = |k: &str| format!("a:{}:{k}", a.id);
    let mut out: Vec<_> = a
        .guesses
        .iter()
        .filter(|g| g.0 != UNKNOWN)
        .take(3)
        .map(|g| (called(&g.0, lang), data(&g.0)))
        .collect();
    out.push((say!(lang, "Otro…", "Other…"), data("more")));
    out.push((say!(lang, "No lo sé", "I don't know"), data("skip")));
    out
}

/// Every appliance: it may be one that isn't marked in Ajustes.
fn all_buttons(id: Uuid, lang: Lang) -> Vec<(String, String)> {
    let data = |k: &str| format!("a:{id}:{k}");
    let mut out: Vec<_> = classify::kinds().map(|k| (called(k, lang), data(k))).collect();
    out.push((say!(lang, "Ninguno de estos", "None of these"), data("other")));
    out.push((say!(lang, "No lo sé", "I don't know"), data("skip")));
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

/// Settings the web app accepts.
pub fn check_owned(list: &[String]) -> anyhow::Result<()> {
    list.iter().all(|k| classify::kinds().any(|x| x == k)).then_some(()).context("Ese aparato no existe.")
}

#[cfg(test)]
mod tests {
    use super::{detect::tests::t, *};

    /// Two hob rings, five minutes apart, with a reading every ten seconds.
    fn dinner() -> Signal {
        let on = |s| (600..1200).contains(&s) || (1500..2100).contains(&s);
        let samples = (0..720).map(|i| i * 10);
        Signal {
            device: None,
            candidates: classify::kinds().collect(),
            samples: samples
                .map(|s| Sample { at: t(s), watts: if on(s) { 1900.0 } else { 100.0 } })
                .collect(),
        }
    }

    #[test]
    fn a_meal_answered_in_pieces_is_one_use() {
        let sig = dinner();
        let labels = Labels::from([(t(600), "hob".into()), (t(1500), "hob".into())]);
        let uses = recognize(&sig, cycles(&sig), &labels, &[], t(0));
        assert_eq!(uses.len(), 1);
        let (u, meal) = (&uses[0], uses[0].meal.as_ref().expect("it is a meal"));
        assert_eq!((u.started_at, u.ended_at, u.running), (t(600), t(2100), false));
        assert!((u.wh - 600.0).abs() < 1.0, "{} Wh", u.wh);
        assert!(meal.answered && meal.kind == "hob");
        assert!(!meal.pieces.is_empty() && meal.pieces.iter().all(|p| *p == t(1500)));
    }

    #[test]
    fn what_starts_before_the_trusted_time_is_left_alone() {
        let sig = dinner();
        assert!(!recognize(&sig, cycles(&sig), &Labels::new(), &[], t(0)).is_empty());
        assert!(recognize(&sig, cycles(&sig), &Labels::new(), &[], t(2000)).is_empty());
    }
}
