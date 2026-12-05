// src/routes/frontend/admin.rs

use crate::template::TemplateRenderer;
use actix_web::{HttpResponse, web::Data};
use serde::Serialize;

#[derive(Serialize)]
struct AdminContext {
    title: &'static str,
    header: &'static str,
    sub_header: &'static str,
}

/// `GET /admin` — the control panel home. Behind the auth guard; the
/// posts table arrives in M2, this is the shell.
pub async fn get_admin_page(
    templates: Data<dyn TemplateRenderer>,
) -> Result<HttpResponse, actix_web::Error> {
    let context = AdminContext {
        title: "Control Panel",
        header: "Control Panel",
        sub_header: "jeff-mitchell.dev",
    };
    let html = templates.render("admin.html", &serde_json::to_value(&context)?)?;
    Ok(HttpResponse::Ok().content_type("text/html").body(html))
}
