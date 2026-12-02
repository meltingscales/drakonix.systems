//! Per-IP rate limiting with exponential backoff.
//!
//! Each limiter allows `max_requests` per `window` per client IP. An IP that
//! exceeds the limit is blocked for `window * 2^(strikes - 1)` (capped at
//! `MAX_PENALTY`), so repeat offenders back off exponentially. Strikes are
//! forgiven after `STRIKE_DECAY` without a violation.

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_PENALTY: Duration = Duration::from_secs(3600);
const STRIKE_DECAY: Duration = Duration::from_secs(3600);
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct RateLimiter {
    name: &'static str,
    max_requests: u32,
    window: Duration,
    clients: Arc<Mutex<HashMap<IpAddr, ClientState>>>,
}

struct ClientState {
    window_start: Instant,
    count: u32,
    strikes: u32,
    blocked_until: Option<Instant>,
    last_violation: Option<Instant>,
}

impl RateLimiter {
    /// Must be called inside the tokio runtime (spawns a pruning task).
    pub fn new(name: &'static str, max_requests: u32, window: Duration) -> Self {
        let limiter = Self {
            name,
            max_requests,
            window,
            clients: Arc::new(Mutex::new(HashMap::new())),
        };

        let clients = Arc::downgrade(&limiter.clients);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(PRUNE_INTERVAL);
            loop {
                tick.tick().await;
                let Some(clients) = clients.upgrade() else { break };
                let now = Instant::now();
                clients.lock().unwrap().retain(|_, c| {
                    let blocked = c.blocked_until.is_some_and(|t| t > now);
                    let recent_window = now.duration_since(c.window_start) < window;
                    let recent_strike = c
                        .last_violation
                        .is_some_and(|t| now.duration_since(t) < STRIKE_DECAY);
                    blocked || recent_window || recent_strike
                });
            }
        });

        limiter
    }

    /// Record a request from `ip`. Returns `Err(retry_after)` if it must be rejected.
    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        let now = Instant::now();
        let mut clients = self.clients.lock().unwrap();
        let c = clients.entry(ip).or_insert(ClientState {
            window_start: now,
            count: 0,
            strikes: 0,
            blocked_until: None,
            last_violation: None,
        });

        if let Some(until) = c.blocked_until {
            if until > now {
                return Err(until - now);
            }
            c.blocked_until = None;
        }

        if c.last_violation.is_some_and(|t| now.duration_since(t) >= STRIKE_DECAY) {
            c.strikes = 0;
            c.last_violation = None;
        }

        if now.duration_since(c.window_start) >= self.window {
            c.window_start = now;
            c.count = 0;
        }

        c.count += 1;
        if c.count <= self.max_requests {
            return Ok(());
        }

        c.strikes = c.strikes.saturating_add(1);
        let factor = 1u32 << (c.strikes - 1).min(16);
        let penalty = self.window.saturating_mul(factor).min(MAX_PENALTY);
        c.blocked_until = Some(now + penalty);
        c.last_violation = Some(now);
        // Start a fresh window once the block expires.
        c.window_start = now + penalty;
        c.count = 0;
        tracing::warn!(
            "rate limit [{}]: {} blocked for {:?} (strike {})",
            self.name, ip, penalty, c.strikes
        );
        Err(penalty)
    }
}

/// Resolve the client IP. `X-Real-IP` (set by nginx) is trusted only when the
/// TCP peer is a local/private proxy; otherwise it could be spoofed by anyone
/// reaching the app port directly.
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
    let peer_ip = peer.map(|p| p.ip());
    let trusted_proxy = match peer_ip {
        Some(IpAddr::V4(v4)) => v4.is_loopback() || v4.is_private(),
        Some(IpAddr::V6(v6)) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_private()),
        None => false,
    };
    if trusted_proxy {
        if let Some(ip) = headers
            .get("x-real-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse().ok())
        {
            return Some(ip);
        }
    }
    peer_ip
}

/// Axum middleware: `middleware::from_fn_with_state(limiter, rate_limit)`.
pub async fn rate_limit(State(limiter): State<RateLimiter>, request: Request, next: Next) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);

    if let Some(ip) = client_ip(request.headers(), peer) {
        if let Err(retry_after) = limiter.check(ip) {
            let secs = retry_after.as_secs().max(1);
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, secs.to_string())],
                axum::Json(serde_json::json!({
                    "error": format!("Too many requests, try again in {} seconds", secs)
                })),
            )
                .into_response();
        }
    }

    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocks_after_limit_with_exponential_backoff() {
        let limiter = RateLimiter::new("test", 2, Duration::from_secs(10));
        let ip: IpAddr = "203.0.113.7".parse().unwrap();

        assert!(limiter.check(ip).is_ok());
        assert!(limiter.check(ip).is_ok());
        let first = limiter.check(ip).unwrap_err();
        assert_eq!(first, Duration::from_secs(10));
        // Still blocked
        assert!(limiter.check(ip).is_err());

        // Simulate the block expiring, then offend again: penalty doubles.
        {
            let mut clients = limiter.clients.lock().unwrap();
            let c = clients.get_mut(&ip).unwrap();
            c.blocked_until = Some(Instant::now());
            c.window_start = Instant::now();
        }
        assert!(limiter.check(ip).is_ok());
        assert!(limiter.check(ip).is_ok());
        assert_eq!(limiter.check(ip).unwrap_err(), Duration::from_secs(20));

        // Other IPs unaffected
        assert!(limiter.check("198.51.100.1".parse().unwrap()).is_ok());
    }

    #[test]
    fn x_real_ip_trusted_only_from_proxy() {
        let mut h = HeaderMap::new();
        h.insert("x-real-ip", "203.0.113.9".parse().unwrap());
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let remote: SocketAddr = "198.51.100.2:5000".parse().unwrap();
        assert_eq!(client_ip(&h, Some(local)), Some("203.0.113.9".parse().unwrap()));
        assert_eq!(client_ip(&h, Some(remote)), Some("198.51.100.2".parse().unwrap()));
    }
}
