//! Shelly's limit of one request per second for each account.

use std::{collections::HashMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    time::{Instant, sleep_until},
};

/// Gives turns to ask Shelly. Servers that share it wait for each other.
#[async_trait]
pub trait Turns: Send + Sync {
    /// Waits until nobody else is asking with this key. The key is a secret: an implementation that takes
    /// it out of memory must store its hash.
    async fn wait(&self, key: &str) -> Box<dyn Turn>;
}

/// A turn in progress. If it is dropped without finishing, the next one doesn't wait for the pause.
#[async_trait]
pub trait Turn: Send {
    /// The next turn starts after this pause.
    async fn finish(self: Box<Self>, pause: Duration);
}

/// Turns within this server. Per account: when it can be asked again, locked while a request is in progress.
#[derive(Default)]
pub struct InMemory(Mutex<HashMap<String, Arc<Mutex<Instant>>>>);

#[async_trait]
impl Turns for InMemory {
    async fn wait(&self, key: &str) -> Box<dyn Turn> {
        let turn = {
            let mut map = self.0.lock().await;
            let now = Instant::now();
            // Accounts with no request in progress or pause pending are forgotten.
            map.retain(|_, t| Arc::strong_count(t) > 1 || t.try_lock().is_ok_and(|at| *at > now));
            map.entry(key.to_owned()).or_insert_with(|| Arc::new(Mutex::new(now))).clone()
        };
        let free_at = turn.lock_owned().await;
        sleep_until(*free_at).await;
        Box::new(free_at)
    }
}

#[async_trait]
impl Turn for OwnedMutexGuard<Instant> {
    async fn finish(mut self: Box<Self>, pause: Duration) {
        **self = Instant::now() + pause;
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use super::*;

    #[tokio::test]
    async fn one_at_a_time_per_account() {
        let turns = InMemory::default();
        let soon = Duration::from_millis(50);
        let first = turns.wait("a").await;
        assert!(timeout(soon, turns.wait("a")).await.is_err(), "in progress");
        assert!(timeout(soon, turns.wait("b")).await.is_ok(), "another account doesn't wait");
        first.finish(Duration::from_millis(200)).await;
        assert!(timeout(soon, turns.wait("a")).await.is_err(), "in the pause");
        assert!(timeout(Duration::from_secs(5), turns.wait("a")).await.is_ok());
    }
}
