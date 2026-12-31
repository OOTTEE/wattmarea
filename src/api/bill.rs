use std::time::Duration;

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use chrono::{Days, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{limit, prices::not_insisting, tariff::EnergyPrices};
use crate::{
    AppState,
    account::User,
    bill::{self, Bill, Contract, Rates, SAME_CUT, Simulation, Terms},
    energy,
    error::{AppError, AppResult},
    prices::FIRST_DAY,
    tariff::{Kind, Tariff},
};

/// Offers an account can compare every ten minutes.
const MAX_COMPARISONS: usize = 30;
const TEN_MINUTES: Duration = Duration::from_secs(600);
/// How long to wait for the price download before responding with what there is.
const PATIENCE: Duration = Duration::from_secs(25);

#[derive(Deserialize, IntoParams)]
pub struct BillQuery {
    /// Any day of the period. Without it, today.
    date: Option<NaiveDate>,
}

#[derive(Serialize, ToSchema)]
pub struct BillPage {
    today: NaiveDate,
    /// First day with usage.
    first: Option<NaiveDate>,
    /// Contract data. A price with no value uses the reference one.
    terms: Option<Terms>,
    last_cut: Option<NaiveDate>,
    /// Regulated prices, before taxes.
    reference: Rates,
    /// The year's regulated prices are missing.
    outdated: bool,
    /// Today's.
    tariff: Kind,
    /// Empty without contract data.
    bill: Option<Simulation>,
}

/// Contract and simulated bill for the period of a day.
#[utoipa::path(
    get,
    path = "/bill",
    operation_id = "get_bill",
    tag = "Bill",
    params(BillQuery),
    responses((status = 200, body = BillPage)),
)]
pub async fn get(
    user: User,
    State(s): State<AppState>,
    Query(q): Query<BillQuery>,
) -> AppResult<Json<BillPage>> {
    let zone = user.zone();
    let now = Utc::now();
    let today = zone.today(now);
    let day = q.date.unwrap_or(today);
    if day < FIRST_DAY || day > today {
        return Err(AppError::bad("No hay factura de esa fecha."));
    }
    let contract = Contract::load(&s.db, user.id).await?;
    let first = energy::first_hour(&s.db, user.id).await?;
    let mut out = BillPage {
        today,
        first: first.map(|h| zone.today(h)),
        terms: contract.latest().cloned(),
        last_cut: contract.last_cut(),
        reference: contract.reference_rates(today),
        outdated: false,
        tariff: contract.kind(today),
        bill: None,
    };
    if contract.configured() {
        let to = contract.period(day).1;
        load_prices(&s, &user, &contract, day, today).await?;
        out.outdated = contract.outdated(to);
        out.bill = bill::simulate(&s.db, user.id, zone, &contract, day, now).await?;
    }
    Ok(Json(out))
}

/// Downloads the days of the bill without a price or without split tolls. Same limits as the explorer.
async fn load_prices(
    s: &AppState,
    user: &User,
    contract: &Contract,
    day: NaiveDate,
    today: NaiveDate,
) -> AppResult<()> {
    let (from, to) = contract.period(day);
    let days: Vec<NaiveDate> =
        bill::prices_from(from).max(FIRST_DAY).iter_days().take_while(|d| *d <= to.min(today)).collect();
    let wanted = not_insisting(s, &s.prices.incomplete(user.zone(), &days).await?).await;
    if !wanted.is_empty()
        && s.limiter.hit(&format!("prices-user:{}", user.id), 40, TEN_MINUTES).await
        && tokio::time::timeout(PATIENCE, s.prices.ensure_days(&wanted)).await.is_err()
    {
        tracing::warn!("the price download for the bill is taking too long");
    }
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub struct Offer {
    /// Any day of the period. Without it, today.
    date: Option<NaiveDate>,
    #[serde(flatten)]
    prices: EnergyPrices,
    /// Prices for power, in €/kW per year before taxes. Without them, the regulated ones.
    peak_kw_year: Option<Decimal>,
    valley_kw_year: Option<Decimal>,
}

#[derive(Serialize, ToSchema)]
pub struct Comparison {
    from: NaiveDate,
    /// Last day counted: today if the period hasn't ended.
    to: NaiveDate,
    /// What the account pays, with its changes. The same as in the simulated bill.
    current: Bill,
    offer: Bill,
    /// Empty if the account was already on the PVPC the whole period.
    pvpc: Option<Bill>,
    /// Past hours without readings.
    missing_hours: usize,
    /// They were filled in with the average usage.
    filled: bool,
}

/// What the bill of a period would have been with an offer and with the PVPC. It stores nothing.
#[utoipa::path(
    post,
    path = "/bill/compare",
    operation_id = "compare_tariffs",
    tag = "Bill",
    responses((status = 200, body = Comparison), (status = 429))
)]
pub async fn compare(
    user: User,
    State(s): State<AppState>,
    Json(r): Json<Offer>,
) -> AppResult<Json<Comparison>> {
    let zone = user.zone();
    let now = Utc::now();
    let today = zone.today(now);
    let day = r.date.unwrap_or(today);
    if day < FIRST_DAY || day > today {
        return Err(AppError::bad("No hay factura de esa fecha."));
    }
    let offer = r.prices.tariff(now)?;
    if offer.kind == Kind::Pvpc {
        return Err(AppError::bad("Elige una oferta de precio fijo o de tres periodos."));
    }
    check_yearly(&[r.peak_kw_year, r.valley_kw_year])?;
    let contract = Contract::load(&s.db, user.id).await?;
    let missing = || AppError::bad("Antes, pon la potencia contratada en los datos de tu contrato.");
    if !contract.configured() {
        return Err(missing());
    }
    // Up to three whole periods are simulated.
    limit(&s, user.id, "compare", MAX_COMPARISONS).await?;
    load_prices(&s, &user, &contract, day, today).await?;
    let simulate = async |c: &Contract| -> AppResult<Simulation> {
        bill::simulate(&s.db, user.id, zone, c, day, now).await?.ok_or_else(missing)
    };
    let current = simulate(&contract).await?;
    let offer = simulate(&contract.instead(offer, r.peak_kw_year, r.valley_kw_year)).await?;
    let pvpc = if contract.is_pvpc(current.now.from, current.now.to) {
        None
    } else {
        Some(simulate(&contract.instead(Tariff::pvpc(), None, None)).await?.now)
    };
    Ok(Json(Comparison {
        from: current.now.from,
        to: current.now.to,
        missing_hours: current.missing_hours,
        filled: current.filled,
        current: current.now,
        offer: offer.now,
        pvpc,
    }))
}

/// Prices for power, in €/kW per year.
fn check_yearly(prices: &[Option<Decimal>]) -> AppResult<()> {
    let within = |v: &Option<Decimal>| v.is_none_or(|v| (Decimal::ZERO..=Decimal::ONE_THOUSAND).contains(&v));
    if prices.iter().all(within) { Ok(()) } else { Err(bad_price()) }
}

fn bad_price() -> AppError {
    AppError::bad("Revisa los precios: alguno es negativo o demasiado alto.")
}

#[derive(Deserialize, ToSchema)]
pub struct NewTerms {
    valid_from: NaiveDate,
    power_peak_kw: Decimal,
    power_valley_kw: Decimal,
    peak_kw_year: Option<Decimal>,
    valley_kw_year: Option<Decimal>,
    margin_kw_year: Option<Decimal>,
    social_day: Option<Decimal>,
    meter_day: Option<Decimal>,
    /// Last day of the last bill. Without it, calendar months.
    last_cut: Option<NaiveDate>,
}

/// Stores the contracted power and its prices from a day on.
#[utoipa::path(
    put,
    path = "/bill",
    operation_id = "update_bill_terms",
    tag = "Bill",
    responses((status = 204)),
)]
pub async fn update(user: User, State(s): State<AppState>, Json(r): Json<NewTerms>) -> AppResult<StatusCode> {
    let today = user.zone().today(Utc::now());
    // The 2.0TD access tariff reaches 15 kW; the PVPC, 10.
    let power = Decimal::new(1, 1)..=Decimal::from(15);
    if !power.contains(&r.power_peak_kw) || !power.contains(&r.power_valley_kw) {
        return Err(AppError::bad("La potencia debe estar entre 0,1 y 15 kW."));
    }
    check_yearly(&[r.peak_kw_year, r.valley_kw_year, r.margin_kw_year])?;
    let daily = Decimal::ZERO..=Decimal::TEN;
    if ![r.social_day, r.meter_day].iter().flatten().all(|v| daily.contains(v)) {
        return Err(bad_price());
    }
    let dates = FIRST_DAY..=today;
    if !dates.contains(&r.valid_from) || r.last_cut.is_some_and(|c| !dates.contains(&c)) {
        return Err(AppError::bad("Las fechas no pueden ser futuras ni anteriores al 1 de junio de 2021."));
    }
    let mut tx = s.db.begin().await?;
    // What is stored applies from that day on.
    sqlx::query("DELETE FROM bill_terms WHERE user_id = $1 AND valid_from >= $2")
        .bind(user.id)
        .bind(r.valid_from)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO bill_terms (user_id, valid_from, power_peak_kw, power_valley_kw, peak_kw_year,
                                 valley_kw_year, margin_kw_year, social_day, meter_day)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (user_id, valid_from) DO NOTHING",
    )
    .bind(user.id)
    .bind(r.valid_from)
    .bind(r.power_peak_kw)
    .bind(r.power_valley_kw)
    .bind(r.peak_kw_year)
    .bind(r.valley_kw_year)
    .bind(r.margin_kw_year)
    .bind(r.social_day)
    .bind(r.meter_day)
    .execute(&mut *tx)
    .await?;
    // A cut-off close to another corrects it; a distant one is another bill.
    let near = Days::new(SAME_CUT.into());
    sqlx::query("DELETE FROM bill_cuts WHERE user_id = $1 AND ($2::date IS NULL OR day BETWEEN $2 AND $3)")
        .bind(user.id)
        .bind(r.last_cut.map(|c| c - near))
        .bind(r.last_cut.map(|c| c + near))
        .execute(&mut *tx)
        .await?;
    if let Some(cut) = r.last_cut {
        sqlx::query("INSERT INTO bill_cuts (user_id, day) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(user.id)
            .bind(cut)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
