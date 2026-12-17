//! Shared bandwidth limiter (simple pacing scheduler).

use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;

pub struct RateLimiter {
    bytes_per_sec: u64,
    next_free: Mutex<Instant>,
}

impl RateLimiter {
    /// `0` disables limiting.
    pub fn new(bytes_per_sec: u64) -> Self {
        Self {
            bytes_per_sec,
            next_free: Mutex::new(Instant::now()),
        }
    }

    /// Wait until `n` bytes may be consumed.
    pub async fn acquire(&self, n: usize) {
        if self.bytes_per_sec == 0 || n == 0 {
            return;
        }
        let cost = Duration::from_secs_f64(n as f64 / self.bytes_per_sec as f64);
        let wait_until = {
            let mut next = self.next_free.lock().unwrap();
            let now = Instant::now();
            let start = if *next > now { *next } else { now };
            *next = start + cost;
            start
        };
        // Allow short bursts (<50ms of debt) without sleeping.
        if wait_until > Instant::now() + Duration::from_millis(50) {
            tokio::time::sleep_until(wait_until).await;
        }
    }
}
