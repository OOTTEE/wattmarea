//! Shelly as a source of readings: through its cloud and on the home network.

use std::sync::Arc;

use async_trait::async_trait;

use super::{
    ShellyClient,
    local::{LocalNetwork, same_device},
};
use crate::{
    meters::Reading,
    sources::{Access, EnergySource},
};

pub const CLOUD: &str = "shelly_cloud";
pub const LOCAL: &str = "shelly_local";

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

/// Each device is a source of its own, with its address as the server.
pub struct Local {
    pub client: Arc<ShellyClient>,
    pub network: Option<LocalNetwork>,
}

#[async_trait]
impl EnergySource for Local {
    fn kind(&self) -> &'static str {
        LOCAL
    }

    async fn read(&self, a: &Access, devices: &[&str]) -> anyhow::Result<Vec<anyhow::Result<Vec<Reading>>>> {
        let (mac, readings) = self.client.read_local(self.network, &a.server, &a.key).await?;
        // The router may have given the address to another Shelly: its usage isn't this meter's.
        let check = |d: &&str| match same_device(d, &mac) {
            true => Ok(readings.clone()),
            false => Err(anyhow::anyhow!("En {} ahora hay otro Shelly", a.server)),
        };
        Ok(devices.iter().map(check).collect())
    }
}
