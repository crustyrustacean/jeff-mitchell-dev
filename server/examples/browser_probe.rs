//! Stand-up app for `just browser-check`.
//!
//! The real server with the real templates and static bundle, but with the
//! GitHub content source replaced by an in-memory fixture. Nothing here talks
//! to the network, so a browser can exercise the control panel offline:
//! log in, let Datastar fetch the posts fragment, and read the DOM back.
//!
//! The login password is `correct-horse-battery-staple` (the same constant the
//! integration tests use). The fixture posts carry the marker `PROBE TITLE` so
//! the check script can tell rendered rows from the empty state.

// dependencies
use server::configuration::{Settings, get_configuration};
use server::github::{BlogContentSource, PostEntry, PostSummary};
use server::startup::Application;
use server::template::tera::TeraRenderer;
use std::collections::BTreeSet;
use std::future::{Future, ready};
use std::pin::Pin;
use std::sync::Arc;

/// The integration tests' password hash, so `browser-check` needs no secrets.
const TEST_PASSWORD_HASH: &str = "$argon2id$v=19$m=65536,t=3,p=4$rpXwZDz1bcFIEE3Gl0h1NA$p+mWMvnec8W50bHgscgrKv3pavLjdTw28lDX6G18YDY";

struct FixtureSource;

impl BlogContentSource for FixtureSource {
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<PostEntry>>> + Send + '_>> {
        let posts = [
            "2026-12-05-datastar-init.md",
            "2026-11-20-argonaut.md",
            "2026-10-01-draft-post.md",
        ]
        .iter()
        .enumerate()
        .map(|(i, filename)| PostEntry {
            summary: PostSummary {
                filename: (*filename).to_owned(),
                date: Some(filename[..10].to_owned()),
                title: Some(format!("PROBE TITLE {i}")),
                description: None,
                categories: BTreeSet::new(),
                tags: BTreeSet::from(["probe".to_owned()]),
                draft: i == 2,
                error: None,
                size_bytes: 100 * (i as u64 + 1),
            },
            sha: "probe".into(),
            raw_markdown: String::new(),
        })
        .collect();
        Box::pin(ready(Ok(posts)))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut configuration: Settings = get_configuration()?;
    configuration.application.host = "127.0.0.1".into();
    configuration.application.port = std::env::args()
        .nth(1)
        .map(|p| p.parse())
        .transpose()?
        .unwrap_or(8392);
    configuration.auth.password_hash = TEST_PASSWORD_HASH.into();

    let template_renderer: Arc<dyn server::template::TemplateRenderer> = Arc::new(
        TeraRenderer::new(&configuration.application.templates_glob)?,
    );
    let source: Arc<dyn BlogContentSource> = Arc::new(FixtureSource);
    let application = Application::build_with(
        configuration,
        template_renderer,
        actix_web::web::Data::new(source),
    )
    .await?;

    println!("PROBE READY on {}", application.port());
    application.run_until_stopped().await?;
    Ok(())
}
