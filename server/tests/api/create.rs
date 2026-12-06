// tests/api/create.rs
//
// Creating a post from the control panel: the blank editor, the file it
// produces, and everything it refuses to do.

use crate::helpers::{InMemoryContent, TEST_PASSWORD, spawn_app_with_content};

/// A realistic existing post, so name clashes have something to clash with.
const EXISTING: &str = "+++\r\ntitle = \"Original Title\"\r\ndate = 2026-10-17\r\ndraft = true\r\naliases = [\"/2026-10-17-original\"]\r\n+++\r\n\r\nBody.\r\n";

const EXISTING_FILENAME: &str = "2026-10-17-original-title.md";

/// Today as `YYYY-MM-DD` in UTC.
fn today() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()[..10]
        .to_owned()
}

async fn logged_in() -> (crate::helpers::TestApp, std::sync::Arc<InMemoryContent>) {
    let content = InMemoryContent::new(&[(EXISTING_FILENAME, EXISTING)]);
    let app = spawn_app_with_content(content.clone()).await;
    let response = app.login(TEST_PASSWORD).await;
    assert!(response.status().is_redirection());
    (app, content)
}

async fn create(app: &crate::helpers::TestApp, pairs: &[(&str, &str)]) -> reqwest::Response {
    app.api_client
        .post(format!("{}/admin/posts", app.address))
        .form(pairs)
        .send()
        .await
        .expect("request failed")
}

#[tokio::test]
async fn the_new_post_page_is_a_blank_editor() {
    let (app, _content) = logged_in().await;
    let response = app.get("/admin/posts/new").await;
    assert_eq!(response.status().as_u16(), 200);
    let html = response.text().await.unwrap();

    assert!(html.contains("New post"), "heading");
    assert!(
        html.contains("action=\"/admin/posts\""),
        "posts to the collection"
    );
    // The filename is derived from title and date, so it is not asked for.
    assert!(!html.contains("name=\"filename\""), "no filename field");
    // A new post is a draft until deliberately published, and today's date
    // is the sensible default.
    assert!(html.contains("checked"), "draft is checked by default");
    let today = today();
    assert!(
        html.contains(&format!("value=\"{today}\"")),
        "date defaults to today"
    );
    // There is nothing to carry, and nothing to lose.
    assert!(!html.contains("name=\"sha\""), "no sha on a create form");
    assert!(!html.contains("Delete"), "nothing to delete yet");
}

#[tokio::test]
async fn a_new_post_is_created_as_a_draft_named_from_its_title_and_date() {
    let (app, content) = logged_in().await;
    let response = create(
        &app,
        &[
            ("title", "Hello, Wide World"),
            ("date", "2026-12-25"),
            ("description", "A description."),
            ("categories", "Rust, Web"),
            ("tags", "rust, actix"),
            ("draft", "true"),
            ("body", "First paragraph.\r\n\r\nSecond.\r\n"),
        ],
    )
    .await;

    assert_eq!(response.status().as_u16(), 303, "redirects to the editor");
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let expected = "2026-12-25-hello-wide-world.md";
    assert_eq!(
        location,
        format!("/admin/posts/{expected}/edit?created=1"),
        "lands on the new post's editor"
    );

    let raw = content.get(expected).expect("the post was created");
    assert_eq!(
        raw,
        "+++\n\
         title = \"Hello, Wide World\"\n\
         date = 2026-12-25\n\
         description = \"A description.\"\n\
         categories = [\"Rust\", \"Web\"]\n\
         tags = [\"rust\", \"actix\"]\n\
         draft = true\n\
         +++\n\
         \n\
         First paragraph.\n\
         \n\
         Second.\n",
        "a taxus-shaped file, LF, body normalised"
    );
    assert_eq!(
        content.commit_messages(),
        vec!["New post: Hello, Wide World".to_owned()]
    );
}

#[tokio::test]
async fn a_new_post_can_be_created_published() {
    // Draft unchecked: absent from the form post. The post is created
    // published, which `ci-cd.yml` will deploy. This test exists to make
    // that consequence explicit rather than accidental.
    let (app, content) = logged_in().await;
    let response = create(
        &app,
        &[
            ("title", "Live Now"),
            ("date", "2026-12-25"),
            ("body", "Hello.\n"),
        ],
    )
    .await;
    assert_eq!(response.status().as_u16(), 303);

    let raw = content.get("2026-12-25-live-now.md").unwrap();
    assert!(
        !raw.contains("draft"),
        "no draft line when not a draft: {raw}"
    );
}

#[tokio::test]
async fn creating_over_an_existing_filename_is_refused_and_nothing_is_written() {
    let (app, content) = logged_in().await;
    // Same date, and a title that slugifies to the existing post's.
    let response = create(
        &app,
        &[
            ("title", "Original Title!"),
            ("date", "2026-10-17"),
            ("draft", "true"),
            ("body", "This must not replace the real post.\n"),
        ],
    )
    .await;

    assert_eq!(response.status().as_u16(), 409, "a conflict, not a 500");
    let html = response.text().await.unwrap();
    assert!(html.contains("already exists"), "explains the clash");
    assert!(
        html.contains("This must not replace the real post."),
        "the user's text is kept on screen"
    );
    // The original is untouched, byte for byte, and nothing was committed.
    assert_eq!(content.get(EXISTING_FILENAME).unwrap(), EXISTING);
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn a_new_post_needs_a_title_before_anything_is_written() {
    let (app, content) = logged_in().await;
    let response = create(
        &app,
        &[
            ("title", "   "),
            ("date", "2026-12-25"),
            ("draft", "true"),
            ("body", "Orphaned words.\n"),
        ],
    )
    .await;

    assert_eq!(response.status().as_u16(), 422);
    let html = response.text().await.unwrap();
    assert!(html.contains("A title is required."));
    assert!(html.contains("Orphaned words."), "the body is kept");
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn a_title_that_slugifies_to_nothing_is_refused() {
    // `!!!` has no letters or digits, so there is no filename to make.
    let (app, content) = logged_in().await;
    let response = create(
        &app,
        &[("title", "!!!"), ("date", "2026-12-25"), ("draft", "true")],
    )
    .await;

    assert_eq!(response.status().as_u16(), 422);
    let html = response.text().await.unwrap();
    assert!(
        html.contains("letter or number"),
        "explains what a title needs"
    );
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn a_new_post_with_an_impossible_date_is_refused() {
    let (app, content) = logged_in().await;
    let response = create(
        &app,
        &[
            ("title", "Fine Title"),
            ("date", "2026-02-30"),
            ("draft", "true"),
        ],
    )
    .await;

    assert_eq!(response.status().as_u16(), 422);
    let html = response.text().await.unwrap();
    assert!(html.contains("real calendar day"));
    assert!(content.commit_messages().is_empty());
}

#[tokio::test]
async fn the_new_post_pages_require_a_session() {
    let app = crate::helpers::spawn_app_with_auth().await;
    let get = app.get("/admin/posts/new").await;
    assert_eq!(get.status().as_u16(), 302, "GET is guarded");
    let post = app.post("/admin/posts").await;
    assert_eq!(post.status().as_u16(), 302, "POST is guarded");
}

#[tokio::test]
async fn the_posts_table_offers_a_new_post_link() {
    let (app, _content) = logged_in().await;
    let html = app
        .get("/admin/fragments/posts")
        .await
        .text()
        .await
        .unwrap();
    assert!(
        html.contains("href=\"/admin/posts/new\""),
        "the list links to the new-post page"
    );
}
