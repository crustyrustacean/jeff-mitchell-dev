// src/auth/middleware.rs

use actix_session::SessionExt;
use actix_web::{
    Error, HttpRequest,
    body::MessageBody,
    dev::{Service, ServiceRequest, ServiceResponse, Transform, forward_ready},
    http::Method,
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

/// Runs [`check_origin`] against a request's own headers.
fn origin_refused(req: &ServiceRequest) -> bool {
    let method = req.method().clone();
    let origin = req
        .headers()
        .get(actix_web::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok());
    let host = req
        .headers()
        .get(actix_web::http::header::HOST)
        .and_then(|v| v.to_str().ok());
    let fetch_site = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok());
    check_origin(&method, origin, host, fetch_site) == OriginCheck::Forbidden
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

/// Cross-site request forgery protection for every state-changing request.
///
/// The session cookie is `SameSite=Lax`, which already stops a cross-site
/// form `POST` from carrying it. This is the belt to that braces: a browser
/// always sends `Origin` on a cross-site `POST`, so a `POST` whose `Origin`
/// names another host is a forgery attempt and is refused with 403.
///
/// Rules for `POST`, `PUT`, `PATCH` and `DELETE`:
/// - `Origin` absent: allowed. Browsers always send it on a cross-site
///   request, so its absence means a non-browser client, which carries no
///   cookie a victim's browser would attach.
/// - `Origin` host == `Host`: allowed (same-origin).
/// - `Sec-Fetch-Site` present and neither `same-origin` nor `none`: refused,
///   even if `Origin` looked right.
/// - otherwise: refused with 403.
///
/// Hosts are compared rather than full origins so the check is correct
/// behind Fly's TLS-terminating proxy, where the app sees `http://` but the
/// browser's `Origin` says `https://`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OriginCheck {
    Allowed,
    Forbidden,
}

pub(crate) fn check_origin(
    method: &Method,
    origin: Option<&str>,
    host: Option<&str>,
    fetch_site: Option<&str>,
) -> OriginCheck {
    if method == Method::GET || method == Method::HEAD || method == Method::OPTIONS {
        return OriginCheck::Allowed;
    }
    if fetch_site.is_some_and(|site| site != "same-origin" && site != "none") {
        return OriginCheck::Forbidden;
    }
    let Some(origin) = origin else {
        return OriginCheck::Allowed;
    };
    let origin_host = origin_host(origin);
    match (origin_host, host) {
        (Some(o), Some(h)) if o.eq_ignore_ascii_case(h) => OriginCheck::Allowed,
        _ => OriginCheck::Forbidden,
    }
}

/// Extracts `host[:port]` from an `Origin` header value, or `None` if the
/// value is not a well-formed origin. Anything unparseable is treated as a
/// mismatch by the caller.
fn origin_host(origin: &str) -> Option<&str> {
    let (scheme, rest) = origin.split_once("://")?;
    let _ = scheme;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    // Strip userinfo if present: `https://user@evil.example` must not read as
    // `evil.example` being the same host as a request for `evil.example`.
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some(authority)
}

/// A 403 that a browser-navigation request sees as a themed error page.
fn csrf_forbidden() -> actix_web::HttpResponse {
    actix_web::HttpResponse::Forbidden()
        .insert_header((
            actix_web::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        ))
        .body("Forbidden: cross-site request refused.")
}

/// Middleware form of [`check_origin`]: refuses cross-site state-changing
/// requests with 403 before they reach a handler. Wrap the `/admin` scope
/// with it so the login route is covered as well as the guarded panel.
pub struct RequireSameOrigin;

impl<S, B> Transform<S, ServiceRequest> for RequireSameOrigin
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    B: MessageBody + 'static,
{
    type Response = ServiceResponse<actix_web::body::EitherBody<B>>;
    type Error = Error;
    type Transform = RequireSameOriginMiddleware<S>;
    type InitError = ();
    type Future = Ready<Result<Self::Transform, Self::InitError>>;

    fn new_transform(&self, service: S) -> Self::Future {
        ready(Ok(RequireSameOriginMiddleware {
            service: Arc::new(service),
        }))
    }
}

pub struct RequireSameOriginMiddleware<S> {
    service: Arc<S>,
}

impl<S, B> Service<ServiceRequest> for RequireSameOriginMiddleware<S>
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    B: MessageBody + 'static,
{
    type Response = ServiceResponse<actix_web::body::EitherBody<B>>;
    type Error = Error;
    type Future = std::pin::Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>>>>;

    forward_ready!(service);

    fn call(&self, req: ServiceRequest) -> Self::Future {
        if origin_refused(&req) {
            let (http_req, _payload) = req.into_parts();
            let response = csrf_forbidden().map_into_right_body();
            return Box::pin(ready(Ok(ServiceResponse::new(http_req, response))));
        }
        let service = Arc::clone(&self.service);
        Box::pin(async move {
            let res = service.call(req).await?;
            Ok(res.map_into_left_body())
        })
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const POST: Method = Method::POST;

    fn check(
        method: &Method,
        origin: Option<&str>,
        host: Option<&str>,
        fetch_site: Option<&str>,
    ) -> OriginCheck {
        super::check_origin(method, origin, host, fetch_site)
    }

    #[test]
    fn safe_methods_are_never_checked() {
        assert_eq!(
            check(
                &Method::GET,
                Some("https://evil.example"),
                Some("api.example"),
                Some("cross-site")
            ),
            OriginCheck::Allowed
        );
        assert_eq!(
            check(
                &Method::HEAD,
                Some("https://evil.example"),
                Some("api.example"),
                None
            ),
            OriginCheck::Allowed
        );
        assert_eq!(
            check(&Method::OPTIONS, None, Some("api.example"), None),
            OriginCheck::Allowed
        );
    }

    #[test]
    fn same_origin_post_is_allowed() {
        assert_eq!(
            check(
                &POST,
                Some("https://api.example"),
                Some("api.example"),
                Some("same-origin")
            ),
            OriginCheck::Allowed
        );
    }

    #[test]
    fn same_origin_post_is_allowed_regardless_of_scheme_and_case() {
        // Behind fly the app sees http while the browser's Origin says https.
        assert_eq!(
            check(
                &POST,
                Some("https://api.example"),
                Some("api.example"),
                None
            ),
            OriginCheck::Allowed
        );
        assert_eq!(
            check(
                &POST,
                Some("HTTPS://API.EXAMPLE"),
                Some("api.example"),
                None
            ),
            OriginCheck::Allowed
        );
    }

    #[test]
    fn same_origin_keeps_port() {
        assert_eq!(
            check(
                &POST,
                Some("http://127.0.0.1:8000"),
                Some("127.0.0.1:8000"),
                None
            ),
            OriginCheck::Allowed
        );
        assert_eq!(
            check(
                &POST,
                Some("http://127.0.0.1:8001"),
                Some("127.0.0.1:8000"),
                None
            ),
            OriginCheck::Forbidden
        );
    }

    #[test]
    fn cross_site_post_is_refused() {
        assert_eq!(
            check(
                &POST,
                Some("https://evil.example"),
                Some("api.example"),
                None
            ),
            OriginCheck::Forbidden
        );
        assert_eq!(
            check(
                &POST,
                Some("https://api.example.evil.example"),
                Some("api.example"),
                None
            ),
            OriginCheck::Forbidden
        );
        assert_eq!(
            check(&POST, Some("https://evil.example"), None, None),
            OriginCheck::Forbidden
        );
    }

    #[test]
    fn sec_fetch_site_cross_site_is_refused_even_if_origin_matches() {
        assert_eq!(
            check(
                &POST,
                Some("https://api.example"),
                Some("api.example"),
                Some("cross-site")
            ),
            OriginCheck::Forbidden
        );
        assert_eq!(
            check(
                &POST,
                Some("https://api.example"),
                Some("api.example"),
                Some("same-site")
            ),
            OriginCheck::Forbidden
        );
        assert_eq!(
            check(&POST, None, Some("api.example"), Some("cross-site")),
            OriginCheck::Forbidden
        );
    }

    #[test]
    fn post_without_origin_is_allowed_for_non_browser_clients() {
        assert_eq!(
            check(&POST, None, Some("api.example"), None),
            OriginCheck::Allowed
        );
        assert_eq!(check(&POST, None, None, None), OriginCheck::Allowed);
    }

    #[test]
    fn malformed_origin_is_refused() {
        assert_eq!(
            check(&POST, Some("null"), Some("api.example"), None),
            OriginCheck::Forbidden
        );
        assert_eq!(
            check(&POST, Some(""), Some("api.example"), None),
            OriginCheck::Forbidden
        );
        assert_eq!(
            check(&POST, Some("https://"), Some("api.example"), None),
            OriginCheck::Forbidden
        );
    }

    #[test]
    fn userinfo_trick_does_not_impersonate_the_host() {
        // `https://api.example@evil.example` is evil.example, not api.example.
        assert_eq!(
            check(
                &POST,
                Some("https://api.example@evil.example"),
                Some("api.example"),
                None
            ),
            OriginCheck::Forbidden
        );
    }

    #[test]
    fn every_unsafe_method_is_checked() {
        for m in [Method::PUT, Method::PATCH, Method::DELETE] {
            assert_eq!(
                check(&m, Some("https://evil.example"), Some("api.example"), None),
                OriginCheck::Forbidden
            );
            assert_eq!(
                check(&m, Some("https://api.example"), Some("api.example"), None),
                OriginCheck::Allowed
            );
        }
    }

    #[test]
    fn origin_host_parses_authority_only() {
        assert_eq!(
            origin_host("https://api.example/path?x#y"),
            Some("api.example")
        );
        assert_eq!(
            origin_host("https://api.example:8443"),
            Some("api.example:8443")
        );
        assert_eq!(origin_host("not a url"), None);
    }
}
