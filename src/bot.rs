//! Respuestas del bot de Telegram. Solo atiende a chats vinculados a una cuenta.

use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Utc};
use uuid::Uuid;

use crate::{
    AppState,
    api::User,
    assistant,
    crypto::hash_token,
    energy::{self, Total},
    notify::{Message, Notifier, messages},
};

pub const COMMANDS: &[(&str, &str)] = &[
    ("ahora", "Precio de este momento"),
    ("hoy", "Precios de hoy, con gráfica"),
    ("manana", "Precios de mañana, con gráfica"),
    ("gasto", "Potencia y gasto de hoy, ayer y este mes"),
    ("perfilar", "Enseñar al asistente cómo gasta un aparato"),
    ("ayuda", "Lista de consultas"),
];

const NOT_LINKED: &str =
    "Este chat no está vinculado. Pide una invitación: en Wattmarea, Ajustes, Avisos, Añadir persona.";

const NOT_ASKED: &str =
    "El asistente solo habla con la persona elegida en Wattmarea, en Ajustes, Asistente de aparatos.";

/// Espera mensajes y los atiende. Un fallo de base de datos se devuelve para repetirlos.
pub async fn poll(s: &AppState, offset: &mut i64) -> anyhow::Result<()> {
    let Some(tg) = &s.notifiers.telegram else { return Ok(()) };
    for u in tg.updates(*offset).await? {
        if let Some((chat, text)) = &u.private_text
            && s.limiter.hit(format!("bot:{chat}"), 20, Duration::from_secs(60))
        {
            let sent = if is_command(text, "perfilar") {
                match assistant::profile_menu(&s.db, chat).await? {
                    Some(menu) => tg.ask(chat, "¿Qué aparato vas a encender?", &menu).await,
                    None => tg.send(chat, &Message::text("", NOT_ASKED)).await,
                }
            } else {
                tg.send(chat, &answer(s, chat, text, Utc::now()).await?).await
            };
            if let Err(e) = sent {
                tracing::warn!(error = format!("{e:#}"), "no se pudo responder en Telegram");
            }
        }
        if let Some(p) = &u.press
            && s.limiter.hit(format!("bot:{}", p.chat), 20, Duration::from_secs(60))
        {
            let text = assistant::press(s, &p.chat, &p.data, Utc::now()).await?;
            if let Err(e) = tg.answer_press(p, text.as_deref()).await {
                tracing::warn!(error = format!("{e:#}"), "no se pudo responder a un botón de Telegram");
            }
        }
        *offset = u.id + 1;
    }
    Ok(())
}

/// En algunos clientes llega como /ahora@nombre_del_bot.
fn command(word: &str) -> String {
    word.to_lowercase().trim_start_matches('/').split('@').next().unwrap_or_default().to_owned()
}

fn is_command(text: &str, name: &str) -> bool {
    text.split_whitespace().next().is_some_and(|w| command(w) == name)
}

pub async fn answer(s: &AppState, chat: &str, text: &str, now: DateTime<Utc>) -> anyhow::Result<Message> {
    let mut words = text.split_whitespace();
    let command = command(words.next().unwrap_or_default());
    if command == "start"
        && let Some(code) = words.next()
    {
        return Ok(Message::text(
            "",
            match link(s, code, chat).await? {
                Link::Done => format!("Listo. Recibirás aquí los avisos de Wattmarea.\n\n{}", help()),
                Link::Already => {
                    "Este chat ya está en esa cuenta. El enlace sigue sirviendo para otra persona.".into()
                }
                Link::Invalid => "El enlace no es válido o ha caducado. Pide otro a quien te invitó.".into(),
            },
        ));
    }
    let Some((user, channel, spending)) = user_of(s, chat).await? else {
        return Ok(Message::text("", NOT_LINKED));
    };
    let zone = user.zone();
    let today = zone.today(now);
    Ok(match command.as_str() {
        "ahora" => match s.prices.at(zone.id, now).await? {
            Some(p) => messages::now(zone, &p, &s.prices.day(zone, today).await?, user.factor()),
            None => Message::text("", "Todavía no tengo el precio de esta hora."),
        },
        "hoy" | "manana" | "mañana" => {
            let date = if command == "hoy" { today } else { today + Days::new(1) };
            let prices = s.prices.day(zone, date).await?;
            if !prices.is_empty() {
                messages::day_prices(zone, date, &prices, user.factor()).await
            } else if command == "hoy" {
                Message::text("", "Todavía no tengo los precios de hoy.")
            } else {
                Message::text("", "Los precios de mañana se publican sobre las 20:15, hora de Madrid.")
            }
        }
        "baja" => {
            sqlx::query("DELETE FROM notification_channels WHERE id = $1")
                .bind(channel)
                .execute(&s.db)
                .await?;
            Message::text("", "Hecho. No recibirás más avisos. Para volver, pide otra invitación.")
        }
        "gasto" if !spending => Message::text(
            "",
            "No tienes activado el gasto de la casa. Se activa en Wattmarea, en Ajustes, Avisos.",
        ),
        "gasto" => {
            let meter: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM devices WHERE user_id = $1 AND role = 'main' AND retired_at IS NULL)",
            )
            .bind(user.id)
            .fetch_one(&s.db)
            .await?;
            if !meter {
                return Ok(Message::text(
                    "",
                    "Conecta en Ajustes un medidor de toda la casa para ver tu gasto.",
                ));
            }
            let month = today.with_day(1).expect("el día 1 existe");
            let yesterday = today - Days::new(1);
            let days = energy::days(&s.db, user.id, zone, month.min(yesterday), today + Days::new(1)).await?;
            let of = |d| days.get(&d).cloned().unwrap_or_default();
            messages::spending(
                energy::last_power(&s.db, user.id).await?,
                zone,
                &of(today),
                &of(yesterday),
                &Total::sum(days.range(month..).map(|(_, t)| t)),
            )
        }
        _ => Message::text("", help()),
    })
}

fn help() -> String {
    let list: Vec<_> = COMMANDS.iter().map(|(c, d)| format!("/{c}: {d}")).collect();
    format!("Puedes preguntarme:\n{}\n\nPara dejar de recibir avisos: /baja", list.join("\n"))
}

/// Cuenta, destinatario y si puede consultar el gasto.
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
    /// El chat ya es de esa cuenta: no se gasta la invitación.
    Already,
    Invalid,
}

/// Acepta una invitación (un solo uso) y guarda el chat.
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
        return Ok(Link::Already); // Sin commit, la invitación se conserva.
    }
    // Un chat pertenece a una sola cuenta: si no, no se sabría de quién es el gasto.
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
