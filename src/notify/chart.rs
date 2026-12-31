//! Chart of a day's prices as PNG, for Telegram and email.

use std::{fmt::Write, sync::LazyLock};

use anyhow::Context;
use chrono::NaiveDate;
use resvg::{tiny_skia, usvg};

use crate::{
    lang::{Lang, say},
    prices::Band,
};

const W: f64 = 1000.0;
const H: f64 = 560.0;
const LEFT: f64 = 70.0;
const RIGHT: f64 = 24.0;
const TOP: f64 = 128.0;
const BOTTOM: f64 = 52.0;
/// €/kWh the axis always reaches, as on the web: that way a cheap day looks cheap.
const SCALE: f64 = 0.5;

// They pass the color blindness check; the minimum and maximum are labeled as well.
const fn color(band: Band) -> &'static str {
    match band {
        Band::Low => "#257de0",
        Band::Mid => "#f2a600",
        Band::High => "#ec4647",
    }
}
const INK: &str = "#191919";
const MUTED: &str = "#5f6368";

/// The container image ships no fonts: they go inside the binary.
static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(|| {
    usvg::FontdbResolver::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/LiberationSans-Regular.ttf").to_vec());
        db.load_font_data(include_bytes!("../../assets/fonts/LiberationSans-Bold.ttf").to_vec());
        db
    })
});

pub struct Bar {
    /// Local time, "HH:MM".
    pub label: String,
    pub value: f64,
    pub band: Band,
}

fn step(range: f64) -> f64 {
    let raw = range / 4.0;
    let pow = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].into_iter().find(|m| m * pow >= raw * 0.999).unwrap_or(10.0) * pow
}

fn number(v: f64, decimals: usize, lang: Lang) -> String {
    lang.decimal(format!("{v:.decimals$}"))
}

fn svg(date: NaiveDate, bars: &[Bar], lang: Lang) -> String {
    let max = bars.iter().map(|b| b.value).fold(SCALE, f64::max);
    let min = bars.iter().map(|b| b.value).fold(0.0, f64::min);
    let st = if max > SCALE { step(max - min) } else { SCALE / 5.0 };
    let hi = (max / st - 1e-9).ceil() * st;
    let lo = (min / st + 1e-9).floor() * st;
    let y = |v: f64| TOP + (hi - v) / (hi - lo) * (H - TOP - BOTTOM);
    let band = (W - LEFT - RIGHT) / bars.len() as f64;
    let bw = (band - 2.0).clamp(1.0, 30.0);
    let x = |i: usize| LEFT + band * i as f64 + (band - bw) / 2.0;

    let mut order: Vec<usize> = (0..bars.len()).collect();
    order.sort_by(|a, b| bars[*a].value.total_cmp(&bars[*b].value));

    let mut s = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" font-family="Liberation Sans"><rect width="{W}" height="{H}" fill="#ffffff"/><text x="24" y="44" font-size="28" font-weight="bold" fill="{INK}">{}</text><text x="24" y="76" font-size="18" fill="{MUTED}">{}</text>"##,
        say!(lang, "Precio de la luz, {}", "Electricity price, {}", date.format("%d/%m/%Y")),
        say!(lang, "€/kWh, con impuestos", "€/kWh, with taxes"),
    );
    // «Expensive» needs more room than «Cara».
    let legend = match lang {
        Lang::Es => 320.0,
        Lang::En => 345.0,
    };
    for (i, (band, name)) in [
        (Band::Low, say!(lang, "Barata", "Cheap")),
        (Band::Mid, say!(lang, "Media", "Medium")),
        (Band::High, say!(lang, "Cara", "Expensive")),
    ]
    .into_iter()
    .enumerate()
    {
        let lx = W - RIGHT - legend + 112.0 * i as f64;
        let _ = write!(
            s,
            r#"<rect x="{lx}" y="62" width="16" height="16" rx="3" fill="{}"/><text x="{}" y="76" font-size="18" fill="{MUTED}">{name}</text>"#,
            color(band),
            lx + 24.0
        );
    }
    let decimals = if st < 0.01 {
        3
    } else if (st * 10.0).fract().abs() < 1e-9 {
        1
    } else {
        2
    };
    for t in 0..=((hi - lo) / st).round() as i32 {
        let v = lo + st * f64::from(t);
        let _ = write!(
            s,
            r##"<line x1="{LEFT}" x2="{}" y1="{1}" y2="{1}" stroke="#e4e6ea"/><text x="{2}" y="{3}" font-size="16" text-anchor="end" fill="{MUTED}">{4}</text>"##,
            W - RIGHT,
            y(v),
            LEFT - 10.0,
            y(v) + 5.0,
            number(if v.abs() < 1e-9 { 0.0 } else { v }, decimals, lang)
        );
    }
    let every = (bars.len() / 8).max(1);
    for (i, b) in bars.iter().enumerate() {
        let (y0, y1) = (y(0.0), y(b.value));
        let r = 4f64.min(bw / 2.0).min((y0 - y1).abs());
        let d = if y1 <= y0 { r } else { -r };
        let (l, e) = (x(i), x(i) + bw);
        let _ = write!(
            s,
            r#"<path fill="{}" d="M{l},{y0}V{}Q{l},{y1} {},{y1}H{}Q{e},{y1} {e},{}V{y0}Z"/>"#,
            color(b.band),
            y1 + d,
            l + r,
            e - r,
            y1 + d
        );
        if i % every == 0 {
            let _ = write!(
                s,
                r#"<text x="{}" y="{}" font-size="16" text-anchor="middle" fill="{MUTED}">{}</text>"#,
                l + bw / 2.0,
                H - 20.0,
                b.label
            );
        }
    }
    for i in [order[0], order[order.len() - 1]] {
        let _ = write!(
            s,
            r##"<text x="{}" y="{}" font-size="18" font-weight="bold" text-anchor="middle" fill="{INK}" stroke="#ffffff" stroke-width="5" paint-order="stroke">{}</text>"##,
            (x(i) + bw / 2.0).clamp(LEFT + 30.0, W - RIGHT - 30.0),
            y(bars[i].value.max(0.0)) - 9.0,
            number(bars[i].value, 4, lang)
        );
    }
    s.push_str("</svg>");
    s
}

pub fn render(date: NaiveDate, bars: &[Bar], lang: Lang) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(!bars.is_empty(), "there are no prices to draw");
    let resolvers = usvg::Resolvers { font: &*FONTS, ..Default::default() };
    let tree =
        usvg::Tree::from_data(svg(date, bars, lang).as_bytes(), &usvg::Options::default(), &resolvers)?;
    let mut pixmap = tiny_skia::Pixmap::new(W as u32, H as u32).context("image size")?;
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut pixmap.as_mut());
    Ok(pixmap.encode_png()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bars(n: usize, f: impl Fn(usize) -> f64) -> Vec<Bar> {
        (0..n).map(|i| Bar { label: format!("{:02}:00", i % 24), value: f(i), band: Band::Mid }).collect()
    }

    #[test]
    fn renders_normal_flat_negative_and_quarter_hour_days() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        for b in [
            bars(24, |i| 0.1 + i as f64 / 100.0),
            bars(23, |_| 0.0),
            bars(25, |i| i as f64 / 100.0 - 0.1),
            bars(24, |_| -0.05),
            bars(96, |i| 0.2 + (i % 7) as f64 / 50.0),
        ] {
            let text = svg(date, &b, Lang::Es);
            assert!(!text.contains("NaN") && !text.contains("inf"), "{text}");
            assert!(render(date, &b, Lang::Es).unwrap().starts_with(b"\x89PNG"));
        }
        assert!(render(date, &[], Lang::Es).is_err());
    }

    #[test]
    fn cheap_days_look_cheap() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        // The axis reaches 0.5 even if the day is cheap, and grows if needed.
        let top = |v: f64| {
            let text = svg(date, &bars(24, |_| v), Lang::Es);
            ["0,5", "0,6", "0,8"].map(|t| text.contains(&format!(">{t}</text>")))
        };
        assert_eq!(top(0.05), [true, false, false]);
        assert_eq!(top(0.5), [true, false, false]);
        assert_eq!(top(0.7), [false, true, true]);
    }

    #[test]
    fn each_language_has_its_texts_and_numbers() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let has = |lang, texts: &[&str]| {
            let svg = svg(date, &bars(24, |_| 0.1), lang);
            texts.iter().all(|t| svg.contains(&format!(">{t}</text>")))
        };
        let es =
            ["Precio de la luz, 25/12/2026", "€/kWh, con impuestos", "Barata", "Media", "Cara", "0,1000"];
        let en =
            ["Electricity price, 25/12/2026", "€/kWh, with taxes", "Cheap", "Medium", "Expensive", "0.1000"];
        assert!(has(Lang::Es, &es) && has(Lang::En, &en));
    }

    #[test]
    fn text_is_drawn_with_the_bundled_font() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let png = render(date, &bars(24, |_| 0.1), Lang::Es).unwrap();
        let img = tiny_skia::Pixmap::decode_png(&png).unwrap();
        // Title area: without a font it would be blank.
        let dark = (20..400).any(|x| (20..50).any(|y| img.pixel(x, y).unwrap().red() < 60));
        assert!(dark);
    }
}
