use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::User;
use crate::{
    AppState,
    assistant::{
        self, fridge,
        known::{self, Hours, Known},
    },
    bill::Contract,
    energy::{self, HourCost, Total},
    error::{AppError, AppResult},
    prices::{Zone, day_bounds},
    standby,
    usage::{self, Range},
};

pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let today = zone.today(Utc::now());
    let month = today.with_day(1).expect("el día 1 existe");
    let mut days = energy::days(&s.db, user.id, zone, month, today + Days::new(1)).await?;
    let contract = Contract::load(&s.db, user.id).await?;
    contract.add_fixed(&mut days);
    let last = energy::last_power(&s.db, user.id).await?;
    Ok(Json(json!({
        "power": last.map(|(at, w)| json!({ "at": at, "watts": w })),
        "today": days.get(&today).cloned().unwrap_or_default(),
        "month": Total::sum(days.values()),
        // Sin él no se conoce la parte fija.
        "contract": contract.configured(),
    })))
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum View {
    Day,
    Month,
    Year,
}

#[derive(Deserialize)]
pub struct HistoryQuery {
    view: View,
    date: Option<NaiveDate>,
}

/// Periodo pedido: días `[from, to)` en la zona de la cuenta.
struct Period {
    view: View,
    date: NaiveDate,
    today: NaiveDate,
    from: NaiveDate,
    to: NaiveDate,
}

impl Period {
    fn new(q: &HistoryQuery, zone: &Zone) -> AppResult<Self> {
        let today = zone.today(Utc::now());
        let date = q.date.unwrap_or(today);
        if date > today || date.year() < 2000 {
            return Err(AppError::bad("Esa fecha no está en el histórico."));
        }
        let month = date.with_day(1).expect("el día 1 existe");
        let year = month.with_month(1).expect("enero existe");
        let (from, to) = match q.view {
            View::Day => (date, date + Days::new(1)),
            View::Month => (month, month + Months::new(1)),
            View::Year => (year, year + Months::new(12)),
        };
        Ok(Self { view: q.view, date, today, from, to })
    }

    fn bounds(&self, zone: &Zone) -> (DateTime<Utc>, DateTime<Utc>) {
        (day_bounds(self.from, zone.tz).0, day_bounds(self.to, zone.tz).0)
    }

    /// Barra de la gráfica en la que cae una hora: la hora, el día o el primer día del mes.
    fn bucket(&self, hour: DateTime<Utc>, zone: &Zone) -> String {
        let day = hour.with_timezone(&zone.tz).date_naive();
        match self.view {
            View::Day => hour.to_rfc3339(),
            View::Month => day.to_string(),
            View::Year => day.with_day(1).expect("el día 1 existe").to_string(),
        }
    }

    /// Datos comunes de las respuestas.
    async fn describe(&self, s: &AppState, user: &User, out: &mut Value) -> AppResult<()> {
        let zone = user.zone();
        let first = energy::first_hour(&s.db, user.id).await?;
        out["view"] = json!(self.view);
        out["date"] = json!(self.date);
        out["today"] = json!(self.today);
        out["first"] = json!(first.map(|h| h.with_timezone(&zone.tz).date_naive()));
        out["timezone"] = json!(zone.tz.name());
        Ok(())
    }
}

pub async fn history(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let p = Period::new(&q, zone)?;
    let contract = Contract::load(&s.db, user.id).await?;
    let mut out = match p.view {
        View::Day => {
            let (from, to) = p.bounds(zone);
            let hours = energy::hours(&s.db, user.id, from, to).await?;
            let mut total = Total::of(&hours);
            if !hours.is_empty() {
                total.fixed = contract.fixed_day(p.from).unwrap_or_default();
            }
            let samples: Vec<(DateTime<Utc>, f64)> = energy::samples(&s.db, user.id, from, to).await?;
            json!({
                "from": from,
                "to": to,
                "hours": hours.iter().map(|h| json!({
                    "at": h.hour, "total": Total::of(std::slice::from_ref(h)),
                })).collect::<Vec<_>>(),
                "samples": samples,
                "total": total,
            })
        }
        View::Month => {
            let mut days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            contract.add_fixed(&mut days);
            json!({
                "days": days.iter().map(|(d, t)| json!({ "date": d, "total": t })).collect::<Vec<_>>(),
                "total": Total::sum(days.values()),
            })
        }
        View::Year => {
            let mut days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            contract.add_fixed(&mut days);
            let months: Vec<_> = (0..12)
                .map(|m| p.from + Months::new(m))
                .filter_map(|m| {
                    let mut of_month =
                        days.iter().filter(|(d, _)| d.month() == m.month()).map(|(_, t)| t).peekable();
                    of_month.peek()?;
                    Some(json!({ "date": m, "total": Total::sum(of_month) }))
                })
                .collect();
            json!({ "months": months, "total": Total::sum(days.values()) })
        }
    };
    p.describe(&s, &user, &mut out).await?;
    Ok(Json(out))
}

/// Aparatos reconocidos por el asistente con su consumo de cada hora.
/// `measured` es lo que mide cada pinza excluida; se usa para no contar de más.
async fn estimates(
    s: &AppState,
    user: Uuid,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    measured: &[energy::DeviceHour],
) -> AppResult<Vec<(Known, Vec<HourCost>)>> {
    let house = energy::hours(&s.db, user, from, to).await?;
    let mut list: Vec<(Known, Hours)> = known::known(&s.db, user, from, to)
        .await?
        .into_iter()
        .map(|k| {
            let h = k.hours();
            (k, h)
        })
        .collect();
    let fridge = fridge::hours(&s.db, user, house.iter().map(|h| h.hour), (from, to)).await?;
    if !fridge.is_empty() {
        let kind = fridge::KIND.into();
        list.push((Known { kind, meter: None, uses: 0, spans: Vec::new() }, fridge));
    }
    if list.is_empty() {
        return Ok(Vec::new());
    }
    // Lo que queda por repartir: la casa sin sus pinzas, y cada pinza por separado.
    let mut available: BTreeMap<Option<String>, Hours> = BTreeMap::new();
    available.insert(None, house.iter().map(|h| (h.hour, h.wh)).collect());
    for h in measured {
        if let Some(wh) = available.get_mut(&None).and_then(|a| a.get_mut(&h.hour.hour)) {
            *wh -= h.hour.wh;
        }
        let meter = Some(format!("{}:{}", h.shelly_id, h.channel));
        *available.entry(meter).or_default().entry(h.hour.hour).or_default() += h.hour.wh;
    }
    let nothing = Hours::new();
    let places: BTreeSet<Option<String>> =
        list.iter().map(|(k, _)| k.meter.as_ref().map(|m| m.0.clone())).collect();
    for place in places {
        let mut parts: Vec<&mut Hours> = list
            .iter_mut()
            .filter(|(k, _)| k.meter.as_ref().map(|m| &m.0) == place.as_ref())
            .map(|(_, h)| h)
            .collect();
        known::cap(&mut parts, available.get(&place).unwrap_or(&nothing));
    }
    let prices = usage::hour_prices(&s.db, user, from, to).await?;
    Ok(list
        .into_iter()
        .map(|(k, hours)| {
            let costs = hours.into_iter().map(|(hour, wh)| {
                let (cost, cost_base) = usage::price_wh(wh, prices.get(&hour));
                HourCost { hour, wh, estimated: true, cost, cost_base }
            });
            (k, costs.collect())
        })
        .collect())
}

/// Parte del consumo de la casa que se sabe de qué aparato es, desde que hay lecturas rápidas.
pub async fn identified(s: &AppState, user: &User, now: DateTime<Utc>) -> AppResult<Option<Value>> {
    let first: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT min(f.taken_at) FROM power_fine f JOIN devices d ON d.id = f.device_id WHERE d.user_id = $1",
    )
    .bind(user.id)
    .fetch_one(&s.db)
    .await?;
    let Some(from) = first.map(known::hour) else { return Ok(None) };
    let total = Total::of(&energy::hours(&s.db, user.id, from, now).await?).kwh;
    let measured = energy::device_hours(&s.db, user.id, from, now).await?;
    let detected = estimates(s, user.id, (from, now), &measured).await?;
    // De una pinza con varios aparatos solo cuenta lo reconocido dentro de ella.
    let groups: BTreeSet<(String, i16)> = energy::devices(&s.db, user.id)
        .await?
        .into_iter()
        .filter(|d| d.appliances.len() > 1)
        .map(|d| (d.shelly_id, d.channel))
        .collect();
    let single = measured.iter().filter(|h| !groups.contains(&(h.shelly_id.clone(), h.channel)));
    let wh = single.map(|h| h.hour.wh).sum::<f64>()
        + detected.iter().flat_map(|(_, hours)| hours).map(|h| h.wh).sum::<f64>();
    Ok((total > 0.0).then(|| json!({ "from": from, "kwh": (wh / 1000.0).min(total), "total_kwh": total })))
}

/// Consumo de cada pinza excluida del total, de cada aparato reconocido y del resto de la casa.
pub async fn devices(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let p = Period::new(&q, zone)?;
    let (from, to) = p.bounds(zone);
    // Todas las barras del periodo, también aquellas en las que un dispositivo no gastó.
    let (total, slots): (Total, BTreeSet<String>) = match p.view {
        View::Day => {
            let hours = energy::hours(&s.db, user.id, from, to).await?;
            (Total::of(&hours), hours.iter().map(|h| p.bucket(h.hour, zone)).collect())
        }
        _ => {
            let days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            let slots = days.keys().map(|d| p.bucket(day_bounds(*d, zone.tz).0, zone)).collect();
            (Total::sum(days.values()), slots)
        }
    };
    let hours = energy::device_hours(&s.db, user.id, from, to).await?;
    let estimates = estimates(&s, user.id, (from, to), &hours).await?;
    let mut measured = Total::default();
    let mut list = Vec::new();
    for (k, hours) in estimates.iter().filter(|(k, h)| k.meter.is_none() && !h.is_empty()) {
        let total = Total::of(hours);
        let mut series: BTreeMap<String, Total> = BTreeMap::new();
        hours.iter().for_each(|h| series.entry(p.bucket(h.hour, zone)).or_default().add(h));
        measured = Total::sum([&measured, &total]);
        let value = json!({
            "id": k.id(), "name": assistant::name(&k.kind), "appliances": [], "active": true,
            "since": null, "power": null, "uses": k.uses, "parts": [], "total": total, "series": series,
        });
        list.push((total.kwh, value));
    }
    for d in energy::devices(&s.db, user.id).await? {
        let mut of_device = Total::default();
        let mut series: BTreeMap<String, Total> = BTreeMap::new();
        for h in hours.iter().filter(|h| h.shelly_id == d.shelly_id && h.channel == d.channel) {
            of_device.add(&h.hour);
            series.entry(p.bucket(h.hour.hour, zone)).or_default().add(&h.hour);
        }
        // Ni ha medido en este periodo ni podía hacerlo.
        if of_device.hours == 0 && (!d.active || d.since.is_some_and(|t| t >= to)) {
            continue;
        }
        measured = Total::sum([&measured, &of_device]);
        let id = format!("{}:{}", d.shelly_id, d.channel);
        // Ya están dentro de esta pinza: se enseñan, pero no se suman.
        let parts: Vec<Value> = estimates
            .iter()
            .filter(|(k, h)| !h.is_empty() && k.meter.as_ref().is_some_and(|m| m.0 == id))
            .map(|(k, h)| json!({ "kind": k.kind, "uses": k.uses, "total": Total::of(h) }))
            .collect();
        let value = json!({
            "id": id,
            // Solo en los reconocidos por el asistente.
            "uses": null,
            "parts": parts,
            "name": d.name,
            "appliances": d.appliances,
            "active": d.active,
            // Solo si empezó a medirse con el periodo ya empezado.
            "since": d.since.filter(|t| *t > from),
            "power": d.power_at.zip(d.power_w).map(|(at, w)| json!({ "at": at, "watts": w })),
            "total": of_device,
            "series": series,
        });
        list.push((of_device.kwh, value));
    }
    list.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out = json!({
        "devices": list.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "rest": total.minus(&measured),
        "total": total,
        "slots": slots,
    });
    p.describe(&s, &user, &mut out).await?;
    Ok(Json(out))
}

/// Consumo fantasma, con su coste al precio medio reciente.
pub async fn standby(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let now = Utc::now();
    let data = standby::of(&s.db, user.id, zone, now).await?;
    let price = standby::mean_price(&s.db, zone, now).await?;
    let year = data.watts.zip(price).map(|(w, p)| {
        let base = f64::try_from(p).unwrap_or_default() * standby::kwh_year(w);
        json!({ "cost": base * f64::try_from(user.factor()).unwrap_or(1.0), "cost_base": base })
    });
    let mut out = json!(data);
    out["kwh_year"] = json!(data.watts.map(standby::kwh_year));
    out["year"] = json!(year);
    out["days_needed"] = json!(standby::TYPICAL_DAYS);
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct UsageQuery {
    range: Range,
    /// Final del periodo. Sin él, ahora.
    to: Option<DateTime<Utc>>,
}

/// Cuándo se ha usado cada pinza excluida, para la línea de tiempo.
pub async fn usage(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<UsageQuery>,
) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let now = Utc::now();
    let to = q.to.unwrap_or(now).min(now);
    if to.year() < 2000 {
        return Err(AppError::bad("Esa fecha no está en el histórico."));
    }
    let mut from = to - q.range.length();
    if q.range.step_hours().is_some() {
        // Marcas completas también en el borde izquierdo.
        from = day_bounds(zone.today(from), zone.tz).0;
    }
    // La franja de una hora depende de los precios de todo su día.
    let days = (day_bounds(zone.today(from), zone.tz).0, day_bounds(zone.today(to), zone.tz).1);
    let prices = s.prices.between(zone, days.0, days.1).await?;
    Ok(Json(json!({
        "range": q.range,
        "from": from,
        "to": to,
        "first": energy::first_hour(&s.db, user.id).await?,
        "timezone": zone.tz.name(),
        "step_hours": q.range.step_hours(),
        "min_watts": usage::MIN_WATTS,
        "ticks": q.range.ticks(from, to, zone),
        "devices": usage::of(&s.db, &prices, user.id, zone, q.range, from, to).await?,
    })))
}
