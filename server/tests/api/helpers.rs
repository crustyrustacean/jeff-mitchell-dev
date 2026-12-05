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

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // Retain the session cookie issued by /admin/login so tests can
        // make authenticated requests after logging in.
        .cookie_store(true)
        .build()
        .unwrap();

    TestApp {
        address: format!("http://localhost:{}", application_port),
        port: application_port,
        api_client: client,
    }
}
