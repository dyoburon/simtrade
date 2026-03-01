use dashmap::DashMap;
use std::time::Instant;

pub struct RateLimiter {
    windows: DashMap<String, (u32, Instant)>,
    max_per_sec: u32,
}

impl RateLimiter {
    pub fn new(max_per_sec: u32) -> Self {
        Self {
            windows: DashMap::new(),
            max_per_sec,
        }
    }

    pub fn check(&self, uid: &str) -> bool {
        let now = Instant::now();
        let mut entry = self.windows.entry(uid.to_string()).or_insert((0, now));
        let (count, window_start) = entry.value_mut();

        if now.duration_since(*window_start).as_secs_f64() >= 1.0 {
            *count = 1;
            *window_start = now;
            return true;
        }

        if *count >= self.max_per_sec {
            return false;
        }

        *count += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_allows_up_to_limit() {
        let limiter = RateLimiter::new(5);
        for _ in 0..5 {
            assert!(limiter.check("user1"));
        }
        assert!(!limiter.check("user1")); // 6th should fail
    }

    #[test]
    fn test_different_users_independent() {
        let limiter = RateLimiter::new(2);
        assert!(limiter.check("user1"));
        assert!(limiter.check("user1"));
        assert!(!limiter.check("user1")); // user1 exhausted

        // user2 should still work
        assert!(limiter.check("user2"));
        assert!(limiter.check("user2"));
    }
}
