use std::{env, net::SocketAddr, path::PathBuf};

use anyhow::{Context, bail};
use url::Url;

pub struct Config {
    pub database_url: String,
    pub bind: SocketAddr,
    pub public_url: Url,
    pub app_secret: [u8; 32],
    pub web_dir: PathBuf,
    pub registration_open: bool,
    pub trust_proxy: bool,
    pub smtp_url: String,
    pub mail_from: String,
    pub telegram_token: Option<String>,
    pub telegram_base_url: String,
    /// Solo para desarrollo: sustituye el servidor de Shelly por un simulador.
    pub shelly_base_url: Option<Url>,
}

fn var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn flag(name: &str, default: bool) -> anyhow::Result<bool> {
    match var(name) {
        None => Ok(default),
        Some(v) => v.parse().with_context(|| format!("{name} debe ser true o false")),
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let public_url: Url = var("PUBLIC_URL")
            .unwrap_or_else(|| "http://localhost:8090".into())
            .parse()
            .context("PUBLIC_URL no es válida")?;
        if !matches!(public_url.scheme(), "http" | "https") {
            bail!("PUBLIC_URL debe empezar por http:// o https://");
        }
        let mut app_secret = [0u8; 32];
        hex::decode_to_slice(
            var("APP_SECRET").context("Falta APP_SECRET (openssl rand -hex 32)")?,
            &mut app_secret,
        )
        .context("APP_SECRET debe tener 64 caracteres hexadecimales")?;

        Ok(Self {
            database_url: var("DATABASE_URL").context("Falta DATABASE_URL")?,
            bind: var("BIND")
                .unwrap_or_else(|| "127.0.0.1:8090".into())
                .parse()
                .context("BIND no es válido")?,
            public_url,
            app_secret,
            web_dir: var("WEB_DIR").unwrap_or_else(|| "web/dist".into()).into(),
            registration_open: flag("REGISTRATION_OPEN", true)?,
            trust_proxy: flag("TRUST_PROXY", false)?,
            smtp_url: var("SMTP_URL").context("Falta SMTP_URL")?,
            mail_from: var("MAIL_FROM").context("Falta MAIL_FROM")?,
            telegram_token: var("TELEGRAM_BOT_TOKEN"),
            telegram_base_url: var("TELEGRAM_BASE_URL").unwrap_or_else(|| "https://api.telegram.org".into()),
            shelly_base_url: var("SHELLY_BASE_URL")
                .map(|v| v.parse())
                .transpose()
                .context("SHELLY_BASE_URL no es válida")?,
        })
    }

    pub fn secure_cookies(&self) -> bool {
        self.public_url.scheme() == "https"
    }
}
