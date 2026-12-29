//! What each account pays for energy. Without a stored tariff, it is the PVPC.
//! The price of an hour is worked out in the database, in `hour_price`.

mod store;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::prices::{self, Band, PricePoint};
pub use store::{day, list, prices, store};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = TariffKind)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Kind {
    Pvpc,
    /// The same price at any hour.
    Fixed,
    /// Peak, mid-peak and off-peak.
    Periods,
}

/// Prices in €/kWh before taxes. Only the ones its kind uses.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Tariff {
    /// Start of a local day.
    pub starts_at: DateTime<Utc>,
    pub kind: Kind,
    pub price_kwh: Option<Decimal>,
    pub peak_kwh: Option<Decimal>,
    pub flat_kwh: Option<Decimal>,
    pub valley_kwh: Option<Decimal>,
}

impl Tariff {
    pub fn pvpc() -> Self {
        Self {
            starts_at: DateTime::UNIX_EPOCH,
            kind: Kind::Pvpc,
            price_kwh: None,
            peak_kwh: None,
            flat_kwh: None,
            valley_kwh: None,
        }
    }
}

/// Whether every price is the same: then there is no better hour to choose.
pub fn is_flat(prices: &[PricePoint]) -> bool {
    prices.windows(2).all(|w| w[0].price_mwh == w[1].price_mwh)
}

/// Band of each price in a day. With a fixed price there are no cheap or expensive hours.
pub fn bands(day: &[PricePoint]) -> Vec<Option<Band>> {
    day.iter().zip(prices::bands(day)).map(|(p, band)| (!is_fixed(p)).then_some(band)).collect()
}

pub fn is_fixed(p: &PricePoint) -> bool {
    p.source == "fixed"
}
