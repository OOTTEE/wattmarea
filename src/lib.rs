pub mod account;
pub mod api;
pub mod assistant;
pub mod bill;
pub mod bot;
pub mod config;
pub mod crypto;
pub mod energy;
pub mod error;
pub mod jobs;
pub mod lang;
pub mod meters;
pub mod notify;
pub mod prices;
pub mod ratelimit;
pub mod schema;
pub mod shelly;
pub mod sources;
pub mod standby;
pub mod tariff;
pub mod usage;

use std::sync::Arc;

use sqlx::PgPool;

/// Comes from `Cargo.toml`, the only place where it is written. `release.sh` changes it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Arc<config::Config>,
    pub cipher: Arc<crypto::Cipher>,
    pub shelly: Arc<shelly::ShellyClient>,
    /// Every kind of source the meters can be read from.
    pub sources: Arc<sources::Sources>,
    pub prices: Arc<prices::PriceService>,
    pub notifiers: Arc<notify::Notifiers>,
    pub limiter: Arc<dyn ratelimit::RateLimiter>,
}

impl AppState {
    pub fn new(db: PgPool, config: config::Config) -> anyhow::Result<Self> {
        let shelly = Arc::new(shelly::ShellyClient::new(config.shelly_base_url.clone())?);
        let sources = sources::Sources::new(vec![
            Arc::new(shelly::sources::Cloud(shelly.clone())),
            Arc::new(shelly::sources::Local { client: shelly.clone(), network: config.local_network }),
        ]);
        Ok(Self {
            cipher: Arc::new(crypto::Cipher::new(&config.app_secret)),
            shelly,
            sources: Arc::new(sources),
            prices: Arc::new(prices::PriceService::pvpc(db.clone())?),
            notifiers: Arc::new(notify::Notifiers::new(&config)?),
            limiter: Arc::new(ratelimit::InMemory::default()),
            config: Arc::new(config),
            db,
        })
    }
}
