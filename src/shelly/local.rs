//! Reading a first-generation Shelly on the home network, without its cloud.
//!
//! The address comes from the user, so the server only connects to `LOCAL_NETWORK`, on port 80, to fixed
//! paths and without following redirects.

use std::{net::Ipv4Addr, str::FromStr, time::Duration};

use anyhow::{Context, bail};
use reqwest::StatusCode;
use serde::Serialize;
use serde_json::Value;
use tokio::task::JoinSet;
use url::Url;
use utoipa::ToSchema;

use super::{ShellyClient, readings_of};
use crate::meters::Reading;

/// A private network of 256 addresses at most: `192.168.1.0/24`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalNetwork {
    base: u32,
    prefix: u32,
}

impl FromStr for LocalNetwork {
    type Err = anyhow::Error;

    fn from_str(raw: &str) -> anyhow::Result<Self> {
        let (ip, prefix) = raw.trim().split_once('/').context("the size is missing, as in 192.168.1.0/24")?;
        let ip: Ipv4Addr = ip.parse().context("only IPv4 networks")?;
        let prefix: u32 = prefix.parse().context("the size is not a number")?;
        if !(24..=32).contains(&prefix) {
            bail!("the size must be between /24 and /32");
        }
        if !ip.is_private() {
            bail!("it is not a private network");
        }
        Ok(Self { base: ip.to_bits() & Self::mask(prefix), prefix })
    }
}

impl LocalNetwork {
    fn mask(prefix: u32) -> u32 {
        u32::MAX << (32 - prefix)
    }

    /// The addresses a device can have: without the network's own nor the broadcast one.
    fn hosts(self) -> impl Iterator<Item = Ipv4Addr> {
        let last = self.base | !Self::mask(self.prefix);
        let edge = u32::from(self.prefix < 31);
        (self.base + edge..=last - edge).map(Ipv4Addr::from_bits)
    }

    /// Checks an address typed by the user. Only the plain form: no names, ports or paths.
    pub fn parse_address(self, raw: &str) -> anyhow::Result<String> {
        let ip: Ipv4Addr = raw.trim().parse().context("La dirección debe ser como 192.168.1.50")?;
        if !self.hosts().any(|h| h == ip) {
            bail!("Esa dirección no está en la red local de este servidor");
        }
        Ok(ip.to_string())
    }
}

/// Joins the user and the password to store them. Empty if the device doesn't ask for them.
pub fn parse_login(user: &str, password: &str) -> anyhow::Result<String> {
    let user = user.trim();
    if password.is_empty() {
        return Ok(String::new());
    }
    if user.is_empty() || user.contains(':') || user.len() > 100 || password.len() > 200 {
        bail!("El usuario o la contraseña no son válidos");
    }
    Ok(format!("{user}:{password}"))
}

/// Whether two identifiers are of the same device. Some first-generation ones only use the end of the MAC.
pub fn same_device(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    a == b || (a.len().min(b.len()) >= 6 && (a.ends_with(&b) || b.ends_with(&a)))
}

/// A Shelly found on the network.
#[derive(Debug, Serialize, PartialEq, ToSchema)]
pub struct FoundShelly {
    address: String,
    model: String,
    needs_password: bool,
    /// It can be read on the network: only the first generation.
    supported: bool,
}

fn model_name(code: &str) -> &str {
    match code {
        "SHEM" => "Shelly EM",
        "SHEM-3" => "Shelly 3EM",
        "SHPLG-S" | "SHPLG2-1" => "Shelly Plug",
        "SHSW-1" => "Shelly 1",
        "SHSW-PM" => "Shelly 1PM",
        "SHSW-L" => "Shelly 1L",
        "SHSW-25" => "Shelly 2.5",
        "SHDM-1" | "SHDM-2" => "Shelly Dimmer",
        other => other,
    }
}

const DISCOVER_TIMEOUT: Duration = Duration::from_secs(3);
const READ_TIMEOUT: Duration = Duration::from_secs(8);
const PARALLEL: usize = 64;
/// The full state of a Shelly takes about 2 KB.
const MAX_BODY: usize = 64 * 1024;

/// Any device on the network can answer: neither its size nor its content can be trusted.
async fn small_json(mut res: reqwest::Response) -> anyhow::Result<Value> {
    let mut body = Vec::new();
    while let Some(part) = res.chunk().await.map_err(|e| e.without_url())? {
        if body.len() + part.len() > MAX_BODY {
            bail!("La respuesta es demasiado grande");
        }
        body.extend_from_slice(&part);
    }
    serde_json::from_slice(&body).context("La respuesta no es de un Shelly")
}

/// Every Shelly answers this without a password, whichever its generation.
async fn identify(req: reqwest::RequestBuilder, address: Ipv4Addr) -> Option<FoundShelly> {
    let res = req.timeout(DISCOVER_TIMEOUT).send().await.ok()?;
    let v = small_json(res.error_for_status().ok()?).await.ok()?;
    v["mac"].as_str()?;
    let second = v["gen"].as_i64().is_some_and(|g| g > 1);
    let code = if second { v["app"].as_str().or(v["model"].as_str()) } else { v["type"].as_str() };
    Some(FoundShelly {
        address: address.to_string(),
        model: model_name(code?).chars().take(40).collect(),
        needs_password: v[if second { "auth_en" } else { "auth" }] == true,
        supported: !second,
    })
}

impl ShellyClient {
    fn local_url(&self, address: &str, path: &str) -> anyhow::Result<Url> {
        Ok(self.target(format!("http://{address}/{path}").parse()?))
    }

    /// Asks every address on the network. Not mDNS: it doesn't reach inside a container.
    pub async fn discover(&self, network: LocalNetwork) -> anyhow::Result<Vec<FoundShelly>> {
        // One search at a time.
        let _turn = self.searching.lock().await;
        let mut found = Vec::new();
        let mut running = JoinSet::new();
        for ip in network.hosts() {
            if running.len() >= PARALLEL
                && let Some(r) = running.join_next().await
            {
                found.extend(r?);
            }
            let req = self.http.get(self.local_url(&ip.to_string(), "shelly")?);
            running.spawn(identify(req, ip));
        }
        while let Some(r) = running.join_next().await {
            found.extend(r?);
        }
        // Energy meters first.
        found.sort_by_key(|f: &FoundShelly| {
            (!f.model.ends_with("EM"), !f.supported, f.address.parse::<Ipv4Addr>().ok())
        });
        Ok(found)
    }

    /// Reads every channel of a device and returns its MAC too, to know which one has answered.
    pub async fn read_local(
        &self,
        network: Option<LocalNetwork>,
        address: &str,
        login: &str,
    ) -> anyhow::Result<(String, Vec<Reading>)> {
        // Checked on every reading: the setting may have changed since the meter was added.
        let address =
            network.context("La lectura por la red local está desactivada")?.parse_address(address)?;
        // These devices handle few connections at once.
        let turn = self.turn(&address).await;
        let _turn = turn.lock().await;
        let mut req = self.http.get(self.local_url(&address, "status")?).timeout(READ_TIMEOUT);
        if let Some((user, password)) = login.split_once(':') {
            req = req.basic_auth(user, Some(password));
        }
        let res = req.send().await.map_err(|e| {
            tracing::debug!(error = %e.without_url(), "local Shelly not reached");
            anyhow::anyhow!("El Shelly no responde en {address}. Comprueba que no ha cambiado de dirección")
        })?;
        match res.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED if login.is_empty() => bail!("El Shelly pide usuario y contraseña"),
            StatusCode::UNAUTHORIZED => bail!("El Shelly no acepta ese usuario y contraseña"),
            StatusCode::NOT_FOUND => {
                bail!("En {address} no hay un Shelly de primera generación. Los demás se leen por la nube")
            }
            s => bail!("El Shelly respondió {}", s.as_u16()),
        }
        let status = small_json(res).await?;
        let mac = status["mac"].as_str().context("La respuesta no es de un Shelly")?.to_ascii_lowercase();
        if mac.len() != 12 || !mac.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("La respuesta no es de un Shelly");
        }
        Ok((mac, readings_of(&Value::Null, &status)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{basic_auth, path},
    };

    fn net(raw: &str) -> LocalNetwork {
        raw.parse().unwrap()
    }

    #[test]
    fn only_small_private_networks() {
        for bad in ["8.8.8.0/24", "127.0.0.0/24", "169.254.169.0/24", "10.0.0.0/8", "192.168.1.0", "::1/128"]
        {
            assert!(bad.parse::<LocalNetwork>().is_err(), "{bad}");
        }
        assert_eq!(net("192.168.1.77/24"), net("192.168.1.0/24"));
        assert_eq!(net("192.168.1.0/24").hosts().count(), 254);
        assert_eq!(net("192.168.1.5/32").hosts().collect::<Vec<_>>(), [Ipv4Addr::new(192, 168, 1, 5)]);
    }

    #[test]
    fn addresses_outside_the_network_are_rejected() {
        let n = net("192.168.1.0/24");
        assert_eq!(n.parse_address(" 192.168.1.50 ").unwrap(), "192.168.1.50");
        for bad in [
            "192.168.2.50",
            "127.0.0.1",
            "169.254.169.254",
            "192.168.1.0",
            "192.168.1.255",
            "192.168.1.50:5432",
            "192.168.1.50/x",
            "a@192.168.1.50",
            "shelly.local",
            "::ffff:192.168.1.50",
            "",
        ] {
            assert!(n.parse_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn identifiers_and_logins() {
        assert!(same_device("AABBCCDDEEFF", "aabbccddeeff"));
        assert!(same_device("ddeeff", "aabbccddeeff"));
        assert!(!same_device("aabbccddee00", "aabbccddeeff"));
        assert!(!same_device("ff", "aabbccddeeff"));
        assert!(!same_device("", "aabbccddeeff"));
        assert_eq!(parse_login("admin", "").unwrap(), "");
        assert_eq!(parse_login("admin", "a:b").unwrap(), "admin:a:b");
        assert!(parse_login("ad:min", "x").is_err());
    }

    async fn client() -> (MockServer, ShellyClient) {
        let server = MockServer::start().await;
        let client = ShellyClient::new(Some(server.uri().parse().unwrap())).unwrap();
        (server, client)
    }

    #[tokio::test]
    async fn reads_with_and_without_a_password() {
        let (server, c) = client().await;
        let n = Some(net("192.168.1.0/24"));
        let status = json!({"mac": "AABBCCDDEEFF", "emeters": [{"power": 300.0, "total": 9.0}]});
        Mock::given(path("/status"))
            .and(basic_auth("admin", "secreta"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&status))
            .mount(&server)
            .await;
        Mock::given(path("/status"))
            .respond_with(ResponseTemplate::new(401))
            .with_priority(9)
            .mount(&server)
            .await;
        let read = async |login| c.read_local(n, "192.168.1.5", login).await;
        let (mac, readings) = read("admin:secreta").await.unwrap();
        assert_eq!((mac.as_str(), readings[0].power_w), ("aabbccddeeff", 300.0));
        let wrong = read("admin:mala").await.unwrap_err().to_string();
        assert!(wrong.contains("no acepta") && !wrong.contains("mala"));
        assert!(read("").await.unwrap_err().to_string().contains("pide usuario"));
        // Without the setting, or outside its network, nothing is even asked.
        let asked = server.received_requests().await.unwrap().len();
        assert!(c.read_local(None, "192.168.1.5", "").await.is_err());
        assert!(c.read_local(n, "192.168.2.5", "").await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), asked);
    }

    #[tokio::test]
    async fn does_not_trust_what_answers() {
        for answer in [
            ResponseTemplate::new(302).insert_header("location", "http://127.0.0.1/admin"),
            ResponseTemplate::new(200).set_body_string("x".repeat(MAX_BODY + 1)),
            ResponseTemplate::new(200).set_body_string("<html>"),
            ResponseTemplate::new(200).set_body_json(json!({"emeters": [{"power": 1.0, "total": 1.0}]})),
        ] {
            let (server, c) = client().await;
            Mock::given(path("/status")).respond_with(answer).mount(&server).await;
            assert!(c.read_local(Some(net("192.168.1.0/24")), "192.168.1.5", "").await.is_err());
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn finds_both_generations() {
        let one = net("192.168.1.5/32");
        for (answer, model, needs_password, supported) in [
            (json!({"type": "SHEM", "mac": "A", "auth": true}), "Shelly EM", true, true),
            (json!({"app": "PlusI4", "mac": "A", "gen": 2, "auth_en": false}), "PlusI4", false, false),
        ] {
            let (server, c) = client().await;
            Mock::given(path("/shelly"))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(&server)
                .await;
            let address = "192.168.1.5".to_owned();
            assert_eq!(
                c.discover(one).await.unwrap(),
                [FoundShelly { address, model: model.into(), needs_password, supported }]
            );
        }
        let (_server, c) = client().await;
        assert!(c.discover(one).await.unwrap().is_empty());
    }
}
