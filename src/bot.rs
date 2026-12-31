//! Telegram bot replies. It only serves chats linked to an account.

use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Utc};
use uuid::Uuid;

use crate::{
    AppState,
    account::User,
    assistant,
    crypto::hash_token,
    energy::{self, Total},
    lang::{Lang, say},
    notify::{Message, Notifier, messages, telegram::Telegram},
    tariff,
};

/// Name and description of each query, in Spanish and in English. All the names work in both languages.
const COMMANDS: &[[(&str, &str); 2]] = &[
    [("ahora", "Precio de este momento"), ("now", "Price right now")],
    [("hoy", "Precios de hoy, con gráfica"), ("today", "Today's prices, with a chart")],
    [("manana", "Precios de mañana, con gráfica"), ("tomorrow", "Tomorrow's prices, with a chart")],
    [
        ("gasto", "Potencia y gasto de hoy, ayer y este mes"),
        ("spending", "Power, and spending today, yesterday and this month"),
    ],
    [
        ("perfilar", "Enseñar al asistente cómo gasta un aparato"),
        ("teach", "Teach the assistant how an appliance uses power"),
    ],
    [("ayuda", "Lista de consultas"), ("help", "List of queries")],
];

fn commands(lang: Lang) -> Vec<(&'static str, &'static str)> {
    COMMANDS.iter().map(|[es, en]| if lang == Lang::En { *en } else { *es }).collect()
}

/// The menu that Telegram shows follows the language of each person's app.
pub async fn publish_menu(tg: &Telegram) -> anyhow::Result<()> {
    tg.set_commands(&commands(Lang::Es), None).await?;
    tg.set_commands(&commands(Lang::En), Some("en")).await
}

/// Waits for messages and handles them. A database failure is returned so that they are retried.
pub async fn poll(s: &AppState, offset: &mut i64) -> anyhow::Result<()> {
    let Some(tg) = &s.notifiers.telegram else { return Ok(()) };
    for u in tg.updates(*offset).await? {
        if let Some((chat, text)) = &u.private_text
            && s.limiter.hit(&format!("bot:{chat}"), 20, Duration::from_secs(60)).await
        {
            let lang = language(s, chat, u.lang).await?;
            let sent = if is_command(text, &["perfilar", "teach"]) {
                match assistant::profile_menu(&s.db, chat, lang).await? {
                    Some(menu) => {
                        let ask = say!(
                            lang,
                            "¿Qué aparato vas a encender?",
                            "Which appliance are you going to turn on?"
                        );
                        tg.ask(chat, &ask, &menu).await
                    }
                    None => tg.send(chat, &Message::text("", not_asked(lang))).await,
                }
            } else {
                tg.send(chat, &answer(s, chat, text, lang, Utc::now()).await?).await
            };
            if let Err(e) = sent {
                tracing::warn!(error = format!("{e:#}"), "could not reply on Telegram");
            }
        }
        if let Some(p) = &u.press
            && s.limiter.hit(&format!("bot:{}", p.chat), 20, Duration::from_secs(60)).await
        {
            let lang = language(s, &p.chat, u.lang).await?;
            let reply = assistant::press(s, &p.chat, &p.data, lang, Utc::now()).await?;
            if let Err(e) = tg.answer_press(p, reply.as_ref(), lang).await {
                tracing::warn!(error = format!("{e:#}"), "could not answer a Telegram button");
            }
        }
        *offset = u.id + 1;
    }
    Ok(())
}

/// The one chosen for that person. An unlinked chat, the one in its Telegram app.
async fn language(s: &AppState, chat: &str, app: Lang) -> sqlx::Result<Lang> {
    let chosen = sqlx::query_scalar(
        "SELECT language FROM notification_channels
         WHERE kind = 'telegram' AND address = $1 AND verified_at IS NOT NULL",
    )
    .bind(chat)
    .fetch_optional(&s.db)
    .await?;
    Ok(chosen.unwrap_or(app))
}

fn not_asked(lang: Lang) -> String {
    say!(
        lang,
        "El asistente solo habla con la persona elegida en Wattmarea, en Ajustes, Asistente de aparatos.",
        "The assistant only talks to the person chosen in Wattmarea, in Settings, Appliance assistant."
    )
}

/// Some clients send it as /ahora@bot_name.
fn command(word: &str) -> String {
    word.to_lowercase().trim_start_matches('/').split('@').next().unwrap_or_default().to_owned()
}

fn is_command(text: &str, names: &[&str]) -> bool {
    text.split_whitespace().next().is_some_and(|w| names.contains(&command(w).as_str()))
}

/// `lang` is the language of the chat.
pub async fn answer(
    s: &AppState,
    chat: &str,
    text: &str,
    lang: Lang,
    now: DateTime<Utc>,
) -> anyhow::Result<Message> {
    let plain = |text: String| Message::text("", text);
    let mut words = text.split_whitespace();
    let command = command(words.next().unwrap_or_default());
    if command == "start"
        && let Some(code) = words.next()
    {
        return Ok(plain(match link(s, code, chat).await? {
            Link::Done => {
                // From now on, the one chosen by whoever invited them.
                let lang = language(s, chat, lang).await?;
                say!(
                    lang,
                    "Listo. Recibirás aquí los avisos de Wattmarea.\n\n{}",
                    "Done. You will get the Wattmarea notifications here.\n\n{}",
                    help(lang)
                )
            }
            Link::Already => say!(
                lang,
                "Este chat ya está en esa cuenta. El enlace sigue sirviendo para otra persona.",
                "This chat is already in that account. The link still works for another person."
            ),
            Link::Invalid => say!(
                lang,
                "El enlace no es válido o ha caducado. Pide otro a quien te invitó.",
                "The link isn't valid or has expired. Ask whoever invited you for another one."
            ),
        }));
    }
    let Some((user, channel, spending)) = user_of(s, chat).await? else {
        return Ok(plain(say!(
            lang,
            "Este chat no está vinculado. Pide una invitación: en Wattmarea, Ajustes, Avisos, Añadir persona.",
            "This chat isn't linked. Ask for an invitation: in Wattmarea, Settings, Notifications, Add person."
        )));
    };
    let zone = user.zone();
    let today = zone.today(now);
    Ok(match command.as_str() {
        "ahora" | "now" => {
            let prices = tariff::day(&s.db, &s.prices, &user, today, now).await?;
            match prices.iter().rfind(|p| p.starts_at <= now && now < p.ends_at()) {
                Some(p) => messages::now(zone, p, &prices, user.factor(), lang),
                None => plain(say!(
                    lang,
                    "Todavía no tengo el precio de esta hora.",
                    "I don't have the price of this hour yet."
                )),
            }
        }
        "hoy" | "today" | "manana" | "mañana" | "tomorrow" => {
            let is_today = matches!(command.as_str(), "hoy" | "today");
            let date = if is_today { today } else { today + Days::new(1) };
            let prices = tariff::day(&s.db, &s.prices, &user, date, now).await?;
            if !prices.is_empty() {
                messages::day_prices(zone, date, &prices, user.factor(), lang).await
            } else if is_today {
                plain(say!(lang, "Todavía no tengo los precios de hoy.", "I don't have today's prices yet."))
            } else {
                plain(say!(
                    lang,
                    "Los precios de mañana se publican sobre las 20:15, hora de Madrid.",
                    "Tomorrow's prices are published at about 20:15, Madrid time."
                ))
            }
        }
        "baja" | "leave" => {
            sqlx::query("DELETE FROM notification_channels WHERE id = $1")
                .bind(channel)
                .execute(&s.db)
                .await?;
            plain(say!(
                lang,
                "Hecho. No recibirás más avisos. Para volver, pide otra invitación.",
                "Done. You won't get any more notifications. To come back, ask for another invitation."
            ))
        }
        "gasto" | "spending" if !spending => plain(say!(
            lang,
            "No tienes activado el gasto de la casa. Se activa en Wattmarea, en Ajustes, Avisos.",
            "The home's spending isn't turned on for you. Turn it on in Wattmarea, in Settings, Notifications."
        )),
        "gasto" | "spending" => {
            let meter: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM devices WHERE user_id = $1 AND role = 'main' AND retired_at IS NULL)",
            )
            .bind(user.id)
            .fetch_one(&s.db)
            .await?;
            if !meter {
                return Ok(plain(say!(
                    lang,
                    "Conecta en Ajustes un medidor de toda la casa para ver tu gasto.",
                    "Connect a meter for the whole home in Settings to see your spending."
                )));
            }
            let month = today.with_day(1).expect("day 1 exists");
            let yesterday = today - Days::new(1);
            let days = energy::days(&s.db, user.id, zone, month.min(yesterday), today + Days::new(1)).await?;
            let of = |d| days.get(&d).cloned().unwrap_or_default();
            messages::spending(
                energy::last_power(&s.db, user.id).await?,
                zone,
                &of(today),
                &of(yesterday),
                &Total::sum(days.range(month..).map(|(_, t)| t)),
                lang,
            )
        }
        _ => plain(help(lang)),
    })
}

fn help(lang: Lang) -> String {
    let list: Vec<_> = commands(lang).iter().map(|(c, d)| format!("/{c}: {d}")).collect();
    say!(
        lang,
        "Puedes preguntarme:\n{}\n\nPara dejar de recibir avisos: /baja",
        "You can ask me:\n{}\n\nTo stop the notifications: /leave",
        list.join("\n")
    )
}

/// Account, recipient and whether they may query the spending.
async fn user_of(s: &AppState, chat: &str) -> anyhow::Result<Option<(User, Uuid, bool)>> {
    let row: Option<(Uuid, bool, Uuid)> = sqlx::query_as(
        "SELECT id, receives_spending, user_id FROM notification_channels
         WHERE kind = 'telegram' AND address = $1 AND verified_at IS NOT NULL",
    )
    .bind(chat)
    .fetch_optional(&s.db)
    .await?;
    let Some((channel, spending, user)) = row else { return Ok(None) };
    let user =
        sqlx::query_as("SELECT id, email, zone, electricity_tax_pct, vat_pct FROM users WHERE id = $1")
            .bind(user)
            .fetch_optional(&s.db)
            .await?;
    Ok(user.map(|u| (u, channel, spending)))
}

enum Link {
    Done,
    /// The chat already belongs to that account: the invitation isn't used up.
    Already,
    Invalid,
}

/// Accepts an invitation (single use) and stores the chat.
async fn link(s: &AppState, code: &str, chat: &str) -> anyhow::Result<Link> {
    let mut tx = s.db.begin().await?;
    let invited: Option<(Uuid, Uuid)> = sqlx::query_as(
        "DELETE FROM recipient_invites i USING notification_channels c
         WHERE i.token_hash = $1 AND i.expires_at > now() AND c.id = i.channel_id AND c.kind = 'telegram'
         RETURNING c.id, c.user_id",
    )
    .bind(hash_token(code))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((channel, user)) = invited else { return Ok(Link::Invalid) };
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM notification_channels WHERE kind = 'telegram' AND address = $1",
    )
    .bind(chat)
    .fetch_optional(&mut *tx)
    .await?;
    if owner == Some(user) {
        return Ok(Link::Already); // Without a commit, the invitation is kept.
    }
    // A chat belongs to a single account: otherwise it wouldn't be clear whose spending it is.
    sqlx::query("DELETE FROM notification_channels WHERE kind = 'telegram' AND address = $1")
        .bind(chat)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE notification_channels SET address = $2, verified_at = now() WHERE id = $1")
        .bind(channel)
        .bind(chat)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Link::Done)
}
