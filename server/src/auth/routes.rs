// src/auth/routes.rs

use crate::auth::limiter::LoginRateLimiter;
use crate::auth::middleware::{clear_admin_session, set_admin_session};
use crate::auth::session::{Credentials, PasswordVerifier};
use crate::auth::{AuthError, client_ip};
use crate::routes::frontend::errors::render_login_error;
use crate::template::TemplateRenderer;
use actix_web::http::StatusCode;
use actix_web::{HttpRequest, HttpResponse, web, web::Data};
use serde::Serialize;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize)]
struct LoginContext {
    title: &'static str,
    header: &'static str,
    sub_header: &'static str,
}

/// `GET /admin/login` — the login form.
pub async fn get_login_page(
    templates: Data<dyn TemplateRenderer>,
) -> Result<HttpResponse, actix_web::Error> {
    let context = LoginContext {
        title: "Login",
        header: "Control Panel",
        sub_header: "jeff-mitchell.dev",
    };
    let html = templates.render("login.html", &serde_json::to_value(&context)?)?;
    Ok(HttpResponse::Ok().content_type("text/html").body(html))
}

/// `POST /admin/login` — verify credentials, start a session, redirect home.
///
/// Order matters: the rate limiter runs first (denied requests never reach
/// argon2), then a cheap validity check on the form, then the expensive
/// password verification. A wrong password and an unknown blank submission
/// return the same response shape so the endpoint leaks nothing.
pub async fn post_login(
    req: HttpRequest,
    credentials: Credentials,
    limiter: web::Data<LoginRateLimiter>,
    verifier: Data<dyn PasswordVerifier>,
    templates: Data<dyn TemplateRenderer>,
) -> Result<HttpResponse, actix_web::Error> {
    let Some(ip) = client_ip(&req) else {
        return Err(
            AuthError::RateLimit(anyhow::anyhow!("no client IP available to rate limit")).into(),
        );
    };

    let decision = limiter.check(ip)?;
    if !decision.allowed {
        let retry_after = decision.retry_after_seconds.unwrap_or(1.0).ceil() as u64;
        tracing::warn!(%ip, retry_after, "login rate limit exceeded");
        return render_login_error(
            &templates,
            StatusCode::TOO_MANY_REQUESTS,
            format!("Too many login attempts. Try again in {retry_after} seconds."),
            "warning",
            Some(retry_after),
        );
    }

    if !credentials.is_valid() {
        return render_login_error(
            &templates,
            StatusCode::BAD_REQUEST,
            "Enter a password.",
            "error",
            None,
        );
    }

    let verified = web::block(move || verifier.verify(&credentials.password)).await?;
    match verified {
        Ok(true) => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or_default();
            set_admin_session(&req, now);
            tracing::info!(%ip, "admin login succeeded");
            Ok(HttpResponse::Found()
                .insert_header((actix_web::http::header::LOCATION, "/admin"))
                .finish())
        }
        Ok(false) => {
            tracing::warn!(%ip, "admin login failed: wrong password");
            render_login_error(
                &templates,
                StatusCode::UNAUTHORIZED,
                "Invalid credentials.",
                "error",
                None,
            )
        }
        Err(e) => Err(e.into()),
    }
}

/// `POST /admin/logout` — purge the session, back to the site's landing page.
pub async fn post_logout(req: HttpRequest) -> HttpResponse {
    clear_admin_session(&req);
    HttpResponse::Found()
        .insert_header((
            actix_web::http::header::LOCATION,
            "https://jeff-mitchell.dev/",
        ))
        .finish()
}
