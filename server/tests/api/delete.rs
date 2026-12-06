// tests/api/delete.rs
//
// Deleting a post: the confirm page, the act, the concurrency guard, and
// the files it refuses to touch. Deletion is the one irreversible thing
// the panel does, so every path here is deliberate.

use crate::helpers::{InMemoryContent, TEST_PASSWORD, spawn_app_with_content};
use std::sync::Arc;

const POST: &str = "+++\r\ntitle = \"Doomed\"\r\ndate = 2026-10-17\r\ndraft = true\r\naliases = [\"/2026-10-17-doomed\"]\r\n+++\r\n\r\nSoon gone.\r\n";
const FILENAME: &str = "2026-10-17-doomed.md";

async fn logged_in() -> (crate::helpers::TestApp, Arc<InMemoryContent>) {
    let content = InMemoryContent::new(&[(FILENAME, POST)]);
    let app = spawn_app_with_content(content.clone()).await;
    let response = app.login(TEST_PASSWORD).await;
    assert!(response.status().is_redirection());
    (app, content)
}

/// The SHA the confirm page carries.
async fn confirm_sha(app: &crate::helpers::TestApp) -> String {
    let html = app
        .get(&format!("/admin/posts/{FILENAME}/delete"))
        .await
        .text()
        .await
        .unwrap();
    let marker = "name=\"sha\" value=\"";
    let start = html.find(marker).expect("sha input") + marker.len();
    html[start..]
        .find('"')
        .map(|end| html[start..start + end].to_owned())
        .expect("sha value")
}

async fn delete(app: &crate::helpers::TestApp, filename: &str, sha: &str) -> reqwest::Response {
    app.api_client
        .post(format!("{}/admin/posts/{filename}/delete", app.address))
        .form(&[("sha", sha)])
        .send()
        .await
        .expect("request failed")
}

#[tokio::test]
async fn the_confirm_page_names_the_post_and_asks_before_doing_anything() {
    let (app, content) = logged_in().await;
    let response = app.get(&format!("/admin/posts/{FILENAME}/delete")).await;
    assert_eq!(response.status().as_u16(), 200);
    let html = response.text().await.unwrap();

    assert!(html.contains("Delete post"), "heading");
    assert!(
        html.contains("Doomed"),
        "the title, so it is clear what goes"
    );
    assert!(html.contains(FILENAME), "the filename");
    assert!(html.contains("cannot be undone"), "says it is irreversible");
    assert!(html.contains("git history"), "and where to recover it from");
    // The only way off the page is a deliberate POST; a GET never deletes.
    assert!(html.contains(&format!("action=\"/admin/posts/{FILENAME}/delete\"")));
    assert!(
        html.contains("Permanently delete"),
        "the button is unambiguous"
    );
    assert!(html.contains("Cancel"), "and there is a way back");
    assert_eq!(
        content.get(FILENAME).unwrap(),
        POST,
        "nothing deleted by viewing"
    );
}

#[tokio::test]
async fn a_confirmed_delete_removes_the_file_and_commits() {
    let (app, content) = logged_in().await;
    let sha = confirm_sha(&app).await;
    let response = delete(&app, FILENAME, &sha).await;

    assert_eq!(response.status().as_u16(), 303);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(location, "/admin?deleted=1", "back to the list");

    assert!(content.get(FILENAME).is_none(), "the file is gone");
    assert_eq!(
        content.commit_messages(),
        vec![format!("Delete post {FILENAME}")]
    );
}

#[tokio::test]
async fn a_delete_against_a_stale_sha_is_refused_and_nothing_is_deleted() {
    // The post was edited after the confirm page was drawn: the user was
    // about to delete something other than what they looked at.
    let (app, content) = logged_in().await;
    let response = delete(&app, FILENAME, "0000000000000000000000000000000000000000").await;

    assert_eq!(response.status().as_u16(), 409);
    let html = response.text().await.unwrap();
    assert!(html.contains("changed since"), "explains: {html}");
    assert_eq!(
        content.get(FILENAME).unwrap(),
        POST,
        "still there, untouched"
    );
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn deleting_a_missing_post_is_a_404() {
    let (app, content) = logged_in().await;
    let sha = crate::helpers::content_sha("anything");
    let response = delete(&app, "2026-01-01-nope.md", &sha).await;
    assert_eq!(response.status().as_u16(), 404);
    assert!(content.get(FILENAME).is_some(), "other posts untouched");
}

#[tokio::test]
async fn the_section_file_cannot_be_deleted() {
    let (app, content) = logged_in().await;
    let sha = crate::helpers::content_sha("anything");
    let get = app.get("/admin/posts/_index.md/delete").await;
    assert_eq!(get.status().as_u16(), 404, "no confirm page");
    let post = delete(&app, "_index.md", &sha).await;
    assert_eq!(
        post.status().as_u16(),
        404,
        "refused by name, before any lookup"
    );
    assert_eq!(content.get(FILENAME).unwrap(), POST, "no post touched");
    assert!(content.commit_messages().is_empty(), "no commit");
}

#[tokio::test]
async fn path_traversal_in_the_filename_is_refused() {
    let (app, _content) = logged_in().await;
    let sha = crate::helpers::content_sha("anything");
    let response = delete(&app, "..%2F..%2Fetc%2Fpasswd.md", &sha).await;
    assert_eq!(response.status().as_u16(), 404);
}

#[tokio::test]
async fn a_missing_sha_is_refused() {
    // A hand-crafted POST without the token must not delete anything.
    let (app, content) = logged_in().await;
    let response = app.post(&format!("/admin/posts/{FILENAME}/delete")).await;
    // 415: no form body at all. 400: a body without the token. Either way
    // the request is refused before any destructive call.
    assert!(
        matches!(response.status().as_u16(), 400 | 415),
        "the token is required, not defaulted: {}",
        response.status()
    );
    assert!(content.get(FILENAME).is_some());
}

#[tokio::test]
async fn the_delete_pages_require_a_session() {
    let app = crate::helpers::spawn_app_with_auth().await;
    let get = app.get(&format!("/admin/posts/{FILENAME}/delete")).await;
    assert_eq!(get.status().as_u16(), 302, "GET is guarded");
    let post = app.post(&format!("/admin/posts/{FILENAME}/delete")).await;
    assert_eq!(post.status().as_u16(), 302, "POST is guarded");
}

#[tokio::test]
async fn the_editor_offers_a_delete_link_but_the_table_does_not() {
    // Deleting is reached from the post's own page, after opening it —
    // never from a row in the list, where a mis-tap on a phone would do.
    let (app, _content) = logged_in().await;
    let editor = app
        .get(&format!("/admin/posts/{FILENAME}/edit"))
        .await
        .text()
        .await
        .unwrap();
    assert!(
        editor.contains(&format!("href=\"/admin/posts/{FILENAME}/delete\"")),
        "the editor links to the confirm page"
    );
    let table = app
        .get("/admin/fragments/posts")
        .await
        .text()
        .await
        .unwrap();
    assert!(
        !table.contains("/delete"),
        "the table has no delete control"
    );
}
