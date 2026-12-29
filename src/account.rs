//! Accounts and their zone. Used by the web API, the jobs and the bot.

use rust_decimal::Decimal;
use uuid::Uuid;

use crate::prices::{ZONES, Zone, tax_factor};

/// An account and what its prices depend on.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub zone: String,
    pub electricity_tax_pct: Decimal,
    pub vat_pct: Decimal,
}

impl User {
    pub fn zone(&self) -> &'static Zone {
        zone_of(&self.zone)
    }
    pub fn factor(&self) -> Decimal {
        tax_factor(self.electricity_tax_pct, self.vat_pct)
    }
}

pub fn zone_of(id: &str) -> &'static Zone {
    Zone::find(id).unwrap_or(&ZONES[0])
}
