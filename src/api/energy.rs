use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::User;
use crate::{
    AppState,
    energy::{self, Total},
    error::{AppError, AppResult},
    prices::{Zone, day_bounds},
    standby,
};

pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let today = zone.today(Utc::now());
    let month = today.with_day(1).expect("el día 1 existe");
    let days = energy::days(&s.db, user.id, zone, month, today + Days::new(1)).await?;
    let last = energy::last_power(&s.db, user.id).await?;
    Ok(Json(json!({
        "power": last.map(|(at, w)| json!({ "at": at, "watts": w })),
        "today": days.get(&today).cloned().unwrap_or_default(),
        "month": Total::sum(days.values()),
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
    let mut out = match p.view {
        View::Day => {
            let (from, to) = p.bounds(zone);
            let hours = energy::hours(&s.db, user.id, from, to).await?;
            let samples: Vec<(DateTime<Utc>, f64)> = energy::samples(&s.db, user.id, from, to).await?;
            json!({
                "from": from,
                "to": to,
                "hours": hours.iter().map(|h| json!({
                    "at": h.hour, "total": Total::of(std::slice::from_ref(h)),
                })).collect::<Vec<_>>(),
                "samples": samples,
                "total": Total::of(&hours),
            })
        }
        View::Month => {
            let days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
            json!({
                "days": days.iter().map(|(d, t)| json!({ "date": d, "total": t })).collect::<Vec<_>>(),
                "total": Total::sum(days.values()),
            })
        }
        View::Year => {
            let days = energy::days(&s.db, user.id, zone, p.from, p.to).await?;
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

/// Consumo de cada pinza excluida del total y lo que queda en el resto de la casa.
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
    let mut measured = Total::default();
    let mut list = Vec::new();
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
        let value = json!({
            "id": format!("{}:{}", d.shelly_id, d.channel),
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
