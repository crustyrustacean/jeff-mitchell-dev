// src/routes/frontend/errors.rs

use crate::template::TemplateRenderer;
use actix_web::{HttpResponse, http::StatusCode, web::Data};
use serde::Serialize;

/// Context for `error.html`: the themed error page shared by every admin
/// surface, so a failure never shows the framework's bare default page.
#[derive(Serialize)]
pub struct ErrorContext {
    pub title: &'static str,
    pub status_code: u16,
    pub message: String,
    /// Optional second paragraph with practical guidance (what to do next).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Optional label + href for a primary action button.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_label: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_href: Option<String>,
}

/// Renders the themed admin error page with the given status.
///
/// This is the one place admin errors become HTML. Callers that already
/// hold the templates (route handlers) call it directly; the scope-level
/// default handler in `startup.rs` calls it for anything uncaught.
pub fn render_error(
    templates: &dyn TemplateRenderer,
    status: StatusCode,
    title: &'static str,
    message: impl Into<String>,
) -> Result<HttpResponse, actix_web::Error> {
    let context = ErrorContext {
        title,
        status_code: status.as_u16(),
        message: message.into(),
        detail: None,
        action_label: None,
        action_href: None,
    };
    let html = templates.render("error.html", &serde_json::to_value(&context)?)?;
    Ok(HttpResponse::build(status)
        .content_type("text/html")
        .body(html))
}

/// Renders the themed admin error page with a detail line and an action.
#[allow(clippy::too_many_arguments)]
pub fn render_error_with(
    templates: &dyn TemplateRenderer,
    status: StatusCode,
    title: &'static str,
    message: impl Into<String>,
    detail: Option<String>,
    action_label: Option<&'static str>,
    action_href: Option<String>,
) -> Result<HttpResponse, actix_web::Error> {
    let context = ErrorContext {
        title,
        status_code: status.as_u16(),
        message: message.into(),
        detail,
        action_label,
        action_href,
    };
    let html = templates.render("error.html", &serde_json::to_value(&context)?)?;
    Ok(HttpResponse::build(status)
        .content_type("text/html")
        .body(html))
}

/// Convenience `Data` wrapper for handlers.
pub fn render_error_data(
    templates: &Data<dyn TemplateRenderer>,
    status: StatusCode,
    title: &'static str,
    message: impl Into<String>,
) -> Result<HttpResponse, actix_web::Error> {
    render_error(templates.as_ref(), status, title, message)
}

/// The themed page for "GitHub could not be reached / refused". Shared by
/// every handler that reads blog content so the wording is consistent.
pub fn content_source_error(
    templates: &Data<dyn TemplateRenderer>,
) -> Result<HttpResponse, actix_web::Error> {
    render_error_with(
        templates.as_ref(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "Posts unavailable",
        "The posts could not be loaded from GitHub.",
        Some(
            "This is usually temporary — a rate limit or a hiccup upstream. \
             Wait a moment and try again."
                .to_owned(),
        ),
        Some("Try again"),
        Some("/admin".to_owned()),
    )
}

/// Re-renders the login page with an inline alert, preserving the status
/// code the handler wants (401 wrong password, 429 throttled, 400 blank).
/// Keeping the form on screen means the user just retypes; no back button.
pub fn render_login_error(
    templates: &Data<dyn TemplateRenderer>,
    status: StatusCode,
    error: impl Into<String>,
    level: &'static str,
    retry_after: Option<u64>,
) -> Result<HttpResponse, actix_web::Error> {
    let context = serde_json::json!({
        "title": "Login",
        "header": "Control Panel",
        "sub_header": "jeff-mitchell.dev",
        "error": error.into(),
        "error_level": level,
    });
    let html = templates.render("login.html", &context)?;
    let mut response = HttpResponse::build(status);
    response.content_type("text/html");
    if let Some(secs) = retry_after {
        response.insert_header((actix_web::http::header::RETRY_AFTER, secs.to_string()));
    }
    Ok(response.body(html))
}

/// Status-code-based error handler that gives `/admin` requests the
/// themed admin error page. Registered through actix's `ErrorHandlers`
/// middleware (status-based, synchronous) so it also covers errors actix
/// generates itself — a 404 for an unknown `/admin/...` path, or a bare
/// internal error. Non-admin requests pass through untouched for the
/// public `not_found` handling.
///
/// Only HTML-navigation requests are rewritten: a Datastar fragment fetch
/// or an `Accept: application/json` caller keeps the raw status.
fn theme_admin_errors<B>(
    res: actix_web::dev::ServiceResponse<B>,
) -> actix_web::Result<actix_web::middleware::ErrorHandlerResponse<B>>
where
    B: actix_web::body::MessageBody + 'static,
{
    use actix_web::{dev::ServiceResponse, middleware::ErrorHandlerResponse};

    let (req, resp) = res.into_parts();
    let status = resp.status();
    let is_admin = req.path().starts_with("/admin");
    let wants_html = wants_html(&req);
    let templates = req.app_data::<Data<dyn TemplateRenderer>>().cloned();

    if !is_admin || !wants_html || templates.is_none() {
        // Body unchanged: put it back in the "left" slot.
        return Ok(ErrorHandlerResponse::Response(
            ServiceResponse::new(req, resp).map_into_left_body(),
        ));
    }

    let templates = templates.expect("checked above");
    let (title, message) = match status {
        StatusCode::NOT_FOUND => (
            "Not found",
            "That page does not exist in the control panel.",
        ),
        StatusCode::INTERNAL_SERVER_ERROR => (
            "Something went wrong",
            "The control panel hit an unexpected error.",
        ),
        StatusCode::FORBIDDEN => ("Forbidden", "You do not have access to that."),
        StatusCode::UNAUTHORIZED => ("Unauthorized", "You need to log in to do that."),
        _ => ("Error", "The request could not be completed."),
    };

    match render_error(templates.as_ref(), status, title, message) {
        // Replaced body: box it and put it in the "right" slot.
        Ok(rendered) => Ok(ErrorHandlerResponse::Response(
            ServiceResponse::new(req, rendered)
                .map_into_boxed_body()
                .map_into_right_body(),
        )),
        // Rendering the error page failed: fall back to the original
        // response rather than failing the whole request.
        Err(_) => {
            let (req, resp) = ServiceResponse::new(req, resp).into_parts();
            Ok(ErrorHandlerResponse::Response(
                ServiceResponse::new(req, resp).map_into_left_body(),
            ))
        }
    }
}

/// The `ErrorHandlers` middleware configured with [`theme_admin_errors`]
/// for the statuses the admin surface can produce.
pub fn admin_error_handlers<B>() -> actix_web::middleware::ErrorHandlers<B>
where
    B: actix_web::body::MessageBody + 'static,
{
    actix_web::middleware::ErrorHandlers::new()
        .handler(StatusCode::INTERNAL_SERVER_ERROR, theme_admin_errors)
        .handler(StatusCode::NOT_FOUND, theme_admin_errors)
        .handler(StatusCode::FORBIDDEN, theme_admin_errors)
        .handler(StatusCode::UNAUTHORIZED, theme_admin_errors)
}

/// Themed 404 for unknown `/admin/...` paths. Registered as the guarded
/// scope's default service, so it only runs after `RequireAdmin` has
/// admitted the request — anonymous visitors are redirected first.
pub async fn not_found_admin(
    req: actix_web::HttpRequest,
    templates: Data<dyn TemplateRenderer>,
) -> Result<HttpResponse, actix_web::Error> {
    if !wants_html(&req) {
        // Fragment / JSON callers keep a raw status: they do their own
        // presentation and must not be handed a full page.
        return Ok(HttpResponse::NotFound().body("Not found"));
    }
    render_error(
        templates.as_ref(),
        StatusCode::NOT_FOUND,
        "Not found",
        "That page does not exist in the control panel.",
    )
}

/// Whether a request is an HTML navigation (as opposed to a fragment or
/// API call). A missing `Accept` is treated as HTML: browsers always send
/// one, and reqwest/curl do not.
pub(crate) fn wants_html(req: &actix_web::HttpRequest) -> bool {
    req.headers()
        .get(actix_web::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|accept| accept.contains("text/html"))
}
