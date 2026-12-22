// tests/api/csrf.rs
//
// Every state-changing request under /admin is checked for cross-site
// origin. The refusals below are proven against a VALID admin session, so
// the origin check is the only thing that can be stopping them.

use crate::helpers::{
    InMemoryContent, TEST_PASSWORD, content_sha, cross_site_post, send_cross_site_post, spawn_app,
    spawn_app_with_content,
};
use std::sync::Arc;

const FILENAME: &str = "2026-10-17-a-draft.md";
const EVIL: &str = "https://evil.example";
const DRAFT: &str = "+++\ntitle = \"A Draft\"\ndate = 2026-10-17\ntags = [\"rust\"]\ndraft = true\naliases = [\"/2026-10-17-a-draft\"]\n+++\n\nBody.\n";

/// An app with a seeded draft post and a logged-in admin. Panics if the
/// login did not take, so a later 403 can never be "no session".
async fn signed_in_app() -> (crate::helpers::TestApp, Arc<InMemoryContent>) {
    let content = InMemoryContent::new(&[(FILENAME, DRAFT)]);
    let app = spawn_app_with_content(content.clone()).await;
    let login = app.login(TEST_PASSWORD).await;
    assert!(
        login.status().is_redirection(),
        "login must succeed for these tests, got {}",
        login.status()
    );
    let panel = app.get("/admin").await;
    assert_eq!(
        reqwest::StatusCode::OK,
        panel.status(),
        "the session must be valid before we try to forge a request"
    );
    (app, content)
}

#[tokio::test]
async fn cross_site_post_to_login_is_refused() {
    // No session needed: this is login CSRF, an attacker driving our browser
    // to log in with credentials of their choosing.
    let app = spawn_app().await;

    let response = send_cross_site_post(&app, "/admin/login", EVIL).await;

    assert_eq!(reqwest::StatusCode::FORBIDDEN, response.status());
    assert!(
        response
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_none(),
        "a refused login must not set a session cookie"
    );
}

#[tokio::test]
async fn cross_site_delete_with_a_valid_session_is_refused() {
    let (app, _content) = signed_in_app().await;
    let sha = content_sha(DRAFT);

    let response = app
        .api_client
        .post(format!("{}/admin/posts/{FILENAME}/delete", app.address))
        .header(reqwest::header::ORIGIN, EVIL)
        .header("sec-fetch-site", "cross-site")
        .form(&[("sha", sha.as_str())])
        .send()
        .await
        .expect("Failed to execute request.");

    assert_eq!(reqwest::StatusCode::FORBIDDEN, response.status());
    // And the post must still be there.
    let panel = app.get("/admin/fragments/posts").await;
    let html = panel.text().await.unwrap();
    assert!(html.contains(FILENAME), "a refused delete must not delete");
}

#[tokio::test]
async fn cross_site_toggle_with_a_valid_session_is_refused() {
    let (app, content) = signed_in_app().await;
    let sha = content_sha(DRAFT);

    let response = cross_site_post(&app, &format!("/admin/posts/{FILENAME}/draft"), EVIL)
        .form(&[("sha", sha.as_str())])
        .send()
        .await
        .expect("Failed to execute request.");

    assert_eq!(reqwest::StatusCode::FORBIDDEN, response.status());
    let still_there = content.get(FILENAME).expect("seeded post still present");
    assert!(
        still_there.contains("draft = true"),
        "draft state unchanged"
    );
}

#[tokio::test]
async fn same_site_subdomain_is_refused() {
    // `api.localhost:PORT` is not the request's own host, even though it is
    // the same registrable site.
    let (app, _content) = signed_in_app().await;
    let origin = format!("https://api.{}", app.address.trim_start_matches("http://"));

    let status = send_cross_site_post(&app, "/admin/logout", &origin)
        .await
        .status();

    assert_eq!(reqwest::StatusCode::FORBIDDEN, status);
}

#[tokio::test]
async fn sec_fetch_site_cross_site_is_refused_even_when_origin_matches() {
    let (app, _content) = signed_in_app().await;

    let status = app
        .api_client
        .post(format!("{}/admin/posts/{FILENAME}/delete", app.address))
        .header(reqwest::header::ORIGIN, &app.address)
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .expect("Failed to execute request.")
        .status();

    assert_eq!(reqwest::StatusCode::FORBIDDEN, status);
}

#[tokio::test]
async fn cross_site_post_to_an_unknown_admin_path_is_still_refused() {
    // The check runs at the scope, before routing: even a path that would
    // 404 is refused first.
    let (app, _content) = signed_in_app().await;

    let response = send_cross_site_post(&app, "/admin/does-not-exist", EVIL).await;

    assert_eq!(reqwest::StatusCode::FORBIDDEN, response.status());
}

#[tokio::test]
async fn get_requests_are_not_subject_to_the_origin_check() {
    // CSRF only applies to state-changing methods; a cross-site GET carries
    // no side effects and must still render normally.
    let (app, _content) = signed_in_app().await;

    let response = app
        .api_client
        .get(format!("{}/admin", app.address))
        .header(reqwest::header::ORIGIN, EVIL)
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .expect("Failed to execute request.");

    assert_eq!(reqwest::StatusCode::OK, response.status());
}

#[tokio::test]
async fn a_same_origin_post_still_works_end_to_end() {
    // The control: identical request with the test client's same-origin
    // defaults. The toggle goes through, which proves the check is not
    // simply refusing every POST.
    let (app, content) = signed_in_app().await;
    let sha = content_sha(DRAFT);

    let response = app
        .api_client
        .post(format!("{}/admin/posts/{FILENAME}/draft", app.address))
        .form(&[("sha", sha.as_str())])
        .send()
        .await
        .expect("Failed to execute request.");

    assert_ne!(reqwest::StatusCode::FORBIDDEN, response.status());
    assert!(
        response.status().is_redirection(),
        "got {}",
        response.status()
    );
    assert!(
        !content.get(FILENAME).unwrap().contains("draft = true"),
        "the toggle must have flipped the draft flag"
    );
}
