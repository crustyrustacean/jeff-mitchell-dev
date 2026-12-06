// tests/api/posts.rs

use crate::helpers::{TEST_PASSWORD, spawn_app, spawn_app_with_content};
use server::github::{BlogContentSource, PostEntry, PostSummary};
use std::future::{Future, ready};
use std::pin::Pin;
use std::sync::Arc;

fn summary(filename: &str, title: &str, draft: bool) -> PostSummary {
    let (date, _slug) = if filename.len() >= 11 {
        (Some(filename[..10].to_owned()), filename[11..].to_owned())
    } else {
        (None, filename.to_owned())
    };
    PostSummary {
        filename: filename.to_owned(),
        date,
        title: Some(title.to_owned()),
        description: Some("A test post.".to_owned()),
        categories: ["Fundamentals".to_owned()].into_iter().collect(),
        tags: ["cargo".to_owned()].into_iter().collect(),
        draft,
        error: None,
        size_bytes: 2048,
    }
}

fn entry(filename: &str, title: &str, draft: bool) -> PostEntry {
    PostEntry {
        summary: summary(filename, title, draft),
        sha: "abc123".to_owned(),
        raw_markdown: "+++\ntitle = \"x\"\n+++\nbody".to_owned(),
    }
}

struct FakeSource {
    posts: Vec<PostEntry>,
    fail: bool,
}

impl BlogContentSource for FakeSource {
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<PostEntry>>> + Send + '_>> {
        if self.fail {
            Box::pin(ready(Err(anyhow::anyhow!("github exploded"))))
        } else {
            Box::pin(ready(Ok(self.posts.clone())))
        }
    }
}

#[tokio::test]
async fn panel_renders_the_posts_table_for_a_logged_in_admin() {
    let source = Arc::new(FakeSource {
        posts: vec![
            entry("2026-04-06-rust-first-program.md", "First Program", false),
            entry("2026-05-01-wip-draft.md", "WIP Draft", true),
        ],
        fail: false,
    });
    let app = spawn_app_with_content(source).await;
    app.login(TEST_PASSWORD).await;

    // The page shell wires the fragment loader; titles arrive via /admin/fragments/posts.
    let page = app.get("/admin").await;
    assert_eq!(reqwest::StatusCode::OK, page.status());
    let shell = page.text().await.unwrap();
    assert!(
        shell.contains("data-init=\"@get('/admin/fragments/posts')\""),
        "panel shell must wire the Datastar fragment loader (data-init + @get)"
    );

    let fragment = app.get("/admin/fragments/posts").await;
    assert_eq!(reqwest::StatusCode::OK, fragment.status());
    let body = fragment.text().await.unwrap();
    assert!(
        body.contains("First Program"),
        "published post title missing"
    );
    assert!(body.contains("WIP Draft"), "draft post title missing");
    assert!(body.contains("badge-draft"), "draft badge missing");
    assert!(body.contains("2.0 KiB"), "size column missing");
}

#[tokio::test]
async fn posts_are_sorted_newest_first() {
    let source = Arc::new(FakeSource {
        posts: vec![
            entry("2026-01-01-oldest.md", "Oldest", false),
            entry("2026-11-30-newest.md", "Newest", false),
            entry("2026-06-15-middle.md", "Middle", false),
        ],
        fail: false,
    });
    let app = spawn_app_with_content(source).await;
    app.login(TEST_PASSWORD).await;

    let body = app
        .get("/admin/fragments/posts")
        .await
        .text()
        .await
        .unwrap();

    let newest = body.find("Newest").expect("newest present");
    let middle = body.find("Middle").expect("middle present");
    let oldest = body.find("Oldest").expect("oldest present");
    assert!(
        newest < middle && middle < oldest,
        "rows must render newest first"
    );
}

#[tokio::test]
async fn an_erroring_post_renders_an_error_row_without_breaking_the_table() {
    let mut bad = entry("2026-07-07-broken.md", "Broken", false);
    bad.summary.error = Some("invalid frontmatter: bad".to_owned());
    let source = Arc::new(FakeSource {
        posts: vec![bad, entry("2026-04-06-fine.md", "Fine", false)],
        fail: false,
    });
    let app = spawn_app_with_content(source).await;
    app.login(TEST_PASSWORD).await;

    let body = app
        .get("/admin/fragments/posts")
        .await
        .text()
        .await
        .unwrap();

    assert!(body.contains("badge-error"), "error badge missing");
    assert!(
        body.contains("Fine"),
        "healthy row missing beside the broken one"
    );
    assert_eq!(
        reqwest::StatusCode::OK,
        app.get("/admin/fragments/posts").await.status()
    );
}

#[tokio::test]
async fn a_source_failure_is_a_500_with_a_message_not_a_panic() {
    let source = Arc::new(FakeSource {
        posts: vec![],
        fail: true,
    });
    let app = spawn_app_with_content(source).await;
    app.login(TEST_PASSWORD).await;

    let response = app.get("/admin").await;

    assert_eq!(
        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        response.status()
    );
}

#[tokio::test]
async fn the_admin_shell_triggers_the_posts_fetch_with_data_init() {
    let app = spawn_app_with_content(Arc::new(FakeSource {
        posts: vec![],
        fail: false,
    }))
    .await;
    app.login(TEST_PASSWORD).await;

    let response = app.get("/admin").await;
    assert_eq!(reqwest::StatusCode::OK, response.status());
    let body = response.text().await.unwrap();

    // The vendored bundle is Datastar v1.0.5, whose `init` plugin runs the
    // expression as soon as the element is processed. This matches the
    // reference integration in crusty-metallian-net.
    assert!(
        body.contains(r#"data-init="@get('/admin/fragments/posts')""#),
        "the shell must trigger the fragment fetch via data-init"
    );
    assert!(
        !body.contains("data-on:load") && !body.contains("data-on-load"),
        "neither on-load spelling runs the fetch on the stable Datastar line:          data-on:load attaches a DOM `load` listener a div never fires, and          data-on-load only exists in the 1.0.0-beta bundle"
    );
}

#[tokio::test]
async fn the_posts_fragment_endpoint_serves_the_table() {
    let source = Arc::new(FakeSource {
        posts: vec![entry(
            "2026-04-06-rust-first-program.md",
            "First Program",
            false,
        )],
        fail: false,
    });
    let app = spawn_app_with_content(source).await;
    app.login(TEST_PASSWORD).await;

    let response = app.get("/admin/fragments/posts").await;

    assert_eq!(reqwest::StatusCode::OK, response.status());

    // Datastar's @get consumes an SSE stream of patch-elements events, not
    // a bare HTML body. Assert the protocol shape, not just the content.
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        content_type.starts_with("text/event-stream"),
        "expected an SSE stream, got {content_type:?}"
    );
    let body = response.text().await.unwrap();
    assert!(
        body.contains("event: datastar-patch-elements"),
        "must emit a patch-elements event"
    );
    assert!(
        body.contains("selector #posts-table"),
        "the patch must target the posts-table element"
    );
    assert!(
        body.contains("mode inner"),
        "the patch must replace the element's inner content"
    );
    assert!(
        body.contains("<table"),
        "the patch payload should be the rendered table"
    );
    assert!(body.contains("First Program"));
}

#[tokio::test]
async fn the_posts_fragment_is_gated_behind_auth() {
    let app = spawn_app().await;

    let response = app.get("/admin/fragments/posts").await;

    assert_eq!(reqwest::StatusCode::FOUND, response.status());
}
