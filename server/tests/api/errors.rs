// tests/api/errors.rs

use crate::helpers::{
    TEST_PASSWORD, TestContentSource, spawn_app, spawn_app_with_auth, spawn_app_with_content,
};
use std::sync::Arc;

/// Common assertions for the themed admin error page.
fn assert_themed_error(body: &str, status: u16, context: &str) {
    assert!(
        body.contains(&format!("<h3>{status}</h3>")),
        "{context}: the status code must be the page headline"
    );
    assert!(
        body.contains("class=\"error-page\""),
        "{context}: must use the shared error-page layout"
    );
    assert!(
        body.contains("<footer") && body.contains("Back to site"),
        "{context}: must carry the site chrome (footer with back link)"
    );
    assert!(
        body.contains("theme-toggle"),
        "{context}: must carry the theme toggle so dark/light follows the site"
    );
    assert!(
        body.contains("data-theme"),
        "{context}: the theme bootstrap script must be present"
    );
    assert!(
        !body.contains("<h1>Internal Server Error</h1>"),
        "{context}: must not be the framework's bare default page"
    );
}

#[tokio::test]
async fn a_content_source_failure_renders_the_themed_500_page() {
    let app = spawn_app_with_content(Arc::new(TestContentSource {
        posts: vec![],
        fail: true,
    }))
    .await;
    app.login(TEST_PASSWORD).await;

    let response = app.get("/admin").await;

    assert_eq!(
        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        response.status()
    );
    let body = response.text().await.unwrap();
    assert_themed_error(&body, 500, "GET /admin");

    // Content-specific guidance: this is a GitHub failure, so say so and
    // offer a retry.
    assert!(
        body.contains("Posts unavailable"),
        "the page should name what went wrong"
    );
    assert!(
        body.contains("could not be loaded from GitHub"),
        "the page should explain the cause in plain words"
    );
    assert!(
        body.contains("Try again") && body.contains("href=\"/admin\""),
        "the page should offer a retry action"
    );
}

#[tokio::test]
async fn the_posts_fragment_failure_also_renders_themed() {
    let app = spawn_app_with_content(Arc::new(TestContentSource {
        posts: vec![],
        fail: true,
    }))
    .await;
    app.login(TEST_PASSWORD).await;

    let response = app.get("/admin/fragments/posts").await;

    assert_eq!(
        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        response.status()
    );
    let body = response.text().await.unwrap();
    assert_themed_error(&body, 500, "GET /admin/fragments/posts");
}

#[tokio::test]
async fn an_unknown_admin_path_renders_a_themed_404() {
    let app = spawn_app_with_auth().await;
    app.login(TEST_PASSWORD).await;

    // Send as a browser would (Accept: text/html) so the handler rewrites it.
    let response = app
        .get_with_accept("/admin/nope", "text/html,application/xhtml+xml")
        .await;

    assert_eq!(reqwest::StatusCode::NOT_FOUND, response.status());
    let body = response.text().await.unwrap();
    assert_themed_error(&body, 404, "GET /admin/nope");
    assert!(
        body.contains("does not exist in the control panel"),
        "404 copy should be control-panel specific"
    );
}

#[tokio::test]
async fn an_unauthenticated_unknown_admin_path_still_redirects_to_login() {
    // The scope's default service resolves *inside* the guard, so the
    // guard runs before the 404 is ever produced: an anonymous visitor is
    // sent to the login page, never shown panel chrome.
    let app = spawn_app().await;

    let response = app
        .get_with_accept("/admin/nope", "text/html,application/xhtml+xml")
        .await;

    assert_eq!(reqwest::StatusCode::FOUND, response.status());
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(location.starts_with("/admin/login"), "got {location}");
}

#[tokio::test]
async fn non_admin_paths_keep_the_public_404() {
    let app = spawn_app().await;

    let response = app
        .get_with_accept("/definitely-not-here", "text/html,application/xhtml+xml")
        .await;

    assert_eq!(reqwest::StatusCode::NOT_FOUND, response.status());
    let body = response.text().await.unwrap();
    // The public 404 is a different template (server index error page) and
    // must NOT have picked up the control-panel wording.
    assert!(
        !body.contains("does not exist in the control panel"),
        "public paths must not be rewritten by the admin error handler"
    );
}

#[tokio::test]
async fn non_html_requests_are_not_rewritten() {
    let app = spawn_app_with_auth().await;
    app.login(TEST_PASSWORD).await;

    // A JSON caller on an unknown admin path gets the raw 404, not HTML.
    let response = app.get_with_accept("/admin/nope", "application/json").await;

    assert_eq!(reqwest::StatusCode::NOT_FOUND, response.status());
    let body = response.text().await.unwrap();
    assert!(
        !body.contains("error-page"),
        "fragment/JSON callers must keep the raw status body"
    );
}
