//! API cloud de Shelly: envío de la tarifa en vivo y lectura del medidor.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, bail};
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{sync::Mutex, time::Instant};
use url::Url;

pub struct ShellyClient {
    http: reqwest::Client,
    base_override: Option<Url>,
    /// Por cuenta: cuándo se puede volver a preguntar. Bloqueado mientras hay una petición en curso.
    turns: Mutex<HashMap<String, Arc<Mutex<Instant>>>>,
    /// Claves que solo acepta la ruta clásica: evita repetir el rechazo en cada lectura.
    legacy_keys: Mutex<HashSet<String>>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Reading {
    pub channel: i16,
    pub power_w: f64,
    /// Energía importada acumulada.
    pub total_wh: f64,
    /// Potencia aparente. No la dan todos los modelos.
    pub apparent_va: Option<f64>,
    pub voltage: Option<f64>,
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

#[derive(Debug, thiserror::Error)]
#[error("Shelly: demasiadas peticiones. Espera un minuto y repite")]
struct TooManyRequests;

/// Pausa entre la respuesta de Shelly y la petición siguiente. El límite es de una por segundo.
const PAUSE: Duration = Duration::from_millis(1100);
/// Espera antes de repetir una petición rechazada por exceso.
const RETRY_PAUSE: Duration = Duration::from_millis(2500);

/// Shelly usa el 401 tanto para una clave no válida como para el exceso de peticiones.
fn auth_error(status: u16, body: &Value) -> anyhow::Error {
    let errors = &body["errors"];
    if errors.get("invalid_token").is_some() {
        KeyRejected.into()
    } else if errors.get("max_req").is_some() {
        TooManyRequests.into()
    } else {
        let codes: Vec<_> = errors.as_object().into_iter().flatten().map(|(k, _)| k.as_str()).collect();
        anyhow::anyhow!("Shelly denegó el acceso ({status} {})", codes.join(", "))
    }
}

/// Gen2+: em1:N con em1data:N (Pro EM), switch:N y pm1:N (enchufes y relés con medición).
/// Gen1: emeters[N] (Shelly EM) y meters[N] (enchufes).
pub fn parse_readings(status: &Value) -> Vec<Reading> {
    let mut out = Vec::new();
    if let Some(emeters) = status["emeters"].as_array() {
        for (i, m) in emeters.iter().enumerate() {
            if let (Some(power_w), Some(total_wh)) = (m["power"].as_f64(), m["total"].as_f64()) {
                out.push(Reading {
                    channel: i as i16,
                    power_w,
                    total_wh,
                    apparent_va: m["reactive"].as_f64().map(|q| power_w.hypot(q)),
                    voltage: m["voltage"].as_f64(),
                });
            }
        }
        return out;
    }
    for channel in 0..4i16 {
        let part = |name: &str| &status[format!("{name}:{channel}")];
        let em = part("em1");
        let found = [
            (em, em["act_power"].as_f64(), part("em1data")["total_act_energy"].as_f64()),
            (part("switch"), part("switch")["apower"].as_f64(), part("switch")["aenergy"]["total"].as_f64()),
            (part("pm1"), part("pm1")["apower"].as_f64(), part("pm1")["aenergy"]["total"].as_f64()),
        ]
        .into_iter()
        .find_map(|(v, power, total)| Some((v, power?, total?)));
        if let Some((v, power_w, total_wh)) = found {
            let voltage = v["voltage"].as_f64();
            let by_current = voltage.zip(v["current"].as_f64()).map(|(v, a)| v * a);
            let apparent_va = v["aprt_power"].as_f64().or(by_current);
            out.push(Reading { channel, power_w, total_wh, apparent_va, voltage });
        }
    }
    if out.is_empty() {
        for (i, m) in status["meters"].as_array().into_iter().flatten().enumerate() {
            if let (Some(power_w), Some(watt_min)) = (m["power"].as_f64(), m["total"].as_f64()) {
                out.push(Reading {
                    channel: i as i16,
                    power_w,
                    total_wh: watt_min / 60.0,
                    ..Default::default()
                });
            }
        }
    }
    out
}

/// Máximo de dispositivos por petición en la v2.
pub const MAX_DEVICES: usize = 10;

fn readings_of(online: &Value, status: &Value) -> anyhow::Result<Vec<Reading>> {
    if online.as_i64() == Some(0) || *online == false {
        bail!("El dispositivo está desconectado");
    }
    let readings = parse_readings(status);
    if readings.is_empty() {
        // Solo nombres de campos, para poder dar soporte a otros modelos.
        let keys: Vec<_> = status.as_object().into_iter().flatten().map(|(k, _)| k).collect();
        tracing::warn!(?keys, "medidor no reconocido");
        bail!("El dispositivo no tiene un medidor compatible");
    }
    Ok(readings)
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
            turns: Mutex::default(),
            legacy_keys: Mutex::default(),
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

    /// Lee todos los canales de un dispositivo.
    pub async fn read(&self, server: &str, auth_key: &str, device: &str) -> anyhow::Result<Vec<Reading>> {
        self.read_many(server, auth_key, &[device]).await?.remove(0)
    }

    /// Lee varios dispositivos de una cuenta, como mucho `MAX_DEVICES`. El resultado sigue su orden.
    /// Un dispositivo que falla no impide leer los demás.
    pub async fn read_many(
        &self,
        server: &str,
        auth_key: &str,
        devices: &[&str],
    ) -> anyhow::Result<Vec<anyhow::Result<Vec<Reading>>>> {
        if !self.legacy_keys.lock().await.contains(auth_key) {
            match self.status_v2(server, auth_key, devices).await {
                // Shelly no siempre acepta la misma clave en las dos rutas.
                Err(e) if e.is::<KeyRejected>() => {}
                r => return r,
            }
        }
        let mut out = Vec::new();
        for device in devices {
            match self.status_v1(server, auth_key, device).await {
                Ok((online, status)) => out.push(readings_of(&online, &status)),
                Err(e) if e.is::<KeyRejected>() => {
                    self.legacy_keys.lock().await.remove(auth_key);
                    return Err(e);
                }
                Err(e) => out.push(Err(e)),
            }
        }
        if out.iter().any(Result::is_ok) && self.legacy_keys.lock().await.insert(auth_key.to_owned()) {
            tracing::info!("Shelly: clave rechazada en v2 y aceptada en v1");
        }
        Ok(out)
    }

    async fn status_v2(
        &self,
        server: &str,
        key: &str,
        devices: &[&str],
    ) -> anyhow::Result<Vec<anyhow::Result<Vec<Reading>>>> {
        let mut url: Url = format!("https://{server}/v2/devices/api/get").parse()?;
        url.query_pairs_mut().append_pair("auth_key", key);
        let body = json!({ "ids": devices, "select": ["status"] });
        let res = self.request(key, self.http.post(self.target(url)).json(&body)).await?;
        let list = res.as_array().context("Shelly envió una respuesta que no se entiende")?;
        Ok(devices
            .iter()
            .map(|id| {
                let dev = list
                    .iter()
                    .find(|d| d["id"].as_str().is_some_and(|i| i.eq_ignore_ascii_case(id)))
                    .context("El dispositivo no aparece en la cuenta")?;
                readings_of(&dev["online"], &dev["status"])
            })
            .collect())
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

    /// Una petición a la vez por cuenta, con una pausa contada desde la respuesta anterior: si se
    /// contara desde el envío, una conexión lenta haría que dos llegaran juntas a Shelly.
    async fn request(&self, key: &str, req: reqwest::RequestBuilder) -> anyhow::Result<Value> {
        let turn = self.turn(key).await;
        let mut free_at = turn.lock().await;
        tokio::time::sleep_until(*free_at).await;
        let again = req.try_clone();
        let mut res = send(req).await;
        // La app de Shelly u otro programa con la misma clave también gastan el límite.
        if let (Err(e), Some(again)) = (&res, again)
            && e.is::<TooManyRequests>()
        {
            tokio::time::sleep(RETRY_PAUSE).await;
            res = send(again).await;
        }
        *free_at = Instant::now() + PAUSE;
        res
    }

    async fn turn(&self, key: &str) -> Arc<Mutex<Instant>> {
        let mut map = self.turns.lock().await;
        let now = Instant::now();
        // Se olvidan las cuentas sin peticiones en curso ni pausa pendiente.
        map.retain(|_, t| Arc::strong_count(t) > 1 || t.try_lock().is_ok_and(|at| *at > now));
        map.entry(key.to_owned()).or_insert_with(|| Arc::new(Mutex::new(now))).clone()
    }
}

async fn send(req: reqwest::RequestBuilder) -> anyhow::Result<Value> {
    // Los errores de reqwest incluyen la URL, que contiene la clave.
    let res = req.send().await.map_err(|e| e.without_url())?;
    match res.status().as_u16() {
        200 => Ok(res.json().await.map_err(|e| e.without_url())?),
        s @ (401 | 403) => Err(auth_error(s, &res.json().await.unwrap_or_default())),
        429 => Err(TooManyRequests.into()),
        s => bail!("Shelly respondió {s}"),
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
        let e = |code: &str| auth_error(401, &json!({"errors": {code: "x"}})).to_string();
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
        assert_eq!(
            parse_readings(&g1)[0],
            Reading { channel: 0, power_w: 350.5, total_wh: 1200.0, ..Default::default() }
        );
        let g2 = json!({
            "em1:0": {"act_power": 420.0}, "em1data:0": {"total_act_energy": 5000.5},
            "em1:1": {"act_power": 10.0}, "em1data:1": {"total_act_energy": 7.0}
        });
        assert_eq!(
            parse_readings(&g2)[1],
            Reading { channel: 1, power_w: 10.0, total_wh: 7.0, ..Default::default() }
        );
        assert!(parse_readings(&json!({"sys": {}})).is_empty());
    }

    #[test]
    fn readings_of_plugs_and_apparent_power() {
        let one = |v| parse_readings(&v).remove(0);
        let plug = one(json!({"switch:0": {
            "apower": 100.0, "voltage": 230.0, "current": 0.5, "aenergy": {"total": 42.0}}}));
        assert_eq!((plug.total_wh, plug.apparent_va, plug.voltage), (42.0, Some(115.0), Some(230.0)));
        let pm = one(json!({"pm1:0": {"apower": 8.0, "aenergy": {"total": 1.0}}}));
        assert_eq!((pm.power_w, pm.apparent_va), (8.0, None));
        // La primera generación cuenta en vatios-minuto.
        let old = one(json!({"meters": [{"power": 60.0, "total": 600}]}));
        assert_eq!(old.total_wh, 10.0);
        let em = one(json!({"em1:0": {"act_power": 300.0, "aprt_power": 310.0, "voltage": 231.0},
                            "em1data:0": {"total_act_energy": 5.0}, "switch:0": {"output": false}}));
        assert_eq!(em.apparent_va, Some(310.0));
        let em =
            one(json!({"emeters": [{"power": 30.0, "reactive": -40.0, "voltage": 229.0, "total": 1.0}]}));
        assert_eq!(em.apparent_va, Some(50.0));
        // Un relé sin medición no es un medidor.
        assert!(parse_readings(&json!({"switch:0": {"output": true}, "meters": [{"power": 0}]})).is_empty());
    }

    const STATUS: &str = r#"[{"id":"em","online":1,"status":{"em1:0":{"act_power":1.0},"em1data:0":{"total_act_energy":2.0}}}]"#;

    /// Dos lecturas a la vez, con la primera respuesta lenta: la segunda espera a que termine.
    #[tokio::test]
    async fn requests_are_spaced_from_the_previous_response() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
        const SLOW: Duration = Duration::from_millis(1500);
        let server = MockServer::start().await;
        let arrivals = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = arrivals.clone();
        Mock::given(any())
            .respond_with(move |_: &wiremock::Request| {
                log.lock().unwrap().push(std::time::Instant::now());
                ResponseTemplate::new(200).set_body_raw(STATUS, "application/json").set_delay(SLOW)
            })
            .mount(&server)
            .await;
        let c = ShellyClient::new(Some(server.uri().parse().unwrap())).unwrap();
        let (a, b) = tokio::join!(c.read("x", "k", "em"), c.read("x", "k", "em"));
        assert!(a.is_ok() && b.is_ok());
        let at = arrivals.lock().unwrap().clone();
        assert_eq!(at.len(), 2);
        assert!(at[1] - at[0] >= SLOW + Duration::from_secs(1), "{:?}", at[1] - at[0]);
    }

    #[tokio::test]
    async fn too_many_requests_is_retried_once() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
        // Shelly lo indica de dos formas.
        let limit = [
            ResponseTemplate::new(429),
            ResponseTemplate::new(401).set_body_json(json!({"errors": {"max_req": "x"}})),
        ];
        let checks = limit.map(|refused| async move {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(refused.clone()).up_to_n_times(1).mount(&server).await;
            Mock::given(any())
                .respond_with(ResponseTemplate::new(200).set_body_raw(STATUS, "application/json"))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            Mock::given(any()).respond_with(refused).mount(&server).await;
            let c = ShellyClient::new(Some(server.uri().parse().unwrap())).unwrap();
            assert_eq!(c.read("x", "k", "em").await.unwrap()[0].power_w, 1.0);
            // Si sigue rechazando, no insiste.
            assert!(c.read("x", "k", "em").await.unwrap_err().is::<TooManyRequests>());
            assert_eq!(server.received_requests().await.unwrap().len(), 4);
        });
        let [a, b] = checks;
        tokio::join!(a, b);
    }
}
