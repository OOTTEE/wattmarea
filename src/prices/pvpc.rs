//! PVPC published by Red Eléctrica. Neither source needs a token.

use std::str::FromStr;

use anyhow::{Context, bail};
use async_trait::async_trait;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;

use super::{PricePoint, PriceProvider, slots};

pub struct Esios {
    http: reqwest::Client,
    base: String,
}

impl Esios {
    pub fn new(http: reqwest::Client, base: &str) -> Self {
        Self { http, base: base.into() }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "UPPERCASE")]
struct EsiosRow {
    #[serde(rename = "Dia")]
    dia: String,
    pcb: String,
    cym: String,
    /// Tolls and charges, already included in the price.
    teupcb: Option<String>,
    teucym: Option<String>,
}

fn spanish_decimal(s: &str) -> anyhow::Result<Decimal> {
    Decimal::from_str(&s.replace('.', "").replace(',', ".")).with_context(|| format!("invalid price: {s:?}"))
}

pub fn parse_esios(date: NaiveDate, body: &Value) -> anyhow::Result<Option<Vec<PricePoint>>> {
    let Some(rows) = body.get("PVPC") else {
        // Not published: HTTP 200 with {"message": "No values for specified archive"}.
        if body.get("message").is_some() {
            return Ok(None);
        }
        bail!("unknown ESIOS response");
    };
    let rows: Vec<EsiosRow> = serde_json::from_value(rows.clone())?;
    let expected = date.format("%d/%m/%Y").to_string();
    if rows.iter().any(|r| r.dia != expected) {
        bail!("ESIOS returned another day");
    }
    // The order is used instead of "Hora": days with a clock change have 23 or 25 rows.
    let column = |f: fn(&EsiosRow) -> &str| {
        rows.iter().map(|r| spanish_decimal(f(r))).collect::<anyhow::Result<Vec<_>>>()
    };
    let mut out = slots(date, "ES-PCB", "esios", &column(|r| &r.pcb)?)?;
    out.extend(slots(date, "ES-CYM", "esios", &column(|r| &r.cym)?)?);
    // Slots follow the order of the rows, first one zone and then the other.
    let tolls = rows.iter().map(|r| &r.teupcb).chain(rows.iter().map(|r| &r.teucym));
    for (p, toll) in out.iter_mut().zip(tolls) {
        p.toll_mwh = toll.as_deref().map(spanish_decimal).transpose()?;
    }
    Ok(Some(out))
}

#[async_trait]
impl PriceProvider for Esios {
    fn name(&self) -> &'static str {
        "esios"
    }

    async fn fetch_day(&self, date: NaiveDate) -> anyhow::Result<Option<Vec<PricePoint>>> {
        let url = format!("{}/archives/70/download_json?locale=es&date={date}", self.base);
        let body = self.http.get(url).send().await?.error_for_status()?.json().await?;
        parse_esios(date, &body)
    }
}

/// Fallback: it only publishes the mainland PVPC.
pub struct ApiDatos {
    http: reqwest::Client,
    base: String,
}

impl ApiDatos {
    pub fn new(http: reqwest::Client, base: &str) -> Self {
        Self { http, base: base.into() }
    }
}

const PVPC_ID: &str = "1001";

pub fn parse_apidatos(date: NaiveDate, body: &Value) -> anyhow::Result<Option<Vec<PricePoint>>> {
    if body.get("errors").is_some() {
        return Ok(None);
    }
    let included = body["included"].as_array().context("included is missing")?;
    let Some(series) = included.iter().find(|s| s["id"] == PVPC_ID) else {
        return Ok(None);
    };
    let values = series["attributes"]["values"]
        .as_array()
        .context("values are missing")?
        .iter()
        .map(|v| Decimal::from_str(&v["value"].to_string()).context("non-numeric value"))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(Some(slots(date, "ES-PCB", "apidatos", &values)?))
}

#[async_trait]
impl PriceProvider for ApiDatos {
    fn name(&self) -> &'static str {
        "apidatos"
    }

    fn splits_tolls(&self) -> bool {
        false
    }

    async fn fetch_day(&self, date: NaiveDate) -> anyhow::Result<Option<Vec<PricePoint>>> {
        let url = format!(
            "{}/es/datos/mercados/precios-mercados-tiempo-real?start_date={date}T00:00&end_date={date}T23:59&time_trunc=hour",
            self.base
        );
        // When not published it answers with an HTTP error and a JSON with "errors".
        let body = self.http.get(url).header("Accept", "application/json").send().await?.json().await?;
        parse_apidatos(date, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeDelta, TimeZone, Utc};

    fn json(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }
    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    #[test]
    fn both_sources_agree_on_a_normal_day() {
        let e = parse_esios(d(12, 24), &json("esios-2026-12-24.json")).unwrap().unwrap();
        let a = parse_apidatos(d(12, 24), &json("apidatos-2026-12-24.json")).unwrap().unwrap();
        let pcb: Vec<_> = e.iter().filter(|p| p.zone == "ES-PCB").collect();
        assert_eq!((e.len(), pcb.len(), a.len()), (48, 24, 24));
        assert_eq!(pcb[0].price_mwh, Decimal::new(18079, 2));
        assert_eq!(pcb[0].starts_at, Utc.with_ymd_and_hms(2026, 12, 23, 23, 0, 0).unwrap());
        for (x, y) in pcb.iter().zip(&a) {
            assert_eq!((x.starts_at, x.price_mwh), (y.starts_at, y.price_mwh));
        }
        let toll = |h: usize| pcb[h].toll_mwh;
        let eur = |cents| Some(Decimal::new(cents, 2));
        assert_eq!((toll(0), toll(8), toll(10)), (eur(329), eur(2927), eur(9755)));
        assert_eq!(a[0].toll_mwh, None);
    }

    #[test]
    fn clock_change_days_have_23_and_25_contiguous_hours() {
        for (date, file, n) in
            [(d(3, 29), "esios-2026-03-29.json", 23), (d(10, 25), "esios-2026-10-25.json", 25)]
        {
            let p = parse_esios(date, &json(file)).unwrap().unwrap();
            let p: Vec<_> = p.iter().filter(|p| p.zone == "ES-PCB").collect();
            assert_eq!(p.len(), n);
            assert!(p.windows(2).all(|w| w[1].starts_at - w[0].starts_at == TimeDelta::hours(1)));
        }
    }

    #[test]
    fn unpublished_wrong_day_and_garbage() {
        assert!(parse_esios(d(12, 27), &json("esios-unpublished.json")).unwrap().is_none());
        assert!(parse_apidatos(d(12, 27), &json("apidatos-unpublished.json")).unwrap().is_none());
        assert!(parse_esios(d(12, 25), &json("esios-2026-12-24.json")).is_err());
        assert!(parse_esios(d(12, 25), &serde_json::json!({})).is_err());
    }

    #[test]
    fn decimals() {
        assert_eq!(spanish_decimal("1.234,56").unwrap(), Decimal::new(123456, 2));
        assert_eq!(spanish_decimal("-5,1").unwrap(), Decimal::new(-51, 1));
        assert!(spanish_decimal("n/d").is_err());
    }
}
