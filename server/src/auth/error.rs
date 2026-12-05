// src/auth/error.rs

use crate::utils::error_chain_fmt;
use actix_web::{HttpResponse, ResponseError, http::StatusCode};
use thiserror::Error;

/// Auth failures are server-side problems: a wrong password is a normal
/// outcome, not an error, and every remaining case (rate limiter failure,
/// malformed stored hash) is a misconfiguration that must log and 500.
#[derive(Error)]
pub enum AuthError {
    #[error("failed to parse the configured password hash")]
    Phc(#[from] argon2::password_hash::phc::Error),

    #[error("failed to verify the password against the configured hash")]
    Verify(#[from] argon2::password_hash::Error),

    #[error("rate limiter failure")]
    RateLimit(#[source] anyhow::Error),
}

impl std::fmt::Debug for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        error_chain_fmt(self, f)
    }
}

impl ResponseError for AuthError {
    fn status_code(&self) -> StatusCode {
        StatusCode::INTERNAL_SERVER_ERROR
    }

    fn error_response(&self) -> HttpResponse {
        tracing::error!(error = ?self, "auth error");
        HttpResponse::InternalServerError().body("Internal Server Error")
    }
}
