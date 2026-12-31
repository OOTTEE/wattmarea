pub mod chart;
pub mod email;
pub mod messages;
pub mod telegram;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    AppState,
    api::auth,
    config::Config,
    crypto,
    lang::{Lang, say},
};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Message {
    pub subject: String,
    pub body: String,
    /// PNG.
    pub image: Option<Vec<u8>>,
}

impl Message {
    pub fn text(subject: &str, body: impl Into<String>) -> Self {
        Self { subject: subject.into(), body: body.into(), image: None }
    }
}

/// A notification channel. WhatsApp or an app of our own can be added by implementing this.
#[async_trait]
pub trait Notifier: Send + Sync {
    async fn send(&self, address: &str, msg: &Message) -> anyhow::Result<()>;
}

pub struct Notifiers {
    pub email: email::Email,
    pub telegram: Option<telegram::Telegram>,
}

impl Notifiers {
    pub fn new(cfg: &Config) -> anyhow::Result<Self> {
        Ok(Self {
            email: email::Email::new(&cfg.smtp_url, &cfg.mail_from)?,
            telegram: cfg
                .telegram_token
                .as_deref()
                .map(|t| telegram::Telegram::new(&cfg.telegram_base_url, t))
                .transpose()?,
        })
    }

    pub fn get(&self, kind: &str) -> Option<&dyn Notifier> {
        match kind {
            "email" => Some(&self.email),
            "telegram" => self.telegram.as_ref().map(|t| t as &dyn Notifier),
            _ => None,
        }
    }
}

/// Creates the notification only once per channel and day.
pub async fn enqueue(
    db: &PgPool,
    channel: Uuid,
    kind: &str,
    date: NaiveDate,
    msg: &Message,
) -> anyhow::Result<bool> {
    let r = sqlx::query(
        "INSERT INTO notification_outbox (channel_id, kind, ref_date, subject, body, image)
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
    )
    .bind(channel)
    .bind(kind)
    .bind(date)
    .bind(&msg.subject)
    .bind(&msg.body)
    .bind(&msg.image)
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}

const MAX_ATTEMPTS: i32 = 8;

#[derive(sqlx::FromRow)]
struct Due {
    id: Uuid,
    channel_id: Uuid,
    kind: String,
    address: String,
    language: Lang,
    #[sqlx(flatten)]
    message: Message,
    attempts: i32,
}

/// Emails carry an unsubscribe link that needs no account. Telegram has /baja.
pub fn add_leave_link(s: &AppState, kind: &str, channel: Uuid, lang: Lang, message: &mut Message) {
    if kind == "email" {
        let token = crypto::leave_token(&s.config.app_secret, channel);
        message.body += &say!(
            lang,
            "\n\nDejar de recibir estos avisos: {}",
            "\n\nStop these notifications: {}",
            auth::link(s, "baja", &token)
        );
    }
}

/// Sends the pending notifications. Returns how many were attempted.
pub async fn deliver_due(s: &AppState, now: DateTime<Utc>) -> anyhow::Result<usize> {
    let db = &s.db;
    // Prices of a day that has already passed are of no interest.
    sqlx::query(
        "UPDATE notification_outbox SET status = 'failed', last_error = 'caducado'
         WHERE status = 'pending' AND ref_date < ($1 AT TIME ZONE 'Europe/Madrid')::date",
    )
    .bind(now)
    .execute(db)
    .await?;
    // Reserving before sending avoids locking rows while the external service responds.
    let mut due: Vec<Due> = sqlx::query_as(
        "UPDATE notification_outbox o
         SET attempts = attempts + 1, next_attempt_at = $1 + interval '1 minute' * power(2, attempts + 1)
         FROM notification_channels c
         WHERE c.id = o.channel_id AND o.id IN (
             SELECT o2.id FROM notification_outbox o2
             JOIN notification_channels c2 ON c2.id = o2.channel_id AND c2.verified_at IS NOT NULL
               AND CASE WHEN o2.kind IN ('summary', 'standby') THEN c2.receives_spending ELSE c2.receives_prices END
             WHERE o2.status = 'pending' AND o2.next_attempt_at <= $1
             ORDER BY o2.next_attempt_at LIMIT 50 FOR UPDATE OF o2 SKIP LOCKED)
         RETURNING o.id, o.channel_id, c.kind, c.address, c.language, o.subject, o.body, o.image, o.attempts",
    )
    .bind(now)
    .fetch_all(db)
    .await?;
    let mut sent = 0;
    for d in &mut due {
        add_leave_link(s, &d.kind, d.channel_id, d.language, &mut d.message);
        let result = match s.notifiers.get(&d.kind) {
            Some(n) => n.send(&d.address, &d.message).await,
            None => Err(anyhow::anyhow!("canal {} no configurado", d.kind)),
        };
        let (status, error) = match result {
            Ok(()) => {
                sent += 1;
                ("sent", None)
            }
            Err(e) => {
                tracing::warn!(
                    source = d.kind,
                    attempt = d.attempts,
                    error = format!("{e:#}"),
                    "aviso no enviado"
                );
                (if d.attempts >= MAX_ATTEMPTS { "failed" } else { "pending" }, Some(format!("{e:#}")))
            }
        };
        sqlx::query(
            "UPDATE notification_outbox SET status = $2, last_error = $3,
               image = CASE WHEN $2 = 'pending' THEN image END WHERE id = $1",
        )
        .bind(d.id)
        .bind(status)
        .bind(error)
        .execute(db)
        .await?;
    }
    if !due.is_empty() {
        let (waiting, attempts): (i64, Option<i32>) = sqlx::query_as(
            "SELECT count(*), max(attempts) FROM notification_outbox WHERE status = 'pending'",
        )
        .fetch_one(db)
        .await?;
        let attempts = attempts.unwrap_or(0);
        tracing::info!(sent, not_sent = due.len() - sent, waiting, attempts, "notices delivered");
    }
    Ok(due.len())
}
