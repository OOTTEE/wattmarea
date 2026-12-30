use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use async_trait::async_trait;

/// Attempt limit, per key and sliding window. It is async so that several servers can share it, in the
/// database or in Redis. An implementation that can't reach its store refuses the attempt: it protects
/// passwords.
#[async_trait]
pub trait RateLimiter: Send + Sync {
    /// Records an attempt; returns `false` if the maximum is exceeded.
    async fn hit(&self, key: &str, max: usize, window: Duration) -> bool;
    async fn clear(&self, key: &str);
}

/// Each server counts its own attempts.
#[derive(Default)]
pub struct InMemory(Mutex<HashMap<String, (Duration, Vec<Instant>)>>);

#[async_trait]
impl RateLimiter for InMemory {
    async fn hit(&self, key: &str, max: usize, window: Duration) -> bool {
        let now = Instant::now();
        let mut map = self.0.lock().unwrap();
        if map.len() > 10_000 {
            map.retain(|_, (w, v)| v.last().is_some_and(|t| now - *t < *w));
        }
        let (_, hits) = map.entry(key.to_owned()).or_insert_with(|| (window, Vec::new()));
        hits.retain(|t| now - *t < window);
        if hits.len() >= max {
            return false;
        }
        hits.push(now);
        true
    }

    async fn clear(&self, key: &str) {
        self.0.lock().unwrap().remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocks_after_max_until_cleared() {
        let l = InMemory::default();
        let w = Duration::from_secs(60);
        assert!(l.hit("a", 2, w).await);
        assert!(l.hit("a", 2, w).await);
        assert!(!l.hit("a", 2, w).await);
        assert!(l.hit("b", 2, w).await);
        l.clear("a").await;
        assert!(l.hit("a", 2, w).await);
    }
}
