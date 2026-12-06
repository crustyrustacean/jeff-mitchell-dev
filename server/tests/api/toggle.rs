// tests/api/toggle.rs
//
// The one-click draft toggle on the posts table: flipping both ways, the
// concurrency guard, and the files it refuses to touch.

use crate::helpers::{InMemoryContent, TEST_PASSWORD, spawn_app_with_content};
use std::sync::Arc;

const DRAFT: &str = "+++\r\ntitle = \"A Draft\"\r\ndate = 2026-10-17\r\ntags = [\"rust\"]\r\ndraft = true\r\naliases = [\"/2026-10-17-a-draft\"]\r\n+++\r\n\r\nBody.\r\n";
const PUBLISHED: &str = "+++\ntitle = \"Live One\"\ndate = 2026-11-01\ntags = [\"rust\"]\naliases = [\"/2026-11-01-live-one\"]\n+++\n\nBody.\n";

async fn logged_in() -> (crate::helpers::TestApp, Arc<InMemoryContent>) {
    let content = InMemoryContent::new(&[
        ("2026-10-17-a-draft.md", DRAFT),
        ("2026-11-01-live-one.md", PUBLISHED),
    ]);
    let app = spawn_app_with_content(content.clone()).await;
    let response = app.login(TEST_PASSWORD).await;
    assert!(response.status().is_redirection());
    (app, content)
}

/// Reads the SHA the table carries for `filename`'s toggle button.
async fn row_sha(app: &crate::helpers::TestApp, filename: &str) -> String {
    let html = app
        .get("/admin/fragments/posts")
        .await
        .text()
        .await
        .unwrap();
    let marker = format!("action=\"/admin/posts/{filename}/draft\"");
    let start = html
        .find(&marker)
        .unwrap_or_else(|| panic!("no toggle form for {filename} in:\n{html}"));
    let window = &html[start..];
    let sha_marker = "name=\"sha\" value=\"";
    let s = window.find(sha_marker).expect("sha input") + sha_marker.len();
    window[s..s + 40].to_owned()
}

async fn toggle(app: &crate::helpers::TestApp, filename: &str, sha: &str) -> reqwest::Response {
    app.api_client
        .post(format!("{}/admin/posts/{filename}/draft", app.address))
        .form(&[("sha", sha)])
        .send()
        .await
        .expect("request failed")
}

#[tokio::test]
async fn every_editable_row_has_a_toggle_form_carrying_its_sha() {
    let (app, _content) = logged_in().await;
    let sha = row_sha(&app, "2026-10-17-a-draft.md").await;
    assert_eq!(sha.len(), 40, "a blob SHA, not a placeholder");
}

#[tokio::test]
async fn a_draft_row_offers_publish_and_a_published_row_offers_unpublish() {
    let (app, _content) = logged_in().await;
    let html = app
        .get("/admin/fragments/posts")
        .await
        .text()
        .await
        .unwrap();
    // The stream prefixes every line, so slice by the row's own markers:
    // from the row's edit link to the next row's (or the table's end).
    let row = |filename: &str| -> String {
        let start = html.find(&format!("/posts/{filename}/edit")).unwrap();
        let end = html[start..]
            .find("<tr>")
            .map(|i| start + i)
            .unwrap_or(html.len());
        html[start..end].to_owned()
    };
    let draft_row = row("2026-10-17-a-draft.md");
    assert!(
        draft_row.contains(">Publish<"),
        "drafts can be published: {draft_row}"
    );
    let live_row = row("2026-11-01-live-one.md");
    assert!(
        live_row.contains(">Unpublish<"),
        "published can be drafted: {live_row}"
    );
}

#[tokio::test]
async fn publishing_a_draft_flips_exactly_the_draft_line_and_commits() {
    let (app, content) = logged_in().await;
    let filename = "2026-10-17-a-draft.md";
    let sha = row_sha(&app, filename).await;
    let response = toggle(&app, filename, &sha).await;

    assert_eq!(response.status().as_u16(), 303);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        location.starts_with("/admin?"),
        "back to the list: {location}"
    );

    let saved = content.get(filename).unwrap();
    let changed: Vec<_> = DRAFT
        .lines()
        .zip(saved.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 1, "{changed:#?}");
    assert!(saved.contains("draft = false\r\n"));
    assert!(
        saved.contains("aliases = [\"/2026-10-17-a-draft\"]\r\n"),
        "aliases kept"
    );
    assert!(
        saved.ends_with("+++\r\n\r\nBody.\r\n"),
        "body byte-identical, CRLF kept"
    );
    assert_eq!(
        content.commit_messages(),
        vec!["Publish post: A Draft".to_owned()]
    );
}

#[tokio::test]
async fn unpublishing_a_post_with_no_draft_line_adds_one_and_commits() {
    let (app, content) = logged_in().await;
    let filename = "2026-11-01-live-one.md";
    let sha = row_sha(&app, filename).await;
    let response = toggle(&app, filename, &sha).await;
    assert_eq!(response.status().as_u16(), 303);

    let saved = content.get(filename).unwrap();
    assert!(saved.contains("draft = true\n"), "{saved}");
    assert!(
        saved.contains("aliases = [\"/2026-11-01-live-one\"]\n"),
        "aliases kept"
    );
    assert!(!saved.contains('\r'), "LF file stays LF");
    assert_eq!(
        content.commit_messages(),
        vec!["Unpublish post: Live One".to_owned()]
    );
}

#[tokio::test]
async fn a_toggle_against_a_stale_sha_is_a_conflict_and_nothing_is_written() {
    let (app, content) = logged_in().await;
    let filename = "2026-10-17-a-draft.md";
    let response = toggle(&app, filename, "0000000000000000000000000000000000000000").await;

    assert_eq!(response.status().as_u16(), 409);
    assert_eq!(content.get(filename).unwrap(), DRAFT, "untouched");
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn toggling_a_missing_post_is_a_404() {
    let (app, content) = logged_in().await;
    let sha = crate::helpers::content_sha("anything");
    let response = toggle(&app, "2026-01-01-nope.md", &sha).await;
    assert_eq!(response.status().as_u16(), 404);
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn the_section_file_cannot_be_toggled() {
    let (app, content) = logged_in().await;
    let sha = crate::helpers::content_sha("anything");
    let response = toggle(&app, "_index.md", &sha).await;
    assert_eq!(
        response.status().as_u16(),
        404,
        "refused by name, before any lookup"
    );
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn the_toggle_requires_a_session() {
    let app = crate::helpers::spawn_app_with_auth().await;
    let response = app.post("/admin/posts/2026-10-17-a-draft.md/draft").await;
    assert_eq!(response.status().as_u16(), 302);
}
