use std::{env, net::SocketAddr, path::PathBuf};

use anyhow::{Context, bail};
use url::{Host, Url};

use crate::{jobs::Role, shelly::local::LocalNetwork};

pub struct Config {
    /// What this server does: everything, unless several share the work.
    pub role: Role,
    pub database_url: String,
    pub bind: SocketAddr,
    pub public_url: Url,
    pub app_secret: [u8; 32],
    pub web_dir: PathBuf,
    /// What the setting says. Whether an account can be created is in `accepts_accounts`.
    pub registration_open: bool,
    pub trust_proxy: bool,
    pub smtp_url: String,
    pub mail_from: String,
    pub telegram_token: Option<String>,
    pub telegram_base_url: String,
    /// Development only: replaces the Shelly server with a simulator.
    pub shelly_base_url: Option<Url>,
    /// Home network where a Shelly can be read without its cloud.
    pub local_network: Option<LocalNetwork>,
}

fn var(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn flag(name: &str, default: bool) -> anyhow::Result<bool> {
    match var(name) {
        None => Ok(default),
        Some(v) => v.parse().with_context(|| format!("{name} must be true or false")),
    }
}

impl Config {
    /// `role`: the one in the command line, which comes before the variable.
    pub fn from_env(role: Option<String>) -> anyhow::Result<Self> {
        let public_url: Url = var("PUBLIC_URL")
            .unwrap_or_else(|| "http://localhost:8090".into())
            .parse()
            .context("PUBLIC_URL is not valid")?;
        if !matches!(public_url.scheme(), "http" | "https") {
            bail!("PUBLIC_URL must start with http:// or https://");
        }
        let mut app_secret = [0u8; 32];
        hex::decode_to_slice(
            var("APP_SECRET").context("APP_SECRET is missing (openssl rand -hex 32)")?,
            &mut app_secret,
        )
        .context("APP_SECRET must be 64 hexadecimal characters")?;

        Ok(Self {
            role: role.or_else(|| var("ROLE")).map_or(Ok(Role::All), |v| v.parse())?,
            database_url: var("DATABASE_URL").context("DATABASE_URL is missing")?,
            bind: var("BIND")
                .unwrap_or_else(|| "127.0.0.1:8090".into())
                .parse()
                .context("BIND is not valid")?,
            public_url,
            app_secret,
            web_dir: var("WEB_DIR").unwrap_or_else(|| "web/dist".into()).into(),
            registration_open: flag("REGISTRATION_OPEN", true)?,
            trust_proxy: flag("TRUST_PROXY", false)?,
            smtp_url: var("SMTP_URL").context("SMTP_URL is missing")?,
            mail_from: var("MAIL_FROM").context("MAIL_FROM is missing")?,
            telegram_token: var("TELEGRAM_BOT_TOKEN"),
            telegram_base_url: var("TELEGRAM_BASE_URL").unwrap_or_else(|| "https://api.telegram.org".into()),
            shelly_base_url: var("SHELLY_BASE_URL")
                .map(|v| v.parse())
                .transpose()
                .context("SHELLY_BASE_URL is not valid")?,
            local_network: var("LOCAL_NETWORK")
                .map(|v| v.parse())
                .transpose()
                .context("LOCAL_NETWORK is not valid")?,
        })
    }

    /// The network that accounts can search and add meters from. With open registration, none: anyone could
    /// sign up and look around the home of whoever runs the server. Meters already added are still read.
    /// It follows the setting, not `accepts_accounts`: strangers may have signed up before.
    pub fn searchable_network(&self) -> Option<LocalNetwork> {
        self.local_network.filter(|_| !self.registration_open)
    }

    /// Open registration, unless passwords would travel unencrypted over the internet.
    pub fn accepts_accounts(&self) -> bool {
        self.registration_open && (self.https() || at_home(&self.public_url))
    }

    pub fn https(&self) -> bool {
        self.public_url.scheme() == "https"
    }
}

/// Whether an address only works on the machine itself or on a private network.
fn at_home(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        Some(Host::Domain(name)) => {
            // Names without a dot, and endings that don't exist on the internet.
            let name = name.trim_end_matches('.');
            !name.contains('.')
                || [".localhost", ".local", ".lan", ".internal", ".home.arpa"]
                    .iter()
                    .any(|end| name.ends_with(end))
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_addresses_are_at_home() {
        let check = |host: &str| at_home(&format!("http://{host}:8090").parse().unwrap());
        for host in [
            "localhost",
            "127.0.0.1",
            "[::1]",
            "192.168.1.10",
            "10.0.0.2",
            "172.16.0.1",
            "[fd00::1]",
            "raspberrypi",
            "RaspberryPi.local",
            "luz.home.arpa",
        ] {
            assert!(check(host), "{host}");
        }
        for host in [
            "luz.example",
            "192.168.1.10.example",
            "local.example",
            "8.8.8.8",
            "172.32.0.1",
            "[2001:db8::1]",
            "0.0.0.0",
        ] {
            assert!(!check(host), "{host}");
        }
    }
}
