// src/auth/limiter.rs

use crate::auth::error::AuthError;
use actix_web::HttpRequest;
use flux_limiter::{FluxLimiter, FluxLimiterConfig, MonotonicClock};
use std::net::IpAddr;

/// Identifies the client behind fly's edge proxy. Fly terminates the TCP
/// connection, so `peer_addr` is a fly load balancer for every visitor;
/// the real client IP arrives (edge-set, not client-spoofable) in the
/// `Fly-Client-IP` header. Outside fly, `peer_addr` is the client and is used.
pub fn client_ip(req: &HttpRequest) -> Option<IpAddr> {
    if let Some(ip) = req
        .headers()
        .get("Fly-Client-IP")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
    {
        return Some(ip);
    }
    req.peer_addr().map(|addr| addr.ip())
}

/// GCRA rate limiting for `POST /admin/login`, keyed by client IP. The
/// limiter runs before password verification, so denied requests never
/// reach the (deliberately expensive) argon2 verifier.
pub struct LoginRateLimiter {
    limiter: FluxLimiter<IpAddr, MonotonicClock>,
}

impl LoginRateLimiter {
    /// `rate` is the sustained allowed rate in events per second; `burst`
    /// is how many may arrive at once before the bucket is spent.
    pub fn new(rate: f64, burst: f64) -> Result<Self, AuthError> {
        let config = FluxLimiterConfig::new(rate, burst);
        let limiter =
            FluxLimiter::<IpAddr, MonotonicClock>::with_config(config, MonotonicClock::new())
                .map_err(|e| {
                    AuthError::RateLimit(anyhow::anyhow!("failed to build limiter: {e}"))
                })?;
        Ok(Self { limiter })
    }

    pub fn check(&self, ip: IpAddr) -> Result<LoginDecision, AuthError> {
        let decision = self
            .limiter
            .check_request(ip)
            .map_err(|e| AuthError::RateLimit(anyhow::anyhow!("limiter check failed: {e}")))?;
        Ok(LoginDecision {
            allowed: decision.allowed,
            retry_after_seconds: decision.retry_after_seconds,
        })
    }

    /// Drops state for clients idle longer than the retention duration,
    /// so abandoned IPs do not accumulate forever.
    pub fn cleanup_idle(&self, retention_secs: u64) {
        let _ = self
            .limiter
            .cleanup_stale_clients(retention_secs.saturating_mul(1_000_000_000));
    }
}

pub struct LoginDecision {
    pub allowed: bool,
    pub retry_after_seconds: Option<f64>,
}
