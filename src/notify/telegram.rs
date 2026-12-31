use std::time::Duration;

use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{
    RequestBuilder,
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::{Message, Notifier};
use crate::{
    assistant::Reply,
    lang::{Lang, say},
};

pub struct Telegram {
    http: reqwest::Client,
    base: String,
    username: OnceCell<String>,
}

const LONG_POLL_SECS: u64 = 30;
const MAX_CAPTION: usize = 1024;

impl Telegram {
    pub fn new(base: &str, token: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder().timeout(Duration::from_secs(LONG_POLL_SECS + 15)).build()?,
            base: format!("{}/bot{token}", base.trim_end_matches('/')),
            username: OnceCell::new(),
        })
    }

    fn request(&self, method: &str) -> RequestBuilder {
        self.http.post(format!("{}/{method}", self.base))
    }

    async fn call(&self, method: &str, payload: Value) -> anyhow::Result<Value> {
        self.finish(method, self.request(method).json(&payload)).await
    }

    async fn finish(&self, method: &str, req: RequestBuilder) -> anyhow::Result<Value> {
        // The URL contains the bot's token: it must never reach the errors.
        let res = req.send().await.map_err(|e| e.without_url())?;
        let mut body: Value = res.json().await.map_err(|e| e.without_url())?;
        if body["ok"] != true {
            bail!("Telegram {method}: {}", body["description"].as_str().unwrap_or("error"));
        }
        Ok(body["result"].take())
    }

    pub async fn username(&self) -> anyhow::Result<&str> {
        self.username
            .get_or_try_init(|| async {
                let me = self.call("getMe", json!({})).await?;
                Ok(me["username"].as_str().context("the bot has no name")?.to_owned())
            })
            .await
            .map(String::as_str)
    }

    /// Publishes the command menu that Telegram shows. Without a language, to whoever has no menu of theirs.
    pub async fn set_commands(
        &self,
        commands: &[(&str, &str)],
        language: Option<&str>,
    ) -> anyhow::Result<()> {
        let list: Vec<_> = commands.iter().map(|(c, d)| json!({ "command": c, "description": d })).collect();
        self.call("setMyCommands", json!({ "commands": list, "language_code": language.unwrap_or_default() }))
            .await
            .map(drop)
    }

    /// Waits for new messages.
    pub async fn updates(&self, offset: i64) -> anyhow::Result<Vec<Update>> {
        let res = self
            .call(
                "getUpdates",
                json!({ "offset": offset, "timeout": LONG_POLL_SECS, "allowed_updates": ["message", "callback_query"] }),
            )
            .await?;
        res.as_array()
            .context("getUpdates response")?
            .iter()
            .map(|u| {
                let msg = &u["message"];
                let private = msg["chat"]["type"] == "private";
                let press = &u["callback_query"];
                let from = if press.is_null() { &msg["from"] } else { &press["from"] };
                Ok(Update {
                    id: u["update_id"].as_i64().context("update_id")?,
                    lang: Lang::of_tag(from["language_code"].as_str().unwrap_or_default()),
                    private_text: msg["chat"]["id"]
                        .as_i64()
                        .zip(msg["text"].as_str())
                        .filter(|_| private)
                        .map(|(chat, text)| (chat.to_string(), text.to_owned())),
                    press: press["id"].as_str().zip(press["data"].as_str()).and_then(|(id, data)| {
                        let msg = &press["message"];
                        Some(Press {
                            id: id.to_owned(),
                            chat: msg["chat"]["id"].as_i64()?.to_string(),
                            message: msg["message_id"].as_i64()?,
                            data: data.to_owned(),
                        })
                    }),
                })
            })
            .collect()
    }

    /// Message with buttons. Each has its text and what it returns when pressed (64 bytes at most).
    pub async fn ask(&self, chat: &str, text: &str, buttons: &[(String, String)]) -> anyhow::Result<()> {
        let payload = json!({ "chat_id": chat, "text": text, "reply_markup": keyboard(buttons) });
        self.call("sendMessage", payload).await.map(drop)
    }

    /// Closes the pressed button and replaces the question.
    pub async fn answer_press(&self, p: &Press, reply: Option<&Reply>, lang: Lang) -> anyhow::Result<()> {
        let note = match reply {
            Some(_) => String::new(),
            None => say!(lang, "Este botón ya no sirve.", "This button no longer works."),
        };
        self.call("answerCallbackQuery", json!({ "callback_query_id": p.id, "text": note })).await?;
        if let Some(r) = reply {
            let mut payload = json!({ "chat_id": p.chat, "message_id": p.message, "text": r.text });
            if !r.buttons.is_empty() {
                payload["reply_markup"] = keyboard(&r.buttons);
            }
            self.call("editMessageText", payload).await?;
        }
        Ok(())
    }
}

/// Two buttons per row.
fn keyboard(buttons: &[(String, String)]) -> Value {
    let button = |(text, data): &(String, String)| json!({ "text": text, "callback_data": data });
    let rows: Vec<Vec<_>> = buttons.chunks(2).map(|row| row.iter().map(button).collect()).collect();
    json!({ "inline_keyboard": rows })
}

/// A pressed button.
pub struct Press {
    pub id: String,
    pub chat: String,
    pub message: i64,
    pub data: String,
}

pub struct Update {
    pub id: i64,
    /// The one in the person's Telegram app.
    pub lang: Lang,
    /// Chat and text, only in private conversations.
    pub private_text: Option<(String, String)>,
    pub press: Option<Press>,
}

#[async_trait]
impl Notifier for Telegram {
    async fn send(&self, address: &str, msg: &Message) -> anyhow::Result<()> {
        // Telegram counts characters in UTF-16.
        let fits = msg.body.encode_utf16().count() <= MAX_CAPTION;
        if let Some(png) = &msg.image {
            let mut form = Form::new()
                .text("chat_id", address.to_owned())
                .part("photo", Part::bytes(png.clone()).file_name("wattmarea.png").mime_str("image/png")?);
            if fits {
                form = form.text("caption", msg.body.clone());
            }
            self.finish("sendPhoto", self.request("sendPhoto").multipart(form)).await?;
            if fits {
                return Ok(());
            }
        }
        self.call("sendMessage", json!({ "chat_id": address, "text": msg.body })).await?;
        Ok(())
    }
}
