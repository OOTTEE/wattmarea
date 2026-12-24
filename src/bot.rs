//! Respuestas del bot de Telegram. Solo atiende a chats vinculados a una cuenta.

use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Utc};
use uuid::Uuid;

use crate::{
    AppState,
    api::User,
    crypto::hash_token,
    energy::{self, Total},
    notify::{Message, Notifier, messages},
    prices::day_bounds,
};

pub const COMMANDS: &[(&str, &str)] = &[
    ("ahora", "Precio de este momento"),
    ("hoy", "Precios de hoy, con gráfica"),
    ("manana", "Precios de mañana, con gráfica"),
    ("gasto", "Potencia y gasto de hoy, ayer y este mes"),
    ("ayuda", "Lista de consultas"),
];

const NOT_LINKED: &str =
    "Este chat no está vinculado. Entra en Wattmarea, Ajustes, Avisos, y pulsa Vincular en Telegram.";

/// Espera mensajes y los atiende. Un fallo de base de datos se devuelve para repetirlos.
pub async fn poll(s: &AppState, offset: &mut i64) -> anyhow::Result<()> {
    let Some(tg) = &s.notifiers.telegram else { return Ok(()) };
    for u in tg.updates(*offset).await? {
        if let Some((chat, text)) = &u.private_text
            && s.limiter.hit(format!("bot:{chat}"), 20, Duration::from_secs(60))
        {
            let reply = answer(s, chat, text, Utc::now()).await?;
            if let Err(e) = tg.send(chat, &reply).await {
                tracing::warn!(error = format!("{e:#}"), "no se pudo responder en Telegram");
            }
        }
        *offset = u.id + 1;
    }
    Ok(())
}

pub async fn answer(s: &AppState, chat: &str, text: &str, now: DateTime<Utc>) -> anyhow::Result<Message> {
    let mut words = text.split_whitespace();
    let first = words.next().unwrap_or_default().to_lowercase();
    // En algunos clientes llega como /ahora@nombre_del_bot.
    let command = first.trim_start_matches('/').split('@').next().unwrap_or_default();
    if command == "start"
        && let Some(code) = words.next()
    {
        return Ok(Message::text(
            "",
            if link(s, code, chat).await? {
                format!("Listo. Recibirás aquí los precios de la luz de cada día.\n\n{}", help())
            } else {
                "El enlace no es válido o ha caducado. Crea otro desde Ajustes, en Wattmarea.".into()
            },
        ));
    }
    let Some(user) = user_of(s, chat).await? else {
        return Ok(Message::text("", NOT_LINKED));
    };
    let zone = user.zone();
    let today = zone.today(now);
    Ok(match command {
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
        "gasto" => {
            let meter: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM devices WHERE user_id = $1)")
                .bind(user.id)
                .fetch_one(&s.db)
                .await?;
            if !meter {
                return Ok(Message::text("", "Conecta tu Shelly en Ajustes para ver tu gasto."));
            }
            let start = |d| day_bounds(d, zone.tz).0;
            let yesterday = today - Days::new(1);
            let month = today.with_day(1).expect("el día 1 existe");
            let end = start(today + Days::new(1));
            let total = async |from, to| -> anyhow::Result<Total> {
                Ok(Total::of(&energy::hours(&s.db, user.id, from, to).await?))
            };
            messages::spending(
                energy::last_power(&s.db, user.id).await?,
                zone,
                &total(start(today), end).await?,
                &total(start(yesterday), start(today)).await?,
                &total(start(month), end).await?,
            )
        }
        _ => Message::text("", help()),
    })
}

fn help() -> String {
    let list: Vec<_> = COMMANDS.iter().map(|(c, d)| format!("/{c}: {d}")).collect();
    format!("Puedes preguntarme:\n{}", list.join("\n"))
}

async fn user_of(s: &AppState, chat: &str) -> anyhow::Result<Option<User>> {
    Ok(sqlx::query_as(
        "SELECT u.id, u.email, u.zone, u.electricity_tax_pct, u.vat_pct
         FROM notification_channels c JOIN users u ON u.id = c.user_id
         WHERE c.kind = 'telegram' AND c.address = $1 LIMIT 1",
    )
    .bind(chat)
    .fetch_optional(&s.db)
    .await?)
}

/// Consume el código (un solo uso) y guarda el chat.
async fn link(s: &AppState, code: &str, chat: &str) -> anyhow::Result<bool> {
    let mut tx = s.db.begin().await?;
    let user: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM telegram_link_codes WHERE code_hash = $1 AND expires_at > now() RETURNING user_id",
    )
    .bind(hash_token(code))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(user) = user else { return Ok(false) };
    // Un chat pertenece a una sola cuenta: si no, no se sabría de quién es el gasto.
    sqlx::query(
        "DELETE FROM notification_channels WHERE kind = 'telegram' AND address = $1 AND user_id <> $2",
    )
    .bind(chat)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO notification_channels (user_id, kind, address) VALUES ($1, 'telegram', $2)
         ON CONFLICT (user_id, kind) DO UPDATE SET address = excluded.address, enabled = true",
    )
    .bind(user)
    .bind(chat)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}
