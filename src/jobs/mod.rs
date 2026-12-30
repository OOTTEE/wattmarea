//! Periodic jobs, in groups that can run on different servers. Each function does one pass and receives the
//! time, so that it can be tested.

mod ingestor;
mod nilm;
mod notify;

use std::{str::FromStr, time::Duration};

use anyhow::{Context, bail};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use tokio::{
    task::JoinSet,
    time::{MissedTickBehavior, interval, sleep, timeout},
};

pub use ingestor::{
    cleanup, close_days, invalidate_tariff, poll_fine, poll_meters, push_tariffs, refresh_prices,
};
pub use notify::{enqueue_daily, enqueue_standby, enqueue_summaries};

use crate::AppState;

/// What this server does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    All,
    /// Only the web app and the API.
    Api,
    /// Only one group of jobs, without the web app.
    Jobs(Group),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Ingestor,
    Nilm,
    Notify,
}

impl Role {
    pub fn serves_web(self) -> bool {
        matches!(self, Role::All | Role::Api)
    }

    fn groups(self) -> Vec<Group> {
        match self {
            Role::All => vec![Group::Ingestor, Group::Nilm, Group::Notify],
            Role::Api => vec![],
            Role::Jobs(g) => vec![g],
        }
    }
}

impl FromStr for Role {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> {
        Ok(match s {
            "all" => Role::All,
            "api" => Role::Api,
            "ingestor" => Role::Jobs(Group::Ingestor),
            "nilm" => Role::Jobs(Group::Nilm),
            "notify" => Role::Jobs(Group::Notify),
            _ => bail!("the role must be all, api, ingestor, nilm or notify"),
        })
    }
}

/// First key of the locks. Any fixed number: it only sets them apart from other uses of the database.
const LOCKS: i32 = 0x7761_7474;
/// How often a server checks that it still has its lock, or tries to get it.
const CHECK: Duration = Duration::from_secs(5);
/// PostgreSQL frees the lock of a server that vanished after about 25 seconds (`KEEPALIVE`). With `CHECK`,
/// a server that is cut off has stopped its jobs well before.
const NO_ANSWER: Duration = Duration::from_secs(5);
const KEEPALIVE: &str = "SELECT set_config('tcp_keepalives_idle', '10', false),
    set_config('tcp_keepalives_interval', '5', false), set_config('tcp_keepalives_count', '3', false)";

impl Group {
    /// Second key of the lock. Never reuse or change one: servers of different versions share them.
    fn key(self) -> i32 {
        match self {
            Group::Ingestor => 1,
            Group::Nilm => 2,
            Group::Notify => 3,
        }
    }

    fn start(self, s: &AppState) -> JoinSet<()> {
        let mut jobs = JoinSet::new();
        match self {
            Group::Ingestor => ingestor::start(s, &mut jobs),
            Group::Nilm => nilm::start(s, &mut jobs),
            Group::Notify => notify::start(s, &mut jobs),
        }
        jobs
    }
}

/// Runs the jobs of this server's role until the result is dropped. Among the servers that share a database,
/// only one runs each group; the others wait to take over.
pub fn spawn_all(s: &AppState) -> JoinSet<()> {
    let mut groups = JoinSet::new();
    for group in s.config.role.groups() {
        let s = s.clone();
        groups.spawn(async move {
            // A connection of its own: the lock lasts as long as it does.
            let db = s.db.connect_options();
            loop {
                if let Err(e) = lead(&s, group, &db).await {
                    tracing::warn!(?group, error = format!("{e:#}"), "the jobs are stopped");
                }
                sleep(CHECK).await;
            }
        });
    }
    groups
}

/// Waits for the group's lock and runs its jobs while the connection that holds it answers.
async fn lead(s: &AppState, group: Group, db: &PgConnectOptions) -> anyhow::Result<()> {
    let mut lock = answer(PgConnection::connect_with(db)).await?;
    answer(sqlx::query(KEEPALIVE).execute(&mut lock)).await?;
    let mut waiting = false;
    while !answer(
        sqlx::query_scalar("SELECT pg_try_advisory_lock($1, $2)")
            .bind(LOCKS)
            .bind(group.key())
            .fetch_one(&mut lock),
    )
    .await?
    {
        if !waiting {
            tracing::info!(?group, "another server runs these jobs: waiting to take over");
            waiting = true;
        }
        sleep(CHECK).await;
    }
    tracing::info!(?group, "running the jobs");
    let mut jobs = group.start(s);
    let lost = loop {
        sleep(CHECK).await;
        if let Err(e) = answer(sqlx::query("SELECT 1").execute(&mut lock)).await {
            break e;
        }
    };
    jobs.shutdown().await;
    Err(lost)
}

async fn answer<T>(query: impl Future<Output = sqlx::Result<T>>) -> anyhow::Result<T> {
    timeout(NO_ANSWER, query)
        .await
        .context("PostgreSQL does not answer")?
        .context("lost the connection that holds the lock")
}

fn every<F, Fut>(jobs: &mut JoinSet<()>, name: &'static str, secs: u64, s: &AppState, job: F)
where
    F: Fn(AppState) -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send,
{
    let s = s.clone();
    jobs.spawn(async move {
        let mut tick = interval(Duration::from_secs(secs));
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if let Err(e) = job(s.clone()).await {
                tracing::error!(job = name, error = format!("{e:#}"), "job failed");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_role_does_its_part() {
        let of = |name: &str| {
            let role: Role = name.parse().unwrap();
            (role.serves_web(), role.groups())
        };
        assert_eq!(of("all"), (true, vec![Group::Ingestor, Group::Nilm, Group::Notify]));
        assert_eq!(of("api"), (true, vec![]));
        assert_eq!(of("ingestor"), (false, vec![Group::Ingestor]));
        assert_eq!(of("nilm"), (false, vec![Group::Nilm]));
        assert_eq!(of("notify"), (false, vec![Group::Notify]));
        assert!("todo".parse::<Role>().is_err());
    }
}
