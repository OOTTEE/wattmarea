//! Shelly as a source of readings, through its cloud.

use std::sync::Arc;

use async_trait::async_trait;

use super::ShellyClient;
use crate::{
    meters::Reading,
    sources::{Access, EnergySource},
};

pub const CLOUD: &str = "shelly_cloud";

pub struct Cloud(pub Arc<ShellyClient>);

#[async_trait]
impl EnergySource for Cloud {
    fn kind(&self) -> &'static str {
        CLOUD
    }

    async fn read(&self, a: &Access, devices: &[&str]) -> anyhow::Result<Vec<anyhow::Result<Vec<Reading>>>> {
        self.0.read_many(&a.server, &a.key, devices).await
    }
}
