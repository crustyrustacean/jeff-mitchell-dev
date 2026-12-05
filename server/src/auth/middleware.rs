// src/auth/middleware.rs

use actix_session::SessionExt;
use actix_web::{
    Error, HttpRequest,
    body::MessageBody,
    dev::{Service, ServiceRequest, ServiceResponse, Transform, forward_ready},
};
use serde::{Deserialize, Serialize};
use std::future::{Future, Ready, ready};
use std::sync::Arc;

const SESSION_KEY: &str = "admin_session";

/// Marks an authenticated admin session, stored by actix-session's cookie
/// backend. Presence of this key is the auth check; the cookie-session
/// middleware has already verified the signature and expiry by the time
/// this guard reads it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct AdminSession {
    pub authenticated_at_unix: i64,
}

pub fn set_admin_session(req: &HttpRequest, authenticated_at_unix: i64) {
    req.get_session()
        .insert(
            SESSION_KEY,
            AdminSession {
                authenticated_at_unix,
            },
        )
        .ok();
}

pub fn clear_admin_session(req: &HttpRequest) {
    req.get_session().purge();
}

fn is_authenticated(req: &ServiceRequest) -> bool {
    req.get_session()
        .get::<AdminSession>(SESSION_KEY)
        .ok()
        .flatten()
        .is_some()
}

fn login_redirect(path: &str) -> actix_web::HttpResponse {
    actix_web::HttpResponse::Found()
        .insert_header((
            actix_web::http::header::LOCATION,
            format!("/admin/login?next={}", urlencode(path)),
        ))
        .finish()
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Guard for the authenticated `/admin` scope: requests without an
/// authenticated admin session are redirected to the login page.
pub struct RequireAdmin;

impl<S, B> Transform<S, ServiceRequest> for RequireAdmin
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    B: MessageBody + 'static,
{
    type Response = ServiceResponse<actix_web::body::EitherBody<B>>;
    type Error = Error;
    type Transform = RequireAdminMiddleware<S>;
    type InitError = ();
    type Future = Ready<Result<Self::Transform, Self::InitError>>;

    fn new_transform(&self, service: S) -> Self::Future {
        ready(Ok(RequireAdminMiddleware {
            service: Arc::new(service),
        }))
    }
}

/// Holds the inner service behind an `Arc` so `call` can hand ownership
/// (a cheap `Arc` clone) to the boxed future without requiring `S: Clone`.
pub struct RequireAdminMiddleware<S> {
    service: Arc<S>,
}

impl<S, B> Service<ServiceRequest> for RequireAdminMiddleware<S>
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    B: MessageBody + 'static,
{
    type Response = ServiceResponse<actix_web::body::EitherBody<B>>;
    type Error = Error;
    type Future = std::pin::Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>>>>;

    forward_ready!(service);

    fn call(&self, req: ServiceRequest) -> Self::Future {
        let service = Arc::clone(&self.service);
        if is_authenticated(&req) {
            Box::pin(async move {
                let res = service.call(req).await?;
                Ok(res.map_into_left_body())
            })
        } else {
            let (http_req, _payload) = req.into_parts();
            let path = http_req.path().to_owned();
            let response = login_redirect(&path).map_into_right_body();
            Box::pin(ready(Ok(ServiceResponse::new(http_req, response))))
        }
    }
}
