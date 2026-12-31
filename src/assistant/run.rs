//! The assistant's passes: reads from the database, decides with the other files and stores the result.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    ASK_FROM, ASK_UNTIL, EDGE, EXPIRY, FIRST_WINDOW, MAX_QUESTIONS, Reply, VERSION, WINDOW, all_buttons,
    buttons, classify, cycles, fridge, is_label, long, name, question, recognize, store,
};
use crate::{
    AppState,
    account::zone_of,
    prices::{Zone, day_bounds},
};

/// Finds new uses and updates the recent ones, in accounts with the assistant turned on.
pub async fn detect(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for (user, owned, _) in store::enabled(&s.db).await? {
        if let Err(e) = detect_user(&s.db, user, &owned, now).await {
            tracing::error!(%user, error = format!("{e:#}"), "could not look for appliances");
        }
    }
    Ok(())
}

async fn detect_user(db: &PgPool, user: Uuid, owned: &[String], now: DateTime<Utc>) -> anyhow::Result<()> {
    let (known, version) = store::reviewed(db, user).await?;
    if version < VERSION {
        // The first round joins loose pieces that served as examples; the second no longer uses them.
        for _ in 0..2 {
            look(db, user, owned, now, known, true).await?;
        }
        store::set_reviewed(db, user, VERSION).await?;
    } else {
        look(db, user, owned, now, known, false).await?;
    }
    store::learn_announced(db, user, now).await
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
    let examples = store::examples(db, user).await?;
    for sig in store::signals(db, user, owned, from).await? {
        let Some(first) = sig.samples.first().map(|x| x.at) else { continue };
        let cycles = cycles(&sig);
        let mut tx = db.begin().await?;
        let labels = store::labels(&mut tx, user, sig.device, from).await?;
        let uses = recognize(&sig, cycles, &labels, &examples, trusted);
        for u in &uses {
            store::save(&mut tx, user, sig.device, u, review).await?;
        }
        store::drop_loose(&mut tx, user, sig.device, trusted, first, &uses).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Looks at the finished nights still missing, in accounts with the assistant turned on.
pub async fn estimate_fridge(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    for (user, _, zone) in store::enabled(&s.db).await? {
        let Some(zone) = Zone::find(&zone) else { continue };
        if let Err(e) = estimate_nights(&s.db, user, zone, now).await {
            tracing::error!(%user, error = format!("{e:#}"), "could not estimate the fridge");
        }
    }
    Ok(())
}

async fn estimate_nights(db: &PgPool, user: Uuid, zone: &Zone, now: DateTime<Utc>) -> anyhow::Result<()> {
    let done = store::fridge_done(db, user, fridge::first_kept(zone.today(now))).await?;
    let missing = fridge::missing(&done, zone, now);
    let Some(oldest) = missing.first().map(|d| fridge::start(*d, zone)) else { return Ok(()) };
    let house = store::signals(db, user, &[], oldest).await?.into_iter().find(|s| s.device.is_none());
    let samples = house.map(|s| s.samples).unwrap_or_default();
    let busy = store::busy(db, user, oldest).await?;
    for day in missing {
        store::save_night(db, user, day, fridge::night(&samples, &busy, day, zone)).await?;
    }
    Ok(())
}

/// Asks on Telegram what used the most, with a daily limit and without disturbing at night.
pub async fn ask(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let Some(tg) = &s.notifiers.telegram else { return Ok(()) };
    for p in store::asked(&s.db).await? {
        let zone = zone_of(&p.zone);
        let time = now.with_timezone(&zone.tz).time();
        if time < ASK_FROM || time >= ASK_UNTIL {
            continue;
        }
        let today = day_bounds(zone.today(now), zone.tz).0;
        if store::questions_since(&s.db, p.channel, today).await? >= MAX_QUESTIONS {
            continue;
        }
        let Some(a) = store::next_question(&s.db, p.user_id, now).await? else { continue };
        // Recorded before sending: a partial failure must not repeat the question endlessly.
        if !store::save_question(&s.db, a.id, p.channel, now).await? {
            continue;
        }
        if let Err(e) = tg.ask(&p.address, &question(&a, zone, now), &buttons(&a)).await {
            tracing::warn!(error = format!("{e:#}"), "could not ask about an appliance");
        }
    }
    Ok(())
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
            let row = store::question(&mut tx, id, chat).await?;
            let Some((asked, answered)) = row else { return Ok(None) };
            if answered {
                return Ok(Some(String::from("Ya estaba respondida. Puedes corregirla en la web.").into()));
            }
            if now - asked > EXPIRY {
                return Ok(Some(
                    String::from("Esta pregunta ha caducado. Puedes responderla en la web.").into(),
                ));
            }
            let (started, zone) = store::started(&mut tx, id).await?;
            let hour = started.with_timezone(&zone_of(&zone).tz).format("%H:%M");
            if kind == "more" {
                return Ok(Some(Reply {
                    text: format!("¿Qué era lo de las {hour}?"),
                    buttons: all_buttons(id),
                }));
            }
            store::save_answer(&mut tx, id, (kind != "skip").then_some(kind), now).await?;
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
            Ok(store::announce(&s.db, chat, kind, now).await?.then(|| {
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
    let Some((owned, grouped)) = store::appliances_of(db, chat).await? else { return Ok(None) };
    // A computer is on for hours: whatever is used meanwhile would be taken for it. It learns from the answers.
    let has = |k: &str| k != long::KIND && (owned.is_empty() || owned.iter().chain(&grouped).any(|o| o == k));
    Ok(Some(classify::kinds().filter(|k| has(k)).map(|k| (name(k).into(), format!("p:{k}"))).collect()))
}
