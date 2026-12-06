//! Stand-up app for `just browser-check`.
//!
//! The real server with the real templates and static bundle, but with the
//! GitHub content source replaced by a writable in-memory fixture. Nothing
//! here talks to the network, so a browser can exercise the control panel
//! offline: log in, let Datastar fetch the posts fragment, open the editor,
//! save a change, and read the DOM back.
//!
//! The login password is `correct-horse-battery-staple` (the same constant
//! the integration tests use). The fixture posts carry the marker
//! `PROBE TITLE` so the check script can tell rendered rows from the empty
//! state.

// dependencies
use server::configuration::{Settings, get_configuration};
use server::github::{BlogContentSource, PostEntry};
use server::startup::Application;
use server::template::tera::TeraRenderer;
use std::future::{Future, ready};
use std::pin::Pin;
use std::sync::Arc;

/// The integration tests' password hash, so `browser-check` needs no secrets.
const TEST_PASSWORD_HASH: &str = "$argon2id$v=19$m=65536,t=3,p=4$rpXwZDz1bcFIEE3Gl0h1NA$p+mWMvnec8W50bHgscgrKv3pavLjdTw28lDX6G18YDY";

/// A writable fixture: parses real frontmatter, refuses a stale SHA like
/// GitHub's 409, and keeps every file so a saved change reads back.
struct FixtureSource {
    files: std::sync::Mutex<std::collections::BTreeMap<String, StoredFile>>,
}

#[derive(Clone)]
struct StoredFile {
    sha: String,
    raw: String,
}

fn content_sha(raw: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut h);
    format!("{:040x}", h.finish())
}

/// The post the editor check edits. Carries an `aliases` line the panel
/// does not own, so the check can prove a save preserves it.
const EDITED: &str = "2026-12-05-datastar-init.md";

fn stored(name: &str, raw: &str) -> (String, StoredFile) {
    (
        name.to_owned(),
        StoredFile {
            sha: content_sha(raw),
            raw: raw.to_owned(),
        },
    )
}

fn fixture_raw(title: &str, date: &str, draft: bool) -> String {
    let mut s = String::from(
        "+++
",
    );
    s.push_str(&format!(
        "title = \"{title}\"
"
    ));
    s.push_str(&format!(
        "date = {date}
"
    ));
    s.push_str(
        "description = \"A probe post.\"
",
    );
    s.push_str(
        "categories = [\"Probe\"]
",
    );
    s.push_str(
        "tags = [\"probe\"]
",
    );
    s.push_str(&format!(
        "draft = {draft}
"
    ));
    s.push_str(&format!(
        "aliases = [\"/{date}-probe\"]
"
    ));
    s.push_str(
        "+++

",
    );
    s.push_str(&format!(
        "Body of {title}.
"
    ));
    s
}

impl FixtureSource {
    fn new() -> Self {
        let files = std::collections::BTreeMap::from([
            stored(EDITED, &fixture_raw("PROBE TITLE 0", "2026-12-05", false)),
            stored(
                "2026-11-20-argonaut.md",
                &fixture_raw("PROBE TITLE 1", "2026-11-20", false),
            ),
            stored(
                "2026-10-01-draft-post.md",
                &fixture_raw("PROBE TITLE 2", "2026-10-01", true),
            ),
        ]);
        Self {
            files: std::sync::Mutex::new(files),
        }
    }

    /// The current bytes of a file, for the browser check to read back.
    #[allow(dead_code)]
    fn raw(&self, filename: &str) -> Option<String> {
        self.files
            .lock()
            .unwrap()
            .get(filename)
            .map(|f| f.raw.clone())
    }

    fn entries(&self) -> Vec<PostEntry> {
        let files = self.files.lock().unwrap();
        let mut entries: Vec<PostEntry> = files
            .iter()
            .filter(|(name, _)| server::github::edit::is_post_filename(name))
            .map(|(name, stored)| PostEntry {
                summary: server::github::parse_post_summary(
                    name,
                    stored.raw.len() as u64,
                    &stored.raw,
                ),
                sha: stored.sha.clone(),
                raw_markdown: stored.raw.clone(),
            })
            .collect();
        entries.sort_by(|a, b| b.summary.filename.cmp(&a.summary.filename));
        entries
    }
}

impl BlogContentSource for FixtureSource {
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<PostEntry>>> + Send + '_>> {
        Box::pin(ready(Ok(self.entries())))
    }

    fn get_post(
        &self,
        filename: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<PostEntry>> + Send + '_>> {
        let result = self
            .entries()
            .into_iter()
            .find(|e| e.summary.filename == filename)
            .ok_or_else(|| server::github::ContentError::NotFound(filename.to_owned()).into());
        Box::pin(ready(result))
    }

    fn save_post(
        &self,
        request: server::github::SavePostRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send + '_>> {
        let mut files = self.files.lock().unwrap();
        let result = match files.get_mut(&request.filename) {
            None => Err(server::github::ContentError::NotFound(request.filename.clone()).into()),
            Some(stored) if stored.sha != request.sha => {
                Err(server::github::ContentError::Conflict(request.filename.clone()).into())
            }
            Some(stored) => {
                let sha = content_sha(&request.content);
                stored.sha = sha.clone();
                stored.raw = request.content.clone();
                Ok(sha)
            }
        };
        Box::pin(ready(result))
    }

    fn create_post(
        &self,
        request: server::github::CreatePostRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send + '_>> {
        let mut files = self.files.lock().unwrap();
        let result = if files.contains_key(&request.filename) {
            Err(server::github::ContentError::AlreadyExists(request.filename.clone()).into())
        } else {
            let sha = content_sha(&request.content);
            files.insert(
                request.filename.clone(),
                StoredFile {
                    sha: sha.clone(),
                    raw: request.content.clone(),
                },
            );
            Ok(sha)
        };
        Box::pin(ready(result))
    }

    fn delete_post(
        &self,
        filename: &str,
        sha: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let mut files = self.files.lock().unwrap();
        let result = match files.get(filename) {
            None => Err(server::github::ContentError::NotFound(filename.to_owned()).into()),
            Some(stored) if stored.sha != sha => {
                Err(server::github::ContentError::Conflict(filename.to_owned()).into())
            }
            Some(_) => {
                files.remove(filename);
                Ok(())
            }
        };
        Box::pin(ready(result))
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
    let source: Arc<dyn BlogContentSource> = Arc::new(FixtureSource::new());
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
