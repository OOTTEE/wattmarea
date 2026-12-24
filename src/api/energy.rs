use std::collections::BTreeMap;

use axum::{Json, extract::State};
use chrono::{Datelike, NaiveDate, Utc};
use serde_json::{Value, json};

use super::User;
use crate::{
    AppState,
    energy::{self, Total},
    error::AppResult,
    prices::day_bounds,
};

pub async fn get(user: User, State(s): State<AppState>) -> AppResult<Json<Value>> {
    let zone = user.zone();
    let today = zone.today(Utc::now());
    let month = today.with_day(1).expect("el día 1 existe");
    let hours =
        energy::hours(&s.db, user.id, day_bounds(month, zone.tz).0, day_bounds(today, zone.tz).1).await?;

    let (mut m, mut t) = (Total::default(), Total::default());
    let mut days: BTreeMap<NaiveDate, Total> = BTreeMap::new();
    let mut today_hours = Vec::new();
    for h in &hours {
        let date = h.hour.with_timezone(&zone.tz).date_naive();
        m.add(h);
        days.entry(date).or_default().add(h);
        if date == today {
            t.add(h);
            today_hours.push(json!({
                "hour": h.hour, "kwh": h.wh / 1000.0, "cost": h.cost, "cost_base": h.cost_base, "estimated": h.estimated
            }));
        }
    }
    let last = energy::last_power(&s.db, user.id).await?;
    Ok(Json(json!({
        "power": last.map(|(at, w)| json!({ "at": at, "watts": w })),
        "today": t,
        "month": m,
        "hours": today_hours,
        "days": days.into_iter().map(|(date, total)| json!({ "date": date, "total": total })).collect::<Vec<_>>(),
    })))
}
