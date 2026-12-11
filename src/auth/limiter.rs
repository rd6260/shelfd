//! In-memory login throttling. A 4-digit PIN has only 10,000 values, so
//! failed attempts are limited both per username and per client IP.
//!
//! - Per username: every 5 consecutive failures lock the account for
//!   1 min, then 2, 4, 8 ... capped at 1 hour. A successful login resets it.
//! - Per IP: at most 30 failures per 15-minute window.
//!
//! State is forgotten after 24 h without failures, and on restart.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const USER_MAX_FAILURES: u32 = 5;
pub const USER_BASE_LOCK: Duration = Duration::from_secs(60);
pub const USER_MAX_LOCK: Duration = Duration::from_secs(60 * 60);
pub const IP_MAX_FAILURES: u32 = 30;
pub const IP_WINDOW: Duration = Duration::from_secs(15 * 60);
const FORGET_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const PRUNE_ABOVE: usize = 10_000;

#[derive(Default)]
pub struct LoginLimiter {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    users: HashMap<String, UserEntry>,
    ips: HashMap<IpAddr, IpEntry>,
}

struct UserEntry {
    failures: u32,
    lockouts: u32,
    locked_until: Option<Instant>,
    last_failure: Instant,
}

struct IpEntry {
    window_start: Instant,
    failures: u32,
}

fn key(username: &str) -> String {
    username.trim().to_ascii_lowercase()
}

impl LoginLimiter {
    /// `Err(retry_after)` if this attempt must be refused without checking the PIN.
    pub fn check(&self, username: &str, ip: Option<IpAddr>) -> Result<(), Duration> {
        self.check_at(username, ip, Instant::now())
    }

    pub fn record_failure(&self, username: &str, ip: Option<IpAddr>) {
        self.record_failure_at(username, ip, Instant::now())
    }

    pub fn record_success(&self, username: &str) {
        self.inner.lock().unwrap().users.remove(&key(username));
    }

    fn check_at(&self, username: &str, ip: Option<IpAddr>, now: Instant) -> Result<(), Duration> {
        let inner = self.inner.lock().unwrap();
        let mut wait = Duration::ZERO;
        if let Some(until) = inner.users.get(&key(username)).and_then(|e| e.locked_until) {
            wait = wait.max(until.saturating_duration_since(now));
        }
        if let Some(e) = ip.and_then(|ip| inner.ips.get(&ip))
            && e.failures >= IP_MAX_FAILURES
        {
            wait = wait.max((e.window_start + IP_WINDOW).saturating_duration_since(now));
        }
        if wait.is_zero() { Ok(()) } else { Err(wait) }
    }

    fn record_failure_at(&self, username: &str, ip: Option<IpAddr>, now: Instant) {
        let mut inner = self.inner.lock().unwrap();
        if inner.users.len() + inner.ips.len() > PRUNE_ABOVE {
            inner
                .users
                .retain(|_, e| now.duration_since(e.last_failure) < FORGET_AFTER);
            inner
                .ips
                .retain(|_, e| now.duration_since(e.window_start) < IP_WINDOW);
        }

        let entry = inner.users.entry(key(username)).or_insert(UserEntry {
            failures: 0,
            lockouts: 0,
            locked_until: None,
            last_failure: now,
        });
        if now.duration_since(entry.last_failure) >= FORGET_AFTER {
            entry.lockouts = 0;
            entry.failures = 0;
        }
        entry.last_failure = now;
        entry.failures += 1;
        if entry.failures >= USER_MAX_FAILURES {
            entry.failures = 0;
            entry.lockouts += 1;
            let factor = 1u32 << (entry.lockouts - 1).min(16);
            entry.locked_until = Some(now + (USER_BASE_LOCK * factor).min(USER_MAX_LOCK));
        }

        if let Some(ip) = ip {
            let e = inner.ips.entry(ip).or_insert(IpEntry {
                window_start: now,
                failures: 0,
            });
            if now.duration_since(e.window_start) >= IP_WINDOW {
                *e = IpEntry {
                    window_start: now,
                    failures: 0,
                };
            }
            e.failures += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    fn fail_n(l: &LoginLimiter, user: &str, ip: Option<IpAddr>, n: u32, now: Instant) {
        for _ in 0..n {
            l.record_failure_at(user, ip, now);
        }
    }

    #[test]
    fn user_lockout_escalates_and_caps() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        fail_n(&l, "Rohan", None, 4, t0);
        assert!(
            l.check_at("rohan", None, t0).is_ok(),
            "4 failures: still allowed"
        );

        fail_n(&l, "rohan", None, 1, t0);
        assert_eq!(l.check_at("ROHAN", None, t0), Err(MIN), "case-insensitive");
        assert!(l.check_at("rohan", None, t0 + MIN).is_ok(), "lock expires");

        let mut t = t0 + MIN;
        let mut expected = 2 * MIN;
        for _ in 0..8 {
            fail_n(&l, "rohan", None, 5, t);
            assert_eq!(
                l.check_at("rohan", None, t),
                Err(expected.min(USER_MAX_LOCK))
            );
            t += USER_MAX_LOCK;
            expected *= 2;
        }
        assert!(l.check_at("someone-else", None, t0).is_ok());
    }

    #[test]
    fn success_resets_user_state() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        fail_n(&l, "a", None, 4, t0);
        l.record_success("A");
        fail_n(&l, "a", None, 4, t0);
        assert!(l.check_at("a", None, t0).is_ok());
    }

    #[test]
    fn user_state_forgotten_after_a_day() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        fail_n(&l, "a", None, 15, t0); // three lockouts
        let later = t0 + FORGET_AFTER;
        fail_n(&l, "a", None, 5, later);
        assert_eq!(
            l.check_at("a", None, later),
            Err(MIN),
            "escalation restarted"
        );
    }

    #[test]
    fn ip_limit_spans_usernames_and_resets_with_window() {
        let l = LoginLimiter::default();
        let ip: IpAddr = "100.64.0.7".parse().unwrap();
        let t0 = Instant::now();
        for i in 0..IP_MAX_FAILURES {
            // Spread across usernames so no single user locks.
            l.record_failure_at(&format!("u{}", i % 10), Some(ip), t0);
        }
        // u0..u9 each have 3 failures: unlocked, but the IP is blocked.
        assert_eq!(l.check_at("fresh", Some(ip), t0), Err(IP_WINDOW));
        assert!(
            l.check_at("fresh", Some("100.64.0.8".parse().unwrap()), t0)
                .is_ok()
        );
        assert!(l.check_at("fresh", Some(ip), t0 + IP_WINDOW).is_ok());
    }
}
