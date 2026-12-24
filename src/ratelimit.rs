use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Límite de intentos en memoria, por clave y ventana deslizante.
#[derive(Default)]
pub struct RateLimiter(Mutex<HashMap<String, (Duration, Vec<Instant>)>>);

impl RateLimiter {
    /// Registra un intento; devuelve `false` si se supera el máximo.
    pub fn hit(&self, key: String, max: usize, window: Duration) -> bool {
        let now = Instant::now();
        let mut map = self.0.lock().unwrap();
        if map.len() > 10_000 {
            map.retain(|_, (w, v)| v.last().is_some_and(|t| now - *t < *w));
        }
        let (_, hits) = map.entry(key).or_insert_with(|| (window, Vec::new()));
        hits.retain(|t| now - *t < window);
        if hits.len() >= max {
            return false;
        }
        hits.push(now);
        true
    }

    pub fn clear(&self, key: &str) {
        self.0.lock().unwrap().remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_max_until_cleared() {
        let l = RateLimiter::default();
        let w = Duration::from_secs(60);
        assert!(l.hit("a".into(), 2, w));
        assert!(l.hit("a".into(), 2, w));
        assert!(!l.hit("a".into(), 2, w));
        assert!(l.hit("b".into(), 2, w));
        l.clear("a");
        assert!(l.hit("a".into(), 2, w));
    }
}
