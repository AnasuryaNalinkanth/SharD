//! Pacing for Discord: per-route rate-limit buckets (from Discord's
//! `X-RateLimit-*` headers and 429 answers) and an adaptive limit on how many
//! pieces move at once (start 4, halve on a 429, grow by one after a run of
//! clean requests).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::sync::Notify;

pub struct RateLimiter {
    inner: Mutex<Limits>,
    pub max_wait: Duration,
}

struct Limits {
    buckets: HashMap<String, (i64, Instant)>, // route -> (remaining, reset at)
    global_until: Option<Instant>,
    waited: Duration,
}

impl Default for RateLimiter {
    fn default() -> Self {
        RateLimiter {
            inner: Mutex::new(Limits { buckets: HashMap::new(), global_until: None, waited: Duration::ZERO }),
            max_wait: Duration::from_secs(60),
        }
    }
}

impl RateLimiter {
    /// Wait until a request on `route` would be allowed, and count it.
    pub async fn acquire(&self, route: &str) {
        loop {
            let wait = {
                let mut l = self.inner.lock().unwrap();
                let now = Instant::now();
                let mut wait = l.global_until.map(|g| g.saturating_duration_since(now)).unwrap_or_default();
                if let Some(&(_, reset)) = l.buckets.get(route) {
                    if reset <= now {
                        l.buckets.remove(route);
                    }
                }
                if let Some(b) = l.buckets.get(route) {
                    if b.0 <= 0 {
                        wait = wait.max(b.1.saturating_duration_since(now));
                    }
                }
                if wait.is_zero() {
                    if let Some(b) = l.buckets.get_mut(route) {
                        b.0 -= 1; // reserve a request from the bucket
                    }
                    return;
                }
                let wait = wait.min(self.max_wait);
                l.waited += wait;
                wait
            };
            tokio::time::sleep(wait).await;
        }
    }

    pub fn update(&self, route: &str, headers: &reqwest::header::HeaderMap) {
        let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).and_then(|s| s.parse::<f64>().ok());
        if let (Some(rem), Some(reset)) = (get("x-ratelimit-remaining"), get("x-ratelimit-reset-after")) {
            let reset = Duration::from_secs_f64(reset.clamp(0.0, self.max_wait.as_secs_f64()));
            self.inner.lock().unwrap().buckets.insert(route.to_string(), (rem as i64, Instant::now() + reset));
        }
    }

    /// A 429: nothing more on this route (or anywhere, if global) until then.
    pub fn limited(&self, route: &str, retry_after: f64, global: bool) {
        let until = Instant::now() + Duration::from_secs_f64(retry_after.clamp(0.0, self.max_wait.as_secs_f64()));
        let mut l = self.inner.lock().unwrap();
        if global {
            l.global_until = Some(l.global_until.map_or(until, |g| g.max(until)));
        } else {
            l.buckets.insert(route.to_string(), (0, until));
        }
    }

    pub fn waited(&self) -> Duration {
        self.inner.lock().unwrap().waited
    }
}

pub struct AdaptiveConcurrency {
    pub low: usize,
    pub high: usize,
    grow_after: usize,
    state: Mutex<(usize, usize, usize)>, // (limit, active, clean run)
    notify: Notify,
}

impl AdaptiveConcurrency {
    pub fn new(start: usize, low: usize, high: usize) -> Self {
        AdaptiveConcurrency {
            low,
            high,
            grow_after: 8,
            state: Mutex::new((start.clamp(low, high), 0, 0)),
            notify: Notify::new(),
        }
    }

    pub fn limit(&self) -> usize {
        self.state.lock().unwrap().0
    }

    pub async fn slot(&self) -> Slot<'_> {
        loop {
            let notified = self.notify.notified();
            {
                let mut s = self.state.lock().unwrap();
                if s.1 < s.0 {
                    s.1 += 1;
                    return Slot(self);
                }
            }
            notified.await;
        }
    }

    pub fn on_limited(&self) {
        let mut s = self.state.lock().unwrap();
        s.0 = (s.0 / 2).max(self.low);
        s.2 = 0;
    }

    pub fn on_success(&self) {
        let mut s = self.state.lock().unwrap();
        s.2 += 1;
        if s.2 >= self.grow_after && s.0 < self.high {
            s.0 += 1;
            s.2 = 0;
            drop(s);
            self.notify.notify_waiters();
        }
    }
}

pub struct Slot<'a>(&'a AdaptiveConcurrency);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().1 -= 1;
        self.0.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_and_grows() {
        let a = AdaptiveConcurrency::new(4, 1, 8);
        a.on_limited();
        assert_eq!(a.limit(), 2);
        a.on_limited();
        a.on_limited();
        assert_eq!(a.limit(), 1);
        for _ in 0..8 {
            a.on_success();
        }
        assert_eq!(a.limit(), 2);
    }

    #[tokio::test]
    async fn waits_for_bucket_reset() {
        let r = RateLimiter::default();
        r.limited("GET x", 0.05, false);
        let t = Instant::now();
        r.acquire("GET x").await;
        assert!(t.elapsed() >= Duration::from_millis(40));
        r.acquire("GET y").await; // other routes are not held up
    }
}
