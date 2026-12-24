//! API cloud de Shelly: envío de la tarifa en vivo y lectura del medidor.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, bail};
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{sync::Mutex, time::Instant};
use url::Url;

pub struct ShellyClient {
    http: reqwest::Client,
    base_override: Option<Url>,
    next_slot: Mutex<HashMap<String, Instant>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reading {
    pub channel: i16,
    pub power_w: f64,
    /// Energía importada acumulada.
    pub total_wh: f64,
}

/// Solo https y *.shelly.cloud: evita que un usuario dirija el servidor a otras redes.
fn check_host(url: &Url) -> anyhow::Result<()> {
    let ok = url.scheme() == "https"
        && url.host_str().is_some_and(|h| h.ends_with(".shelly.cloud"))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if !ok {
        bail!("La dirección debe ser https y de shelly.cloud");
    }
    Ok(())
}

/// Valida la URL que muestra la app: https://<servidor>/v2/users/pp-ltu/<token>
pub fn parse_tariff_url(raw: &str) -> anyhow::Result<Url> {
    let url: Url = raw.trim().parse().context("La URL de tarifa no es válida")?;
    check_host(&url)?;
    let parts: Vec<_> = url.path_segments().into_iter().flatten().collect();
    // Algunas guías usan "user" en lugar de "users".
    if !matches!(parts.as_slice(), ["v2", "users" | "user", "pp-ltu", token] if !token.is_empty())
        || url.query().is_some()
    {
        bail!("La URL debe tener la forma https://<servidor>.shelly.cloud/v2/users/pp-ltu/<token>");
    }
    Ok(url)
}

/// Acepta "shelly-21-eu.shelly.cloud" con o sin https:// y devuelve solo el host.
pub fn parse_server(raw: &str) -> anyhow::Result<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url: Url = full.parse().context("El servidor no es válido")?;
    check_host(&url)?;
    Ok(url.host_str().context("El servidor no es válido")?.to_owned())
}

/// Quita los espacios y saltos de línea que se cuelan al copiar la clave.
pub fn parse_auth_key(raw: &str) -> anyhow::Result<String> {
    let key: String = raw.split_whitespace().collect();
    if key.contains("://") || key.contains("pp-ltu") {
        bail!("Eso es la dirección de la tarifa en vivo. Aquí va la clave de autorización en la nube");
    }
    if key.is_empty() || key.len() > 500 {
        bail!("Falta la clave de autorización o no es válida");
    }
    Ok(key)
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Shelly no reconoce la clave en ese servidor. Copia de nuevo los dos datos de la misma pantalla de la app"
)]
struct KeyRejected;

/// Shelly usa el 401 tanto para una clave no válida como para el exceso de peticiones.
fn auth_error(status: u16, body: &Value) -> String {
    let errors = &body["errors"];
    if errors.get("max_req").is_some() {
        "Shelly: demasiadas peticiones. Espera un minuto y repite".into()
    } else {
        let codes: Vec<_> = errors.as_object().into_iter().flatten().map(|(k, _)| k.as_str()).collect();
        format!("Shelly denegó el acceso ({status} {})", codes.join(", "))
    }
}

/// Gen2+ (Pro EM): em1:N y em1data:N. Gen1 (Shelly EM): emeters[N].
pub fn parse_readings(status: &Value) -> Vec<Reading> {
    let mut out = Vec::new();
    if let Some(emeters) = status["emeters"].as_array() {
        for (i, m) in emeters.iter().enumerate() {
            if let (Some(power_w), Some(total_wh)) = (m["power"].as_f64(), m["total"].as_f64()) {
                out.push(Reading { channel: i as i16, power_w, total_wh });
            }
        }
        return out;
    }
    for channel in 0..4i16 {
        let em = &status[format!("em1:{channel}")];
        let data = &status[format!("em1data:{channel}")];
        if let (Some(power_w), Some(total_wh)) = (em["act_power"].as_f64(), data["total_act_energy"].as_f64())
        {
            out.push(Reading { channel, power_w, total_wh });
        }
    }
    out
}

impl ShellyClient {
    pub fn new(base_override: Option<Url>) -> anyhow::Result<Self> {
        if base_override.is_some() {
            tracing::warn!("SHELLY_BASE_URL activo: se usa un simulador, no Shelly");
        }
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("wattmarea")
                .build()?,
            base_override,
            next_slot: Mutex::default(),
        })
    }

    fn target(&self, mut url: Url) -> Url {
        if let Some(base) = &self.base_override {
            let path = url.path().to_owned();
            let query = url.query().map(str::to_owned);
            url = base.clone();
            url.set_path(&path);
            url.set_query(query.as_deref());
        }
        url
    }

    /// Envía el precio en €/kWh. Quien llama debe respetar el máximo de 1 por minuto.
    pub async fn push_price(&self, tariff_url: &Url, price: Decimal) -> anyhow::Result<()> {
        // Los errores de reqwest incluyen la URL, que contiene el token: se quita siempre.
        let res = self
            .http
            .post(self.target(tariff_url.clone()))
            .json(&json!({ "price": price }))
            .send()
            .await
            .map_err(|e| e.without_url())?;
        if !res.status().is_success() {
            bail!("Shelly respondió {}", res.status());
        }
        let body: Value = res.json().await.map_err(|e| e.without_url())?;
        // Shelly responde repitiendo el precio aceptado.
        let sent = f64::try_from(price)?;
        match body["price"].as_f64() {
            Some(p) if (p - sent).abs() < 0.0001 => Ok(()),
            Some(p) => bail!("Shelly guardó {p} en lugar de {sent}"),
            None => bail!("Shelly no confirmó el precio"),
        }
    }

    /// Lee todos los canales del medidor.
    pub async fn read(&self, server: &str, auth_key: &str, device: &str) -> anyhow::Result<Vec<Reading>> {
        let (online, status) = match self.status_v2(server, auth_key, device).await {
            // Shelly no siempre acepta la misma clave en las dos rutas.
            Err(e) if e.is::<KeyRejected>() => {
                let r = self.status_v1(server, auth_key, device).await?;
                tracing::info!("Shelly: clave rechazada en v2 y aceptada en v1");
                r
            }
            r => r?,
        };
        if online.as_i64() == Some(0) || online == false {
            bail!("El dispositivo está desconectado");
        }
        let readings = parse_readings(&status);
        if readings.is_empty() {
            // Solo nombres de campos, para poder dar soporte a otros modelos.
            let keys: Vec<_> = status.as_object().into_iter().flatten().map(|(k, _)| k).collect();
            tracing::warn!(?keys, "medidor no reconocido");
            bail!("El dispositivo no tiene un medidor compatible");
        }
        Ok(readings)
    }

    async fn status_v2(&self, server: &str, key: &str, device: &str) -> anyhow::Result<(Value, Value)> {
        let mut url: Url = format!("https://{server}/v2/devices/api/get").parse()?;
        url.query_pairs_mut().append_pair("auth_key", key);
        let body = json!({ "ids": [device], "select": ["status"] });
        let mut res = self.request(key, self.http.post(self.target(url)).json(&body)).await?;
        let dev = res
            .as_array_mut()
            .and_then(|a| {
                a.iter_mut().find(|d| d["id"].as_str().is_some_and(|i| i.eq_ignore_ascii_case(device)))
            })
            .context("El dispositivo no aparece en la cuenta")?;
        Ok((dev["online"].take(), dev["status"].take()))
    }

    /// Ruta clásica, marcada como obsoleta por Shelly.
    async fn status_v1(&self, server: &str, key: &str, device: &str) -> anyhow::Result<(Value, Value)> {
        let url: Url = format!("https://{server}/device/status").parse()?;
        let form = [("id", device), ("auth_key", key)];
        let mut res = self.request(key, self.http.post(self.target(url)).form(&form)).await?;
        if res["isok"] != true {
            bail!("El dispositivo no aparece en la cuenta");
        }
        Ok((res["data"]["online"].take(), res["data"]["device_status"].take()))
    }

    async fn request(&self, key: &str, req: reqwest::RequestBuilder) -> anyhow::Result<Value> {
        self.wait_turn(key).await;
        let res = req.send().await.map_err(|e| e.without_url())?;
        match res.status().as_u16() {
            200 => Ok(res.json().await.map_err(|e| e.without_url())?),
            s @ (401 | 403) => {
                let body: Value = res.json().await.unwrap_or_default();
                if body["errors"].get("invalid_token").is_some() {
                    return Err(KeyRejected.into());
                }
                bail!("{}", auth_error(s, &body));
            }
            429 => bail!("Shelly: demasiadas peticiones"),
            s => bail!("Shelly respondió {s}"),
        }
    }

    /// Una petición por segundo y cuenta.
    async fn wait_turn(&self, auth_key: &str) {
        let at = {
            let mut map = self.next_slot.lock().await;
            let now = Instant::now();
            map.retain(|_, t| *t > now);
            let slot = map.get(auth_key).copied().unwrap_or(now);
            map.insert(auth_key.to_owned(), slot + Duration::from_millis(1100));
            slot
        };
        tokio::time::sleep_until(at).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tariff_url_validation() {
        assert!(parse_tariff_url("https://shelly-21-eu.shelly.cloud/v2/users/pp-ltu/abc").is_ok());
        assert!(parse_tariff_url(" https://shelly-21-eu.shelly.cloud/v2/user/pp-ltu/abc ").is_ok());
        for bad in [
            "http://shelly-21-eu.shelly.cloud/v2/users/pp-ltu/abc",
            "https://evil.com/v2/users/pp-ltu/abc",
            "https://shelly.cloud.evil.com/v2/users/pp-ltu/abc",
            "https://evilshelly.cloud/v2/users/pp-ltu/abc",
            "https://a.shelly.cloud@evil.com/v2/users/pp-ltu/abc",
            "https://a.shelly.cloud:8443/v2/users/pp-ltu/abc",
            "https://a.shelly.cloud/v2/users/pp-ltu/",
            "https://a.shelly.cloud/device/relay",
            "https://127.0.0.1/v2/users/pp-ltu/abc",
        ] {
            assert!(parse_tariff_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn auth_key_cleanup_and_errors() {
        assert_eq!(parse_auth_key(" ab\ncd ef ").unwrap(), "abcdef");
        assert!(parse_auth_key("https://a.shelly.cloud/v2/users/pp-ltu/x").is_err());
        assert!(parse_auth_key("  ").is_err());
        let e = |code: &str| auth_error(401, &json!({"errors": {code: "x"}}));
        assert!(e("max_req").contains("demasiadas"));
        assert!(e("otro").contains("401 otro"));
    }

    #[test]
    fn server_forms() {
        for s in ["shelly-21-eu.shelly.cloud", "https://shelly-21-eu.shelly.cloud/"] {
            assert_eq!(parse_server(s).unwrap(), "shelly-21-eu.shelly.cloud");
        }
        assert!(parse_server("localhost").is_err());
    }

    #[test]
    fn readings_gen1_and_gen2() {
        let g1 = json!({"emeters": [{"power": 350.5, "total": 1200.0}, {"power": 0, "total": 3}]});
        assert_eq!(parse_readings(&g1).len(), 2);
        assert_eq!(parse_readings(&g1)[0], Reading { channel: 0, power_w: 350.5, total_wh: 1200.0 });
        let g2 = json!({
            "em1:0": {"act_power": 420.0}, "em1data:0": {"total_act_energy": 5000.5},
            "em1:1": {"act_power": 10.0}, "em1data:1": {"total_act_energy": 7.0}
        });
        assert_eq!(parse_readings(&g2)[1], Reading { channel: 1, power_w: 10.0, total_wh: 7.0 });
        assert!(parse_readings(&json!({"sys": {}})).is_empty());
    }
}
