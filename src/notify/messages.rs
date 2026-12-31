//! Texts of the notifications and of the bot's replies.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;

use super::{
    Message,
    chart::{self, Bar},
};
use crate::{
    energy::{HourCost, Total},
    lang::{Lang, say},
    prices::{PricePoint, Zone, bands, day_bounds, final_kwh},
    standby::Rise,
    tariff,
};

fn num(d: Decimal, decimals: u32, lang: Lang) -> String {
    lang.decimal(format!("{:.1$}", d.round_dp(decimals), decimals as usize))
}
fn price(d: Decimal, lang: Lang) -> String {
    num(d, 4, lang)
}
fn eur(d: Decimal, lang: Lang) -> String {
    match lang {
        Lang::Es => format!("{} €", num(d, 2, lang)),
        Lang::En => {
            let sign = if d.round_dp(2) < Decimal::ZERO { "-" } else { "" };
            format!("{sign}€{}", num(d.abs(), 2, lang))
        }
    }
}
fn kwh(v: f64, lang: Lang) -> String {
    lang.decimal(format!("{v:.2} kWh"))
}
fn hhmm(t: DateTime<Utc>, zone: &Zone) -> String {
    t.with_timezone(&zone.tz).format("%H:%M").to_string()
}

/// A day's prices, with a chart if they change. `prices` can't be empty.
pub async fn day_prices(
    zone: &Zone,
    date: NaiveDate,
    prices: &[PricePoint],
    factor: Decimal,
    lang: Lang,
) -> Message {
    let day = date.format("%d/%m/%Y");
    let price = |d| price(d, lang);
    if tariff::is_flat(prices) {
        let value = price(final_kwh(prices[0].price_mwh, factor));
        return Message::text(
            &say!(lang, "Luz del {day}: {value} €/kWh", "Electricity on {day}: {value} €/kWh"),
            say!(
                lang,
                "Precio de la luz para el {day}: {value} €/kWh a cualquier hora, con impuestos.",
                "Electricity price for {day}: {value} €/kWh at any time, with taxes."
            ),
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
    let image = match tokio::task::spawn_blocking(move || chart::render(date, &bars, lang)).await {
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
    let subject =
        say!(lang, "Luz del {day}: media {} €/kWh", "Electricity on {day}: average {} €/kWh", price(avg));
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
        let body = say!(
            lang,
            "Precio de la luz para el {day}, con impuestos\n\nPor tramos:\n{}",
            "Electricity price for {day}, with taxes\n\nBy period:\n{}",
            stretches.join("\n")
        );
        return Message { subject, body, image };
    }
    Message {
        subject,
        body: say!(
            lang,
            "Precio de la luz (PVPC) para el {day}\n\nMedia: {} €/kWh, con impuestos\n\nMás baratas:\n{}\n\nMás caras:\n{}\n\nTodas las horas:\n{}",
            "Electricity price (PVPC) for {day}\n\nAverage: {} €/kWh, with taxes\n\nCheapest:\n{}\n\nMost expensive:\n{}\n\nEvery hour:\n{}",
            price(avg),
            list(&mut sorted.iter()),
            list(&mut sorted.iter().rev()),
            all.join("\n")
        ),
        image,
    }
}

/// The price right now and the cheapest hour left today.
pub fn now(zone: &Zone, current: &PricePoint, today: &[PricePoint], factor: Decimal, lang: Lang) -> Message {
    let price = |d| price(d, lang);
    let title = say!(lang, "Precio ahora", "Price now");
    let value = |p: &PricePoint| final_kwh(p.price_mwh, factor);
    let taxes = value(current) - final_kwh(current.price_mwh, Decimal::ONE);
    let mut body = say!(
        lang,
        "Ahora: {} €/kWh\nDesde las {}. Incluye {} de impuestos.",
        "Now: {} €/kWh\nSince {}. Includes {} in taxes.",
        price(value(current)),
        hhmm(current.starts_at, zone),
        price(taxes)
    );
    if tariff::is_flat(today) {
        body += &say!(
            lang,
            "\n\nHoy cuesta lo mismo a cualquier hora.",
            "\n\nToday it costs the same at any time."
        );
        return Message::text(&title, body);
    }
    if let Some((_, band)) = today.iter().zip(bands(today)).find(|(p, _)| p.starts_at == current.starts_at) {
        body += &say!(lang, "\nFranja {} del día.", "\nThe day's {} band.", band.name(lang));
    }
    let later = today.iter().filter(|p| p.starts_at > current.starts_at).min_by_key(|p| p.price_mwh);
    if let Some(p) = later {
        body += &if p.price_mwh < current.price_mwh {
            say!(
                lang,
                "\n\nLo más barato que queda hoy: {} €/kWh a las {}.",
                "\n\nThe cheapest left today: {} €/kWh at {}.",
                price(value(p)),
                hhmm(p.starts_at, zone)
            )
        } else {
            say!(lang, "\n\nEs lo más barato que queda hoy.", "\n\nIt's the cheapest left today.")
        };
    }
    Message::text(&title, body)
}

fn notes(t: &Total, lang: Lang) -> String {
    let mut s = String::new();
    if t.estimated {
        s += &say!(
            lang,
            "\nParte del reparto por horas es una estimación.",
            "\nPart of the split by hours is an estimate."
        );
    }
    if t.kwh_without_price > 0.0 {
        s += &say!(
            lang,
            "\nFaltan precios para {}; no están en el coste.",
            "\nPrices are missing for {}; they aren't in the cost.",
            kwh(t.kwh_without_price, lang)
        );
    }
    s
}

/// Summary of a full day's spending. `None` if there is no data.
pub fn summary(zone: &Zone, date: NaiveDate, hours: &[HourCost], lang: Lang) -> Option<Message> {
    if hours.is_empty() {
        return None;
    }
    let (eur, kwh) = (|d| eur(d, lang), |v| kwh(v, lang));
    let t = Total::of(hours);
    let day = date.format("%d/%m/%Y");
    let no_prices = t.kwh_without_price >= t.kwh;
    let mut body =
        say!(lang, "Tu gasto de luz del {day}\n\n{}", "Your electricity spending on {day}\n\n{}", kwh(t.kwh));
    if !no_prices {
        body += &say!(
            lang,
            "\n{}, con {} de impuestos",
            "\n{}, with {} in taxes",
            eur(t.cost),
            eur(t.cost - t.cost_base)
        );
    }
    if let Some(h) = hours.iter().filter(|h| h.cost.is_some()).max_by_key(|h| h.cost) {
        body += &say!(
            lang,
            "\n\nHora con más gasto: {} ({}, {})",
            "\n\nHour with the most spending: {} ({}, {})",
            hhmm(h.hour, zone),
            eur(h.cost.unwrap_or_default()),
            kwh(h.wh / 1000.0)
        );
    }
    let (from, to) = day_bounds(date, zone.tz);
    let expected = (to - from).num_hours() as usize;
    if hours.len() < expected {
        body += &say!(
            lang,
            "\n\nSolo hay datos de {} de las {expected} horas.",
            "\n\nThere is only data for {} of the {expected} hours.",
            hours.len()
        );
    }
    body += &notes(&t, lang);
    body += &say!(
        lang,
        "\n\nSolo energía: no incluye potencia contratada ni alquiler del contador.",
        "\n\nEnergy only: it doesn't include contracted power or meter rental."
    );
    let total = if no_prices { kwh(t.kwh) } else { eur(t.cost) };
    Some(Message::text(&say!(lang, "Tu gasto del {day}: {total}", "Your spending on {day}: {total}"), body))
}

/// Standby power has risen and stays up.
pub fn standby_rise(rise: &Rise, lang: Lang) -> Message {
    let (before, now) = (rise.before, rise.now);
    Message::text(
        &say!(
            lang,
            "Tu consumo fantasma ha subido a {now:.0} W",
            "Your standby power has risen to {now:.0} W"
        ),
        say!(
            lang,
            "Lleva 3 días en unos {now:.0} W y antes era de unos {before:.0} W.\n\n\
             Es lo que gasta tu casa cuando no usas nada. Puede que algo se haya quedado encendido, \
             o que haya un aparato nuevo.\n\n\
             Para encontrarlo, desenchufa aparatos de uno en uno y mira cuánto baja la potencia en la web. \
             El dato puede tardar un par de minutos en cambiar.",
            "It has been at about {now:.0} W for 3 days, and before it was about {before:.0} W.\n\n\
             It is what your home uses when you aren't using anything. Something may have been left on, \
             or there may be a new appliance.\n\n\
             To find it, unplug appliances one by one and see how much the power drops in the web app. \
             It can take a couple of minutes to change."
        ),
    )
}

pub fn spending(
    power: Option<(DateTime<Utc>, f64)>,
    zone: &Zone,
    today: &Total,
    yesterday: &Total,
    month: &Total,
    lang: Lang,
) -> Message {
    let line = |name: String, t: &Total| format!("{name}: {} · {}", eur(t.cost, lang), kwh(t.kwh, lang));
    let mut body = String::new();
    if let Some((at, w)) = power {
        body += &say!(lang, "Potencia: {w:.0} W, a las {}\n\n", "Power: {w:.0} W, at {}\n\n", hhmm(at, zone));
    }
    body += &[
        line(say!(lang, "Hoy", "Today"), today),
        line(say!(lang, "Ayer", "Yesterday"), yesterday),
        line(say!(lang, "Este mes", "This month"), month),
    ]
    .join("\n");
    body += &say!(
        lang,
        "\n\nCon impuestos, sin potencia contratada.",
        "\n\nWith taxes, without contracted power."
    );
    body += &notes(month, lang);
    Message::text(&say!(lang, "Tu gasto", "Your spending"), body)
}
