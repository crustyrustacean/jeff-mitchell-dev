// tests/api/editor.rs
//
// The post editor end to end: the page, a surgical save, the concurrency
// guard, validation, and the files it refuses to touch.

use crate::helpers::{InMemoryContent, TEST_PASSWORD, spawn_app_with_content};
use std::sync::Arc;

/// A realistic post: a field the panel does not own, CRLF endings, and a
/// body — the shape most real posts have.
const POST: &str = "+++\r\ntitle = \"Original Title\"\r\ndate = 2026-10-17\r\ndescription = \"Old description.\"\r\ncategories = [\"Projects\"]\r\ntags = [\"rust\", \"flux-limiter\"]\r\ndraft = true\r\naliases = [\"/2026-10-17-original\"]\r\n+++\r\n\r\nFirst paragraph.\r\n\r\nSecond paragraph.\r\n";

const FILENAME: &str = "2026-10-17-original-title.md";

fn post_entry() -> (&'static str, &'static str) {
    (FILENAME, POST)
}

async fn logged_in() -> (crate::helpers::TestApp, Arc<InMemoryContent>) {
    let content = InMemoryContent::new(&[post_entry()]);
    let app = spawn_app_with_content(content.clone()).await;
    let response = app.login(TEST_PASSWORD).await;
    assert!(response.status().is_redirection());
    (app, content)
}

/// Extracts the `sha` input's value from an editor page.
fn sha_from(html: &str) -> String {
    let marker = "name=\"sha\" value=\"";
    let start = html.find(marker).expect("sha input") + marker.len();
    html[start..]
        .find('"')
        .map(|end| html[start..start + end].to_owned())
        .expect("sha value")
}

fn form<'a>(pairs: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    pairs.to_vec()
}

#[tokio::test]
async fn the_editor_opens_pre_filled_with_the_post() {
    let (app, _content) = logged_in().await;
    let html = app
        .api_client
        .get(format!("{}/admin/posts/{FILENAME}/edit", app.address))
        .send()
        .await
        .expect("request failed")
        .text()
        .await
        .unwrap();

    assert!(html.contains("Edit post"), "heading");
    assert!(html.contains("value=\"Original Title\""), "title");
    assert!(html.contains("value=\"2026-10-17\""), "date");
    assert!(html.contains(">Old description.</textarea>"), "description");
    assert!(
        html.contains("value=\"rust, flux-limiter\""),
        "tags, in order"
    );
    assert!(html.contains("checked"), "draft is checked");
    assert!(
        html.contains("First paragraph.\r\n\r\nSecond paragraph."),
        "body, without the frontmatter"
    );
    assert!(
        !html.contains("aliases"),
        "frontmatter is not shown as body"
    );
    assert!(html.contains(&format!("action=\"/admin/posts/{FILENAME}\"")));
    assert!(html.contains("Save commit"));
}

#[tokio::test]
async fn a_save_edits_only_the_changed_lines_and_commits() {
    let (app, content) = logged_in().await;
    let page = app
        .api_client
        .get(format!("{}/admin/posts/{FILENAME}/edit", app.address))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let sha = sha_from(&page);

    let response = app
        .api_client
        .post(format!("{}/admin/posts/{FILENAME}", app.address))
        .form(&form(&[
            ("sha", &sha),
            ("title", "New Title"),
            ("date", "2026-10-17"),
            ("description", "Old description."),
            ("categories", "Projects"),
            ("tags", "rust, flux-limiter"),
            // draft unchecked: absent from the form post
            ("body", "First paragraph.\r\n\r\nSecond paragraph.\r\n"),
        ]))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status().as_u16(), 303, "redirects to the list");
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(location.starts_with("/admin?saved="), "{location}");

    let saved = content.get(FILENAME).unwrap();
    // Exactly two lines changed: title and draft. Everything else is the
    // original bytes, including the unowned `aliases` line.
    let changed: Vec<_> = POST
        .lines()
        .zip(saved.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 2, "{changed:#?}");
    assert!(saved.contains("title = \"New Title\"\r\n"));
    assert!(saved.contains("draft = false\r\n"));
    assert!(
        saved.contains("aliases = [\"/2026-10-17-original\"]\r\n"),
        "aliases survive"
    );
    assert!(
        saved.contains("description = \"Old description.\"\r\n"),
        "untouched"
    );
    assert!(
        saved.contains("tags = [\"rust\", \"flux-limiter\"]\r\n"),
        "order kept"
    );
    // CRLF preserved throughout; body byte-identical.
    assert!(
        saved.ends_with(
            "+++ \r\n\r\nFirst paragraph.\r\n\r\nSecond paragraph.\r\n"
                .trim_start_matches("+++ ")
                .to_string()
                .as_str()
        ) || saved.ends_with("Second paragraph.\r\n")
    );
    assert_eq!(saved.matches("\r\n").count(), POST.matches("\r\n").count());
    assert_eq!(
        content.commit_messages(),
        vec!["Edit post: New Title".to_string()]
    );
}

#[tokio::test]
async fn a_stale_sha_is_a_conflict_and_nothing_is_written() {
    let (app, content) = logged_in().await;
    let page = app
        .api_client
        .get(format!("{}/admin/posts/{FILENAME}/edit", app.address))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let sha = sha_from(&page);

    // Someone commits to the post out-of-band, as a `git push` would.
    {
        let mut files = content.files.lock().unwrap();
        let stored = files.get_mut(FILENAME).unwrap();
        stored.raw = POST.replace("Original Title", "Concurrent Edit");
        stored.sha = crate::helpers::content_sha(&stored.raw);
    }

    let response = app
        .api_client
        .post(format!("{}/admin/posts/{FILENAME}", app.address))
        .form(&form(&[
            ("sha", &sha),
            ("title", "My Edit"),
            ("date", "2026-10-17"),
            ("description", ""),
            ("categories", ""),
            ("tags", ""),
            ("body", "x"),
        ]))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status().as_u16(), 409);
    let html = response.text().await.unwrap();
    assert!(html.contains("changed"), "explains the conflict: {html}");
    assert!(
        html.contains("admin-alert-warning"),
        "a warning, not an error"
    );
    assert!(
        html.contains("value=\"My Edit\""),
        "the user's edits are kept on screen"
    );
    assert!(
        content.commit_messages().is_empty(),
        "nothing was committed"
    );
    assert!(
        content.get(FILENAME).unwrap().contains("Concurrent Edit"),
        "upstream edit intact"
    );
}

#[tokio::test]
async fn an_empty_title_is_refused_before_any_write() {
    let (app, content) = logged_in().await;
    let page = app
        .api_client
        .get(format!("{}/admin/posts/{FILENAME}/edit", app.address))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let sha = sha_from(&page);

    let response = app
        .api_client
        .post(format!("{}/admin/posts/{FILENAME}", app.address))
        .form(&form(&[
            ("sha", &sha),
            ("title", "   "),
            ("date", "2026-10-17"),
            ("description", ""),
            ("categories", ""),
            ("tags", ""),
            ("body", "x"),
        ]))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status().as_u16(), 422);
    let html = response.text().await.unwrap();
    assert!(html.contains("A title is required."), "{html}");
    assert!(content.commit_messages().is_empty());
    assert_eq!(content.get(FILENAME).unwrap(), POST, "file untouched");
}

#[tokio::test]
async fn an_impossible_date_is_refused() {
    let (app, content) = logged_in().await;
    let page = app
        .api_client
        .get(format!("{}/admin/posts/{FILENAME}/edit", app.address))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let sha = sha_from(&page);

    let response = app
        .api_client
        .post(format!("{}/admin/posts/{FILENAME}", app.address))
        .form(&form(&[
            ("sha", &sha),
            ("title", "T"),
            ("date", "2026-02-30"),
            ("description", ""),
            ("categories", ""),
            ("tags", ""),
            ("body", "x"),
        ]))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status().as_u16(), 422);
    assert!(response.text().await.unwrap().contains("real calendar day"));
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn the_index_file_cannot_be_edited() {
    let (app, content) = logged_in().await;
    // `_index.md` is the section file. It must not open in the editor.
    let response = app
        .api_client
        .get(format!("{}/admin/posts/_index.md/edit", app.address))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
    assert!(response.text().await.unwrap().contains("Post not found"));

    let post = app
        .api_client
        .post(format!("{}/admin/posts/_index.md", app.address))
        .form(&form(&[
            ("sha", "x"),
            ("title", "T"),
            ("date", "2026-01-01"),
            ("description", ""),
            ("categories", ""),
            ("tags", ""),
            ("body", "x"),
        ]))
        .send()
        .await
        .unwrap();
    assert_eq!(post.status().as_u16(), 404);
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn an_unknown_post_is_a_themed_404() {
    let (app, _content) = logged_in().await;
    let response = app
        .api_client
        .get(format!(
            "{}/admin/posts/2026-01-01-nothing-here/edit",
            app.address
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
    let html = response.text().await.unwrap();
    assert!(html.contains("Post not found"));
    assert!(html.contains("error-page"), "themed");
}

#[tokio::test]
async fn a_post_without_frontmatter_is_refused_not_rewritten() {
    let content = InMemoryContent::new(&[("2026-05-01-broken.md", "Just words, no frontmatter.")]);
    let app = spawn_app_with_content(content.clone()).await;
    app.login(TEST_PASSWORD).await;
    let response = app
        .api_client
        .get(format!(
            "{}/admin/posts/2026-05-01-broken.md/edit",
            app.address
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 422);
    assert!(response.text().await.unwrap().contains("will not rewrite"));
    // And it is not offered as a link in the table.
    let table = app
        .api_client
        .get(format!("{}/admin/fragments/posts", app.address))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!table.contains("/admin/posts/2026-05-01-broken.md/edit"));
}

#[tokio::test]
async fn the_table_links_titles_to_the_editor() {
    let (app, _content) = logged_in().await;
    let html = app
        .api_client
        .get(format!("{}/admin/fragments/posts", app.address))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains(&format!("href=\"/admin/posts/{FILENAME}/edit\"")));
    assert!(html.contains(">Original Title</a>"));
}

#[tokio::test]
async fn path_traversal_in_the_filename_is_refused() {
    let (app, content) = logged_in().await;
    for bad in [
        "2026-01-01-..%2F..%2Fetc%2Fpasswd.md",
        "2026-01-01-a%5Cb.md",
        "index.md",
        "2026-01-01.md",
    ] {
        let response = app
            .api_client
            .get(format!("{}/admin/posts/{bad}/edit", app.address))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 404, "{bad} must be refused");
    }
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn the_editor_requires_a_session() {
    let content = InMemoryContent::new(&[post_entry()]);
    let app = spawn_app_with_content(content).await;
    let response = app
        .api_client
        .get(format!("{}/admin/posts/{FILENAME}/edit", app.address))
        .send()
        .await
        .unwrap();
    // The guard redirects (302, like every other guarded surface) to
    // login, remembering where the visitor was headed.
    assert_eq!(response.status().as_u16(), 302);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        location.starts_with("/admin/login") && location.contains("next="),
        "redirects to login with `next`: {location}"
    );
    assert!(
        response
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("/admin/login"),
        "redirects to login"
    );
}
