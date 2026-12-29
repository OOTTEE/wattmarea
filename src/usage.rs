//! When each excluded clamp is used: stretches of use for the timeline.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Datelike, DurationRound, NaiveDate, TimeDelta, TimeZone, Timelike, Utc, Weekday};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    assistant::{self, known},
    energy,
    prices::{Band, PricePoint, Zone, day_bounds},
    tariff,
};

/// Average power from which it counts as in use. Below it is idle: clocks, indicator lights.
pub const MIN_WATTS: f64 = 10.0;

/// Clamp: Shelly identifier in lowercase and channel.
type Key = (String, i16);
/// Start and end.
type Span = (DateTime<Utc>, DateTime<Utc>);

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize, ToSchema)]
pub enum Range {
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "1w")]
    Week,
    #[serde(rename = "1m")]
    Month,
    #[serde(rename = "3m")]
    Quarter,
    #[serde(rename = "6m")]
    HalfYear,
    #[serde(rename = "1y")]
    Year,
}

impl Range {
    pub fn length(self) -> TimeDelta {
        TimeDelta::days(match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 91,
            Self::HalfYear => 182,
            Self::Year => 365,
        })
    }

    /// Hours grouped by each mark. `None`: the actual use, ungrouped.
    /// Over long periods a half-hour use would take up less than a pixel.
    pub fn step_hours(self) -> Option<u32> {
        match self {
            Self::Day | Self::Week => None,
            Self::Month => Some(1),
            Self::Quarter => Some(6),
            Self::HalfYear | Self::Year => Some(24),
        }
    }

    /// Axis references, in local time.
    pub fn ticks(self, from: DateTime<Utc>, to: DateTime<Utc>, zone: &Zone) -> Vec<DateTime<Utc>> {
        let days = zone.today(from).iter_days().take_while(|d| *d <= zone.today(to));
        let midnights = |keep: fn(&NaiveDate) -> bool| -> Vec<DateTime<Utc>> {
            days.clone().filter(keep).map(|d| day_bounds(d, zone.tz).0).collect()
        };
        let mut out = match self {
            Self::Day => days
                .clone()
                .flat_map(|d| {
                    let (a, b) = day_bounds(d, zone.tz);
                    (0..(b - a).num_hours()).map(move |h| a + TimeDelta::hours(h))
                })
                .filter(|t| t.with_timezone(&zone.tz).hour() % 3 == 0)
                .collect(),
            Self::Week => midnights(|_| true),
            Self::Month => midnights(|d| d.weekday() == Weekday::Mon),
            Self::Quarter => midnights(|d| d.day() == 1 || d.day() == 15),
            Self::HalfYear | Self::Year => midnights(|d| d.day() == 1),
        };
        out.retain(|t| *t >= from && *t <= to);
        out
    }
}

/// Use within a single hour, with its cost. `None` if the price is missing.
#[derive(Debug, Clone, PartialEq)]
struct Piece {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    wh: f64,
    cost: Option<Decimal>,
    cost_base: Option<Decimal>,
    band: Option<Band>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = UsageSegment)]
pub struct Segment {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// Time in use. Less than `to - from` if the mark groups several hours.
    pub on_secs: i64,
    pub kwh: f64,
    pub cost: Option<Decimal>,
    pub cost_base: Option<Decimal>,
    /// Price band; in a grouped mark, the one where most was used.
    pub band: Option<Band>,
}

impl Segment {
    fn new(p: &Piece) -> Self {
        Self {
            from: p.from,
            to: p.to,
            on_secs: (p.to - p.from).num_seconds(),
            kwh: p.wh / 1000.0,
            cost: p.cost,
            cost_base: p.cost_base,
            band: p.band,
        }
    }
    fn add(&mut self, p: &Piece) {
        self.to = self.to.max(p.to);
        self.on_secs += (p.to - p.from).num_seconds();
        self.kwh += p.wh / 1000.0;
        let sum = |a: Option<Decimal>, b: Option<Decimal>| a.zip(b).map(|(a, b)| a + b);
        self.cost = sum(self.cost, p.cost);
        self.cost_base = sum(self.cost_base, p.cost_base);
    }
}

/// Joins consecutive stretches in the same band.
fn join(pieces: &[Piece]) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for p in pieces {
        match out.last_mut() {
            Some(s) if s.to == p.from && s.band == p.band => s.add(p),
            _ => out.push(Segment::new(p)),
        }
    }
    out
}

/// Start and end of the mark of `step` local hours that `t` falls in.
fn bucket(t: DateTime<Utc>, step: u32, zone: &Zone) -> (DateTime<Utc>, DateTime<Utc>) {
    let local = t.with_timezone(&zone.tz);
    if step == 1 {
        let start = t.duration_trunc(TimeDelta::hours(1)).expect("hour in range");
        return (start, start + TimeDelta::hours(1));
    }
    let (from, to) = day_bounds(local.date_naive(), zone.tz);
    // 6, 12 and 18 h always exist: clock changes happen at night.
    let at = |h: u32| match h {
        0 => from,
        24 => to,
        _ => {
            let naive = local.date_naive().and_hms_opt(h, 0, 0).expect("valid hour");
            zone.tz.from_local_datetime(&naive).earliest().map_or(from, |x| x.to_utc())
        }
    };
    let first = local.hour() / step * step;
    (at(first), at(first + step))
}

fn group(pieces: &[Piece], step: u32, zone: &Zone, to: DateTime<Utc>) -> Vec<Segment> {
    type WhByBand = BTreeMap<Option<Band>, f64>;
    let mut out: BTreeMap<DateTime<Utc>, (Segment, WhByBand)> = BTreeMap::new();
    for p in pieces {
        let (start, end) = bucket(p.from, step, zone);
        let (s, by_band) = out
            .entry(start)
            .and_modify(|(s, _)| s.add(p))
            .or_insert_with(|| (Segment { from: start, ..Segment::new(p) }, BTreeMap::new()));
        s.to = end.min(to);
        *by_band.entry(p.band).or_default() += p.wh;
    }
    out.into_values()
        .map(|(s, by_band)| {
            let band = by_band.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).and_then(|(b, _)| b);
            Segment { band, ..s }
        })
        .collect()
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DeviceTimeline)]
pub struct DeviceUsage {
    pub id: String,
    pub name: String,
    /// Recognized by the assistant, not measured by its own clamp.
    pub detected: bool,
    pub on_secs: i64,
    pub kwh: f64,
    /// Without the hours that have no price.
    pub cost: Decimal,
    pub cost_base: Decimal,
    /// Periods with readings. Outside them it isn't known whether it was used.
    #[schema(value_type = Vec<(DateTime<Utc>, DateTime<Utc>)>)]
    pub measured: Vec<Span>,
    pub segments: Vec<Segment>,
}

/// Band of each hour, compared with the others in its day.
fn hour_bands(prices: &[PricePoint], zone: &Zone) -> HashMap<DateTime<Utc>, Option<Band>> {
    prices
        .chunk_by(|a, b| zone.today(a.starts_at) == zone.today(b.starts_at))
        .flat_map(|day| day.iter().map(|p| p.starts_at).zip(tariff::bands(day)))
        .collect()
}

#[derive(sqlx::FromRow)]
struct Step {
    device: Uuid,
    t0: Option<DateTime<Utc>>,
    wh0: Option<f64>,
    t1: DateTime<Utc>,
    wh1: f64,
    used: bool,
    /// First reading, or first after a gap.
    starts: bool,
}

/// Price in €/MWh of each hour, with and without taxes, for the zone and taxes of the time.
pub async fn hour_prices(
    db: &PgPool,
    user: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> sqlx::Result<HashMap<DateTime<Utc>, (Decimal, Decimal)>> {
    let rows: Vec<(DateTime<Utc>, Decimal, Decimal)> = sqlx::query_as(
        "SELECT h.hour, p.price * coalesce(e.tax_factor,
                    (1 + u.electricity_tax_pct / 100) * (1 + u.vat_pct / 100)), p.price
         FROM generate_series(date_trunc('hour', $2::timestamptz), $3::timestamptz, interval '1 hour') h(hour)
         JOIN users u ON u.id = $1
         LEFT JOIN energy_hourly e ON e.user_id = u.id AND e.hour = h.hour
         CROSS JOIN LATERAL hour_price(u.id, coalesce(e.zone, u.zone), h.hour) p
         WHERE h.hour < $3 AND p.price IS NOT NULL",
    )
    .bind(user)
    .bind(from)
    .bind(to)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(h, cost, base)| (h, (cost, base))).collect())
}

/// Cost with and without taxes of some usage, with a price from `hour_prices`.
pub fn price_wh(wh: f64, price: Option<&(Decimal, Decimal)>) -> (Option<Decimal>, Option<Decimal>) {
    let mwh = Decimal::try_from(wh / 1e6).unwrap_or_default();
    price.map(|p| ((mwh * p.0).round_dp(6), (mwh * p.1).round_dp(6))).unzip()
}

/// A gap of more than 15 minutes between readings doesn't say when it was used: it isn't drawn.
pub async fn of(
    db: &PgPool,
    prices: &[PricePoint],
    user: Uuid,
    zone: &Zone,
    range: Range,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<Vec<DeviceUsage>> {
    // A clamp has several stages in `devices` if it stopped being excluded and was excluded again.
    let stages: HashMap<Uuid, Key> = sqlx::query_as::<_, (Uuid, String, i16)>(
        "SELECT id, lower(external_id), channel FROM devices WHERE user_id = $1 AND role = 'sub'",
    )
    .bind(user)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|(id, external_id, channel)| (id, (external_id, channel)))
    .collect();
    // Only the readings in use and the ends of each measured period: over a year they are a small part.
    let steps: Vec<Step> = sqlx::query_as(
        "SELECT * FROM (
             SELECT device, t0, wh0, t1, wh1, ends, coalesce(t1 - t0 > interval '15 minutes', true) AS starts,
                    coalesce(t1 - t0 <= interval '15 minutes' AND t1 > $2
                        AND (wh1 - wh0) * 3600 > $4 * extract(epoch FROM t1 - t0)::float8, false) AS used
             FROM (
                 SELECT device_id AS device, taken_at AS t1, total_wh AS wh1, lag(taken_at) OVER w AS t0,
                        lag(total_wh) OVER w AS wh0, lead(taken_at) OVER w IS NULL AS ends
                 FROM energy_samples
                 WHERE device_id = ANY($1) AND taken_at > $2 - interval '15 minutes' AND taken_at <= $3
                 WINDOW w AS (PARTITION BY device_id ORDER BY taken_at)) a) b
         WHERE used OR starts OR ends ORDER BY t1",
    )
    .bind(stages.keys().copied().collect::<Vec<_>>())
    .bind(from)
    .bind(to)
    .bind(MIN_WATTS)
    .fetch_all(db)
    .await?;
    let price_of = hour_prices(db, user, from, to).await?;
    let band_of = hour_bands(prices, zone);
    let mut pieces: HashMap<&Key, Vec<Piece>> = HashMap::new();
    let mut measured: HashMap<Uuid, Vec<Span>> = HashMap::new();
    for s in &steps {
        let spans = measured.entry(s.device).or_default();
        if s.starts {
            // The previous period ended at the reading before the gap.
            if let (Some(last), Some(t0)) = (spans.last_mut(), s.t0) {
                last.1 = t0;
            }
            spans.push((s.t1.max(from), s.t1));
        }
        if let Some(last) = spans.last_mut() {
            last.1 = s.t1;
        }
        let (true, Some(t0), Some(wh0)) = (s.used, s.t0, s.wh0) else { continue };
        for share in energy::allocate((t0, wh0), (s.t1, s.wh1)) {
            let start = t0.max(share.hour);
            let (a, b) = (start.max(from), s.t1.min(share.hour + TimeDelta::hours(1)));
            if a >= b {
                continue;
            }
            // The first stretch may have started before the period.
            let wh = share.wh * (b - a).as_seconds_f64() / (b - start).as_seconds_f64();
            let (cost, cost_base) = price_wh(wh, price_of.get(&share.hour));
            pieces.entry(&stages[&s.device]).or_default().push(Piece {
                from: a,
                to: b,
                wh,
                cost,
                cost_base,
                band: band_of.get(&share.hour).copied().flatten(),
            });
        }
    }

    let row = |id, name, detected, measured, pieces: Vec<Piece>| DeviceUsage {
        id,
        name,
        detected,
        on_secs: pieces.iter().map(|p| (p.to - p.from).num_seconds()).sum(),
        kwh: pieces.iter().map(|p| p.wh).sum::<f64>() / 1000.0,
        cost: pieces.iter().filter_map(|p| p.cost).sum(),
        cost_base: pieces.iter().filter_map(|p| p.cost_base).sum(),
        measured,
        segments: match range.step_hours() {
            None => join(&pieces),
            Some(step) => group(&pieces, step, zone, to),
        },
    };
    let mut out = Vec::new();
    for d in energy::devices(db, user).await? {
        let key = (d.external_id.clone(), d.channel);
        let mut measured: Vec<_> = stages
            .iter()
            .filter(|(_, k)| **k == key)
            .filter_map(|(id, _)| measured.get(id))
            .flatten()
            .copied()
            .filter(|(_, end)| *end > from)
            .collect();
        measured.sort_unstable();
        if measured.is_empty() && !d.active {
            continue;
        }
        let pieces = pieces.remove(&key).unwrap_or_default();
        out.push(row(format!("{}:{}", key.0, key.1), d.name, false, measured, pieces));
    }
    for k in known::known(db, user, from, to).await? {
        let pieces = known::split_hours(&k.spans)
            .iter()
            .map(|s| {
                let (wh, hour) = (known::wh(s), known::hour(s.from));
                let (cost, cost_base) = price_wh(wh, price_of.get(&hour));
                Piece {
                    from: s.from,
                    to: s.to,
                    wh,
                    cost,
                    cost_base,
                    band: band_of.get(&hour).copied().flatten(),
                }
            })
            .collect();
        let name = match &k.meter {
            Some((_, meter)) => format!("{} (en {meter})", assistant::name(&k.kind)),
            None => assistant::name(&k.kind).to_owned(),
        };
        out.push(row(k.id(), name, true, Vec::new(), pieces));
    }
    // Fixed order: rows don't move when the period changes.
    out.sort_by_cached_key(|d| (d.name.to_lowercase(), d.id.clone()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prices::ZONES;

    fn t(d: u32, h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap()
    }
    fn piece(from: DateTime<Utc>, minutes: i64, wh: f64, band: Band) -> Piece {
        let cost = Some(Decimal::ONE);
        Piece { from, to: from + TimeDelta::minutes(minutes), wh, cost, cost_base: cost, band: Some(band) }
    }

    #[test]
    fn joins_only_contiguous_pieces_of_the_same_band() {
        let s = join(&[
            piece(t(24, 9, 50), 5, 10.0, Band::Low),
            piece(t(24, 9, 55), 5, 10.0, Band::Low),
            piece(t(24, 10, 0), 5, 10.0, Band::High),
            piece(t(24, 10, 10), 5, 10.0, Band::High),
        ]);
        assert_eq!(s.len(), 3);
        assert_eq!((s[0].from, s[0].to, s[0].on_secs), (t(24, 9, 50), t(24, 10, 0), 600));
        assert_eq!((s[0].kwh, s[0].cost), (0.02, Some(Decimal::TWO)));
    }

    #[test]
    fn groups_by_local_day_with_the_band_of_most_consumption() {
        // 23:30 UTC is already the next day in Madrid.
        let pieces = [
            piece(t(23, 23, 30), 30, 500.0, Band::High),
            piece(t(24, 12, 0), 60, 100.0, Band::Low),
            piece(t(24, 13, 0), 60, 100.0, Band::Low),
        ];
        let s = group(&pieces, 24, &ZONES[0], t(24, 20, 0));
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].from, s[0].to), (t(23, 23, 0), t(24, 20, 0)), "until now, not until midnight");
        assert_eq!((s[0].on_secs, s[0].band), (9000, Some(Band::High)));
        let six = group(&pieces, 6, &ZONES[0], t(24, 20, 0));
        assert_eq!(six.iter().map(|x| x.from).collect::<Vec<_>>(), [t(23, 23, 0), t(24, 11, 0)]);
    }

    #[test]
    fn six_hour_marks_cover_a_25_hour_day() {
        let z = &ZONES[0];
        let (from, to) = day_bounds(NaiveDate::from_ymd_opt(2026, 10, 25).unwrap(), z.tz);
        let mut at = from;
        let mut hours = Vec::new();
        while at < to {
            let (a, b) = bucket(at, 6, z);
            assert_eq!(a, at);
            hours.push((b - a).num_hours());
            at = b;
        }
        assert_eq!((hours, at), (vec![7, 6, 6, 6], to));
    }

    #[test]
    fn ticks_are_local() {
        let day = Range::Day.ticks(t(24, 10, 0), t(25, 10, 0), &ZONES[0]);
        assert_eq!((day.len(), day[0]), (8, t(24, 11, 0)));
        assert_eq!(Range::Year.ticks(t(1, 0, 0) - TimeDelta::days(364), t(1, 0, 0), &ZONES[0]).len(), 12);
    }
}
