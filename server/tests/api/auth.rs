// tests/api/auth.rs

use crate::helpers::{spawn_app, spawn_app_rate_limited, spawn_app_with_auth};

#[tokio::test]
async fn login_page_renders_for_anonymous_visitors() {
    let app = spawn_app().await;

    let response = app.get("/admin/login").await;

    assert_eq!(reqwest::StatusCode::OK, response.status());
    let body = response.text().await.unwrap();
    assert!(
        body.contains("password"),
        "login form should have a password field"
    );
}

#[tokio::test]
async fn admin_page_redirects_anonymous_visitors_to_login() {
    let app = spawn_app().await;

    let response = app.get("/admin").await;

    assert_eq!(reqwest::StatusCode::FOUND, response.status());
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        location.starts_with("/admin/login"),
        "expected redirect to the login page, got {location}"
    );
}

#[tokio::test]
async fn logout_is_also_gated() {
    let app = spawn_app().await;

    let response = app.post("/admin/logout").await;

    assert_eq!(reqwest::StatusCode::FOUND, response.status());
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!("/admin/login?next=/admin/logout", location);
}

#[tokio::test]
async fn login_with_the_right_password_sets_a_session_and_redirects() {
    let app = spawn_app_with_auth().await;

    let response = app.login(crate::helpers::TEST_PASSWORD).await;

    assert_eq!(reqwest::StatusCode::FOUND, response.status());
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!("/admin", location);
    assert!(
        response
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_some(),
        "login must set a session cookie"
    );

    // The client retained the cookie: the panel is now reachable.
    let panel = app.get("/admin").await;
    assert_eq!(reqwest::StatusCode::OK, panel.status());
    let body = panel.text().await.unwrap();
    assert!(
        body.contains("Control Panel"),
        "expected the admin page body"
    );
}

#[tokio::test]
async fn login_with_the_wrong_password_is_rejected_without_a_cookie() {
    let app = spawn_app_with_auth().await;

    let response = app.login("definitely-not-it").await;

    assert_eq!(reqwest::StatusCode::UNAUTHORIZED, response.status());
    assert!(
        response
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_none(),
        "a failed login must not mint a session cookie"
    );

    // The failure renders the themed login page with an inline alert, not
    // a bare text body: the form stays on screen so the user just retypes.
    let body = response.text().await.unwrap();
    assert!(
        body.contains("Invalid credentials."),
        "the error text must appear in the response"
    );
    assert!(
        body.contains("admin-alert-error"),
        "the error must render inside the themed alert"
    );
    assert!(
        body.contains("class=\"login-form\""),
        "the login form must be re-rendered so the user can retry"
    );
    assert!(
        body.contains("<footer") && body.contains("Back to site"),
        "the response must carry the site chrome, not a bare page"
    );

    // And the panel stays closed.
    let panel = app.get("/admin").await;
    assert_eq!(reqwest::StatusCode::FOUND, panel.status());
}

#[tokio::test]
async fn tampered_session_cookie_does_not_open_the_panel() {
    let app = spawn_app_with_auth().await;

    app.login(crate::helpers::TEST_PASSWORD).await;
    // Replace the valid cookie with one signed by a different key.
    app.api_client
        .get(format!("{}/admin", app.address))
        .header(reqwest::header::COOKIE, "jmd_admin_session=forged nonsense")
        .send()
        .await
        .expect("Forged-cookie request failed.");

    let panel = app
        .api_client
        .get(format!("{}/admin", app.address))
        .header(reqwest::header::COOKIE, "jmd_admin_session=forged nonsense")
        .send()
        .await
        .expect("Panel request failed.");

    assert_eq!(
        reqwest::StatusCode::FOUND,
        panel.status(),
        "a forged cookie must land on the login redirect"
    );
}

#[tokio::test]
async fn login_rate_limit_returns_429_with_retry_after() {
    let app = spawn_app_rate_limited().await;

    // The limiter allows exactly one attempt (burst 0, near-zero rate);
    // the second immediate attempt is denied whatever argon2's speed.
    let first = app.login("wrong-password").await;
    assert_eq!(reqwest::StatusCode::UNAUTHORIZED, first.status());

    let second = app.login("wrong-password").await;
    assert_eq!(
        reqwest::StatusCode::TOO_MANY_REQUESTS,
        second.status(),
        "the attempt past the configured rate must be denied"
    );
    let retry_after = second
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let seconds: u64 = retry_after.parse().unwrap_or(0);
    assert!(
        seconds >= 1,
        "Retry-After should be a positive integer, got {retry_after:?}"
    );

    // Throttling renders the themed login page with a warning alert that
    // tells the user how long to wait — never a bare 429.
    let body = second.text().await.unwrap();
    assert!(
        body.contains("Too many login attempts"),
        "the throttle message must explain what happened"
    );
    assert!(
        body.contains(&format!("Try again in {seconds} seconds")),
        "the alert should carry the Retry-After value ({seconds})"
    );
    assert!(
        body.contains("admin-alert-warning"),
        "throttling is a warning, not an error — distinct styling"
    );
    assert!(
        body.contains("class=\"login-form\""),
        "the login form must still be present"
    );
}
