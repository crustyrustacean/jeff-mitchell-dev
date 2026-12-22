// tests/api/helpers.rs

// dependencies
use server::configuration::{Settings, get_configuration};
use server::startup::Application;
use server::telemetry::{get_subscriber, init_subscriber};
use server::template::{TemplateRenderer, tera::TeraRenderer};
use std::future::{Future, ready};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

// Ensure that the `tracing` stack is only initialised once.
static TRACING: LazyLock<()> = LazyLock::new(|| {
    let default_filter_level = "info".to_string();
    let subscriber_name = "test".to_string();
    if std::env::var("TEST_LOG").is_ok() {
        let subscriber = get_subscriber(subscriber_name, default_filter_level, std::io::stdout);
        init_subscriber(subscriber);
    } else {
        let subscriber = get_subscriber(subscriber_name, default_filter_level, std::io::sink);
        init_subscriber(subscriber);
    };
});

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        let id = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("server-test-{prefix}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("Failed to create temp directory.");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub struct TestApp {
    pub address: String,
    #[allow(dead_code)]
    pub port: u16,
    pub(crate) api_client: reqwest::Client,
}

impl TestApp {
    pub async fn get(&self, path: &str) -> reqwest::Response {
        self.api_client
            .get(format!("{}{path}", self.address))
            .send()
            .await
            .expect("Failed to execute request.")
    }

    /// `GET` with an explicit `Accept` header. The admin error handler only
    /// rewrites HTML-navigation requests, so tests for it must ask for HTML
    /// the way a browser does (reqwest's default sends no `Accept`... which
    /// the handler also treats as "anything", i.e. HTML).
    pub async fn get_with_accept(&self, path: &str, accept: &str) -> reqwest::Response {
        self.api_client
            .get(format!("{}{path}", self.address))
            .header(reqwest::header::ACCEPT, accept)
            .send()
            .await
            .expect("Failed to execute request.")
    }
}

pub async fn spawn_app() -> TestApp {
    let configuration = test_configuration();
    let template_renderer: Arc<dyn TemplateRenderer> = Arc::new(
        TeraRenderer::new(&configuration.application.templates_glob)
            .expect("Failed to build the template renderer."),
    );
    spawn_app_with(configuration, template_renderer).await
}

pub async fn spawn_app_with_renderer(template_renderer: Arc<dyn TemplateRenderer>) -> TestApp {
    spawn_app_with(test_configuration(), template_renderer).await
}

pub async fn spawn_app_with_static_dir(static_dir: impl Into<String>) -> TestApp {
    let mut configuration = test_configuration();
    configuration.application.static_dir = static_dir.into();
    let template_renderer: Arc<dyn TemplateRenderer> = Arc::new(
        TeraRenderer::new(&configuration.application.templates_glob)
            .expect("Failed to build the template renderer."),
    );
    spawn_app_with(configuration, template_renderer).await
}

pub async fn spawn_app_with_auth() -> TestApp {
    let configuration = test_configuration_with_password();
    let template_renderer: Arc<dyn TemplateRenderer> = Arc::new(
        TeraRenderer::new(&configuration.application.templates_glob)
            .expect("Failed to build the template renderer."),
    );
    spawn_app_with(configuration, template_renderer).await
}

pub async fn spawn_app_rate_limited() -> TestApp {
    let configuration = test_configuration_rate_limited();
    let template_renderer: Arc<dyn TemplateRenderer> = Arc::new(
        TeraRenderer::new(&configuration.application.templates_glob)
            .expect("Failed to build the template renderer."),
    );
    spawn_app_with(configuration, template_renderer).await
}

pub async fn spawn_app_with_content(source: Arc<dyn server::github::BlogContentSource>) -> TestApp {
    let configuration = test_configuration_with_password();
    let template_renderer: Arc<dyn TemplateRenderer> = Arc::new(
        TeraRenderer::new(&configuration.application.templates_glob)
            .expect("Failed to build the template renderer."),
    );
    spawn_app_with_content_and_renderer(configuration, template_renderer, source).await
}

/// In-memory `BlogContentSource` for tests: canned posts, optional failure.
pub struct TestContentSource {
    pub posts: Vec<server::github::PostEntry>,
    pub fail: bool,
}

impl server::github::BlogContentSource for TestContentSource {
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<server::github::PostEntry>>> + Send + '_>>
    {
        if self.fail {
            Box::pin(ready(Err(anyhow::anyhow!("content source exploded"))))
        } else {
            Box::pin(ready(Ok(self.posts.clone())))
        }
    }
}

/// A writable in-memory content source: parses real frontmatter, hands out
/// blob SHAs, refuses a save whose SHA is stale (like GitHub's 409), and
/// records every commit so tests can assert on exactly what was written.
pub struct InMemoryContent {
    pub(crate) files: std::sync::Mutex<std::collections::BTreeMap<String, StoredFile>>,
    pub commits: std::sync::Mutex<Vec<String>>,
}

#[derive(Clone)]
pub struct StoredFile {
    pub sha: String,
    pub raw: String,
}

impl InMemoryContent {
    /// Seed a source with `(filename, raw markdown)` pairs. SHAs are
    /// deterministic from the content so tests can reference them.
    pub fn new(files: &[(&str, &str)]) -> Arc<Self> {
        let files = files
            .iter()
            .map(|(name, raw)| {
                let sha = server::github::edit::split_post(raw)
                    .map(|_| content_sha(raw))
                    .unwrap_or_else(|| content_sha(raw));
                (
                    (*name).to_owned(),
                    StoredFile {
                        sha,
                        raw: (*raw).to_owned(),
                    },
                )
            })
            .collect();
        Arc::new(Self {
            files: std::sync::Mutex::new(files),
            commits: std::sync::Mutex::new(Vec::new()),
        })
    }

    /// The current content of a file, for assertions.
    pub fn get(&self, filename: &str) -> Option<String> {
        self.files
            .lock()
            .unwrap()
            .get(filename)
            .map(|f| f.raw.clone())
    }

    /// The commit messages received, in order.
    pub fn commit_messages(&self) -> Vec<String> {
        self.commits.lock().unwrap().clone()
    }

    fn with_entry(
        &self,
        filename: &str,
    ) -> Result<(StoredFile, server::github::PostEntry), server::github::ContentError> {
        let files = self.files.lock().unwrap();
        let stored = files
            .get(filename)
            .cloned()
            .ok_or_else(|| server::github::ContentError::NotFound(filename.to_owned()))?;
        let summary =
            server::github::parse_post_summary(filename, stored.raw.len() as u64, &stored.raw);
        let entry = server::github::PostEntry {
            summary,
            sha: stored.sha.clone(),
            raw_markdown: stored.raw.clone(),
        };
        Ok((stored, entry))
    }
}

/// A stable stand-in for a Git blob SHA.
pub fn content_sha(raw: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut h);
    format!("{:040x}", h.finish())
}

impl server::github::BlogContentSource for InMemoryContent {
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<server::github::PostEntry>>> + Send + '_>>
    {
        let files = self.files.lock().unwrap();
        let mut entries: Vec<server::github::PostEntry> = files
            .iter()
            .filter(|(name, _)| server::github::edit::is_post_filename(name))
            .map(|(name, stored)| server::github::PostEntry {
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
        Box::pin(ready(Ok(entries)))
    }

    fn get_post(
        &self,
        filename: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<server::github::PostEntry>> + Send + '_>> {
        let result = self
            .with_entry(filename)
            .map(|(_, entry)| entry)
            .map_err(Into::into);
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
                let new_sha = content_sha(&request.content);
                stored.sha = new_sha.clone();
                stored.raw = request.content.clone();
                self.commits
                    .lock()
                    .unwrap()
                    .push(request.commit_message.clone());
                Ok(new_sha)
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
            self.commits
                .lock()
                .unwrap()
                .push(request.commit_message.clone());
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
                self.commits
                    .lock()
                    .unwrap()
                    .push(format!("Delete post {filename}"));
                Ok(())
            }
        };
        Box::pin(ready(result))
    }
}

impl TestApp {
    /// POSTs login credentials and stores the returned session cookie on
    /// the test client, authenticating subsequent requests.
    pub async fn login(&self, password: &str) -> reqwest::Response {
        self.api_client
            .post(format!("{}/admin/login", self.address))
            .form(&[("password", password)])
            .send()
            .await
            .expect("Failed to execute login request.")
    }

    pub async fn post(&self, path: &str) -> reqwest::Response {
        self.api_client
            .post(format!("{}{path}", self.address))
            .send()
            .await
            .expect("Failed to execute request.")
    }
}

fn test_configuration() -> Settings {
    let mut c = get_configuration().expect("Failed to read configuration.");
    c.application.port = 0;
    // Tests log in over plain http on loopback; the Secure cookie attribute
    // would stop reqwest from round-tripping the session cookie.
    c.auth.cookie_secure = false;
    // Tight limiter settings are irrelevant to most tests; login tests
    // override the whole auth block via `test_configuration_with`.
    c
}

/// Configuration with a known password, fresh rate limiter, and — for the
/// rate-limit test — a deterministic limiter: burst 0 and a near-zero rate
/// mean only the FIRST attempt ever passes, whatever argon2's speed.
pub fn test_configuration_with_password() -> Settings {
    let mut c = test_configuration();
    c.auth.password_hash = TEST_PASSWORD_HASH.into();
    c
}

pub fn test_configuration_rate_limited() -> Settings {
    let mut c = test_configuration_with_password();
    c.auth.login_rate_per_sec = 0.001;
    c.auth.login_burst = 0.0;
    c
}

pub const TEST_PASSWORD: &str = "correct-horse-battery-staple";
// PHC string for TEST_PASSWORD at argon2id defaults (m=65536,t=3,p=4).
pub const TEST_PASSWORD_HASH: &str = "$argon2id$v=19$m=65536,t=3,p=4$rpXwZDz1bcFIEE3Gl0h1NA$p+mWMvnec8W50bHgscgrKv3pavLjdTw28lDX6G18YDY";

async fn spawn_app_with(
    configuration: Settings,
    template_renderer: Arc<dyn TemplateRenderer>,
) -> TestApp {
    // Default content source: an empty in-memory fake. Tests that exercise
    // the posts table override it via `spawn_app_with_content`; GitHub is
    // never contacted from tests.
    let source: Arc<dyn server::github::BlogContentSource> = Arc::new(TestContentSource {
        posts: Vec::new(),
        fail: false,
    });
    spawn_app_with_content_and_renderer(configuration, template_renderer, source).await
}

async fn spawn_app_with_content_and_renderer(
    configuration: Settings,
    template_renderer: Arc<dyn TemplateRenderer>,
    source: Arc<dyn server::github::BlogContentSource>,
) -> TestApp {
    LazyLock::force(&TRACING);

    let github = actix_web::web::Data::new(source);

    let application = Application::build_with(configuration, template_renderer, github)
        .await
        .expect("Failed to build application.");
    let application_port = application.port();
    drop(tokio::spawn(application.run_until_stopped()));

    let address = format!("http://localhost:{}", application_port);
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // Retain the session cookie issued by /admin/login so tests can
        // make authenticated requests after logging in.
        .cookie_store(true)
        // Behave like a browser on the happy path: every request carries a
        // same-origin `Origin`, which the CSRF check on state-changing
        // requests requires. Tests that exercise the refusal build their
        // own client via `cross_site_post`.
        .default_headers(reqwest::header::HeaderMap::from_iter([
            (reqwest::header::ORIGIN, address.parse().unwrap()),
            (
                reqwest::header::HeaderName::from_static("sec-fetch-site"),
                "same-origin".parse().unwrap(),
            ),
        ]))
        .build()
        .unwrap();

    TestApp {
        address: address.clone(),
        port: application_port,
        api_client: client,
    }
}

/// A `POST` to `path` that a browser on another site would send: it carries
/// the test client's session cookie, but an `Origin` and `Sec-Fetch-Site`
/// naming the attacker. Used to prove the CSRF refusal is what stops it,
/// not a missing session. Headers are per-request so they override the
/// client's same-origin defaults.
pub fn cross_site_post(app: &TestApp, path: &str, origin: &str) -> reqwest::RequestBuilder {
    app.api_client
        .post(format!("{}{}", app.address, path))
        .header(reqwest::header::ORIGIN, origin)
        .header("sec-fetch-site", "cross-site")
}

/// Sends a [`cross_site_post`] with no body.
pub async fn send_cross_site_post(app: &TestApp, path: &str, origin: &str) -> reqwest::Response {
    cross_site_post(app, path, origin)
        .send()
        .await
        .expect("Failed to execute request.")
}
