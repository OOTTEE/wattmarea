//! Texts of the notifications and of the bot's replies.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;

use super::{
    Message,
    chart::{self, Bar},
};
use crate::{
    energy::{HourCost, Total},
    prices::{PricePoint, Zone, bands, day_bounds, final_kwh},
    standby::Rise,
    tariff,
};

fn num(d: Decimal, decimals: u32) -> String {
    format!("{:.1$}", d.round_dp(decimals), decimals as usize).replace('.', ",")
}
fn price(d: Decimal) -> String {
    num(d, 4)
}
fn eur(d: Decimal) -> String {
    format!("{} €", num(d, 2))
}
fn kwh(v: f64) -> String {
    format!("{v:.2} kWh").replace('.', ",")
}
fn hhmm(t: DateTime<Utc>, zone: &Zone) -> String {
    t.with_timezone(&zone.tz).format("%H:%M").to_string()
}

/// A day's prices, with a chart if they change. `prices` can't be empty.
pub async fn day_prices(zone: &Zone, date: NaiveDate, prices: &[PricePoint], factor: Decimal) -> Message {
    let day = date.format("%d/%m/%Y");
    if tariff::is_flat(prices) {
        let value = price(final_kwh(prices[0].price_mwh, factor));
        return Message::text(
            &format!("Luz del {day}: {value} €/kWh"),
            format!("Precio de la luz para el {day}: {value} €/kWh a cualquier hora, con impuestos."),
        );
    }
    let rows: Vec<(String, Decimal)> =
        prices.iter().map(|p| (hhmm(p.starts_at, zone), final_kwh(p.price_mwh, factor))).collect();
    let avg = rows.iter().map(|r| r.1).sum::<Decimal>() / Decimal::from(rows.len());
    let mut sorted: Vec<_> = rows.iter().collect();
    sorted.sort_by_key(|r| r.1);
    let list = |it: &mut dyn Iterator<Item = &&(String, Decimal)>| {
        it.take(3).map(|r| format!("  {}  {} €/kWh", r.0, price(r.1))).collect::<Vec<_>>().join("\n")
    };
    let all: Vec<_> = rows.iter().map(|r| format!("  {}  {}", r.0, price(r.1))).collect();
    let bars: Vec<Bar> = rows
        .iter()
        .zip(bands(prices))
        .map(|((label, v), band)| Bar {
            label: label.clone(),
            value: f64::try_from(*v).unwrap_or_default(),
            band,
        })
        .collect();
    let image = match tokio::task::spawn_blocking(move || chart::render(date, &bars)).await {
        Ok(Ok(png)) => Some(png),
        // Without a chart, the text is still useful.
        Ok(Err(e)) => {
            tracing::error!(error = format!("{e:#}"), "could not draw the chart");
            None
        }
        Err(e) => {
            tracing::error!(error = %e, "could not draw the chart");
            None
        }
    };
    let subject = format!("Luz del {day}: media {} €/kWh", price(avg));
    if prices[0].source == "periods" {
        // The same three prices over and over: the stretches say more than 24 lines.
        let stretches: Vec<_> = prices
            .chunk_by(|a, b| a.price_mwh == b.price_mwh)
            .map(|run| {
                let (from, to) = (run[0].starts_at, run[run.len() - 1].ends_at());
                let value = price(final_kwh(run[0].price_mwh, factor));
                format!("  {}-{}  {value} €/kWh", hhmm(from, zone), hhmm(to, zone))
            })
            .collect();
        let body =
            format!("Precio de la luz para el {day}, con impuestos\n\nPor tramos:\n{}", stretches.join("\n"));
        return Message { subject, body, image };
    }
    Message {
        subject,
        body: format!(
            "Precio de la luz (PVPC) para el {day}\n\nMedia: {} €/kWh, con impuestos\n\nMás baratas:\n{}\n\nMás caras:\n{}\n\nTodas las horas:\n{}",
            price(avg),
            list(&mut sorted.iter()),
            list(&mut sorted.iter().rev()),
            all.join("\n"),
        ),
        image,
    }
}

/// The price right now and the cheapest hour left today.
pub fn now(zone: &Zone, current: &PricePoint, today: &[PricePoint], factor: Decimal) -> Message {
    let value = |p: &PricePoint| final_kwh(p.price_mwh, factor);
    let taxes = value(current) - final_kwh(current.price_mwh, Decimal::ONE);
    let mut body = format!(
        "Ahora: {} €/kWh\nDesde las {}. Incluye {} de impuestos.",
        price(value(current)),
        hhmm(current.starts_at, zone),
        price(taxes)
    );
    if tariff::is_flat(today) {
        body += "\n\nHoy cuesta lo mismo a cualquier hora.";
        return Message::text("Precio ahora", body);
    }
    if let Some((_, band)) = today.iter().zip(bands(today)).find(|(p, _)| p.starts_at == current.starts_at) {
        body += &format!("\nFranja {} del día.", band.name());
    }
    let later = today.iter().filter(|p| p.starts_at > current.starts_at).min_by_key(|p| p.price_mwh);
    if let Some(p) = later {
        body += &if p.price_mwh < current.price_mwh {
            format!(
                "\n\nLo más barato que queda hoy: {} €/kWh a las {}.",
                price(value(p)),
                hhmm(p.starts_at, zone)
            )
        } else {
            "\n\nEs lo más barato que queda hoy.".to_owned()
        };
    }
    Message::text("Precio ahora", body)
}

fn notes(t: &Total) -> String {
    let mut s = String::new();
    if t.estimated {
        s += "\nParte del reparto por horas es una estimación.";
    }
    if t.kwh_without_price > 0.0 {
        s += &format!("\nFaltan precios para {}; no están en el coste.", kwh(t.kwh_without_price));
    }
    s
}

/// Summary of a full day's spending. `None` if there is no data.
pub fn summary(zone: &Zone, date: NaiveDate, hours: &[HourCost]) -> Option<Message> {
    if hours.is_empty() {
        return None;
    }
    let t = Total::of(hours);
    let day = date.format("%d/%m/%Y");
    let no_prices = t.kwh_without_price >= t.kwh;
    let mut body = format!("Tu gasto de luz del {day}\n\n{}", kwh(t.kwh));
    if !no_prices {
        body += &format!("\n{}, con {} de impuestos", eur(t.cost), eur(t.cost - t.cost_base));
    }
    if let Some(h) = hours.iter().filter(|h| h.cost.is_some()).max_by_key(|h| h.cost) {
        body += &format!(
            "\n\nHora con más gasto: {} ({}, {})",
            hhmm(h.hour, zone),
            eur(h.cost.unwrap_or_default()),
            kwh(h.wh / 1000.0)
        );
    }
    let (from, to) = day_bounds(date, zone.tz);
    let expected = (to - from).num_hours() as usize;
    if hours.len() < expected {
        body += &format!("\n\nSolo hay datos de {} de las {expected} horas.", hours.len());
    }
    body += &notes(&t);
    body += "\n\nSolo energía: no incluye potencia contratada ni alquiler del contador.";
    Some(Message::text(
        &format!("Tu gasto del {day}: {}", if no_prices { kwh(t.kwh) } else { eur(t.cost) }),
        body,
    ))
}

/// Standby power has risen and stays up.
pub fn standby_rise(rise: &Rise) -> Message {
    let (before, now) = (rise.before, rise.now);
    Message::text(
        &format!("Tu consumo fantasma ha subido a {now:.0} W"),
        format!(
            "Lleva 3 días en unos {now:.0} W y antes era de unos {before:.0} W.\n\n\
             Es lo que gasta tu casa cuando no usas nada. Puede que algo se haya quedado encendido, \
             o que haya un aparato nuevo.\n\n\
             Para encontrarlo, desenchufa aparatos de uno en uno y mira cuánto baja la potencia en la web. \
             El dato puede tardar un par de minutos en cambiar.",
        ),
    )
}

pub fn spending(
    power: Option<(DateTime<Utc>, f64)>,
    zone: &Zone,
    today: &Total,
    yesterday: &Total,
    month: &Total,
) -> Message {
    let line = |name: &str, t: &Total| format!("{name}: {} · {}", eur(t.cost), kwh(t.kwh));
    let mut body = String::new();
    if let Some((at, w)) = power {
        body += &format!("Potencia: {w:.0} W, a las {}\n\n", hhmm(at, zone));
    }
    body += &[line("Hoy", today), line("Ayer", yesterday), line("Este mes", month)].join("\n");
    body += "\n\nCon impuestos, sin potencia contratada.";
    body += &notes(month);
    Message::text("Tu gasto", body)
}
