//! Where meters are read from. Each kind of source that is asked has an adapter, and the jobs only know
//! this interface. A gateway isn't asked: it sends its readings, and `push` sorts them.

pub mod push;
mod store;

use std::sync::Arc;

use async_trait::async_trait;
use uuid::Uuid;

use crate::meters::Reading;
pub use store::{active, failed, polled, push_meters, pushed, recovered, save_power, save_powers, save_seen};

/// The kind of the sources that send their readings.
pub const GATEWAY: &str = "gateway";

/// What a source needs to be asked, already decrypted. Each kind gives them its own meaning.
pub struct Access {
    pub server: String,
    pub key: String,
}

/// A kind of source that is asked for readings. Each one carries the power and the accumulated energy.
#[async_trait]
pub trait EnergySource: Send + Sync {
    /// The one stored in `sources.kind`.
    fn kind(&self) -> &'static str;
    /// Every channel of each device, in the same order. Fails as a whole if the source fails;
    /// otherwise, each device separately.
    async fn read(
        &self,
        access: &Access,
        devices: &[&str],
    ) -> anyhow::Result<Vec<anyhow::Result<Vec<Reading>>>>;
}

/// The kinds of source this server can ask.
#[derive(Clone, Default)]
pub struct Sources(Vec<Arc<dyn EnergySource>>);

impl Sources {
    pub fn new(list: Vec<Arc<dyn EnergySource>>) -> Self {
        Self(list)
    }

    pub fn kinds(&self) -> Vec<&'static str> {
        self.0.iter().map(|x| x.kind()).collect()
    }

    pub fn get(&self, kind: &str) -> anyhow::Result<&dyn EnergySource> {
        self.0
            .iter()
            .find(|x| x.kind() == kind)
            .map(AsRef::as_ref)
            .ok_or_else(|| anyhow::anyhow!("unknown source: {kind}"))
    }
}

/// A source with its active meters, in the same order in all three lists.
#[derive(sqlx::FromRow)]
pub struct MeterSource {
    pub id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub server: String,
    pub auth_key_enc: Vec<u8>,
    pub ids: Vec<Uuid>,
    pub external_ids: Vec<String>,
    pub channels: Vec<i16>,
}

impl MeterSource {
    /// Reads every meter. Fails as a whole if the source fails; otherwise, each meter separately.
    pub async fn read(
        &self,
        source: &dyn EnergySource,
        access: &Access,
    ) -> anyhow::Result<Vec<(Uuid, anyhow::Result<Reading>)>> {
        // Several channels may belong to the same device: it is requested only once.
        let mut devices: Vec<&str> = self.external_ids.iter().map(String::as_str).collect();
        devices.sort_unstable_by_key(|d| d.to_lowercase());
        devices.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        let results = source.read(access, &devices).await?;
        anyhow::ensure!(results.len() == devices.len(), "the source didn't answer for every device");
        Ok(self
            .ids
            .iter()
            .zip(&self.external_ids)
            .zip(&self.channels)
            .map(|((id, device), channel)| {
                let i =
                    devices.iter().position(|d| d.eq_ignore_ascii_case(device)).expect("it is in the list");
                let reading = match &results[i] {
                    Ok(list) => list
                        .iter()
                        .find(|r| r.channel == *channel)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("El canal {} no existe", channel + 1)),
                    Err(e) => Err(anyhow::anyhow!("{e:#}")),
                };
                (*id, reading)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two channels in each device, except in "roto".
    struct Fake;

    #[async_trait]
    impl EnergySource for Fake {
        fn kind(&self) -> &'static str {
            "fake"
        }

        async fn read(
            &self,
            a: &Access,
            devices: &[&str],
        ) -> anyhow::Result<Vec<anyhow::Result<Vec<Reading>>>> {
            anyhow::ensure!(a.key == "k", "clave");
            assert_eq!(devices.len(), 2, "each device is requested once");
            let read = |d: &&str| match *d {
                "roto" => Err(anyhow::anyhow!("sin conexión")),
                _ => Ok((0..2)
                    .map(|c| Reading { channel: c, power_w: 100.0 * f64::from(c), ..Default::default() })
                    .collect()),
            };
            Ok(devices.iter().map(read).collect())
        }
    }

    #[tokio::test]
    async fn each_meter_gets_its_channel_or_its_error() {
        let source = MeterSource {
            id: Uuid::nil(),
            user_id: Uuid::nil(),
            kind: "fake".into(),
            server: String::new(),
            auth_key_enc: Vec::new(),
            ids: (0..4).map(Uuid::from_u128).collect(),
            external_ids: ["ABC", "roto", "abc", "abc"].map(String::from).to_vec(),
            channels: vec![1, 0, 0, 2],
        };
        let sources = Sources::new(vec![Arc::new(Fake)]);
        assert_eq!(sources.kinds(), ["fake"]);
        assert!(sources.get("other").is_err());
        let access = |key: &str| Access { server: String::new(), key: key.into() };
        let fake = sources.get("fake").unwrap();
        assert!(source.read(fake, &access("x")).await.is_err());
        let list = source.read(fake, &access("k")).await.unwrap();
        let text: Vec<_> = list
            .iter()
            .map(|(id, r)| (id.as_u128(), r.as_ref().map(|r| r.power_w).map_err(|e| e.to_string())))
            .collect();
        assert_eq!(
            text,
            [
                (0, Ok(100.0)),
                (1, Err("sin conexión".into())),
                (2, Ok(0.0)),
                (3, Err("El canal 3 no existe".into()))
            ]
        );
    }
}
