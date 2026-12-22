// src/startup.rs

// dependencies
use crate::auth::limiter::LoginRateLimiter;
use crate::auth::middleware::{RequireAdmin, RequireSameOrigin};
use crate::auth::routes::{get_login_page, post_login, post_logout};
use crate::auth::session::{Argon2Verifier, PasswordVerifier};
use crate::configuration::Settings;
use crate::github::{BlogContentSource, GithubService};
use crate::routes::{api, frontend};
use crate::template::TemplateRenderer;
use actix_files::Files;
use actix_session::storage::CookieSessionStore;
use actix_session::{SessionMiddleware, config::PersistentSession};
use actix_web::cookie::{Key, SameSite};
use actix_web::dev::Server;
use actix_web::{App, HttpResponse, HttpServer, web, web::Data};
use base64::Engine as _;
use std::net::TcpListener;
use std::sync::Arc;
use tracing_actix_web::TracingLogger;

pub struct Application {
    port: u16,
    server: Server,
}

impl Application {
    pub async fn build(
        configuration: Settings,
        template_renderer: Arc<dyn TemplateRenderer>,
    ) -> Result<Self, anyhow::Error> {
        let github: Arc<dyn BlogContentSource> = Arc::new(GithubService::new(
            None,
            configuration.github.auth(),
            configuration.github.owner.clone(),
            configuration.github.repo.clone(),
            configuration.github.branch.clone(),
        )?);
        Self::build_with(configuration, template_renderer, Data::new(github)).await
    }

    /// Dependency-injected variant used by the test harness to supply a
    /// canned `BlogContentSource`.
    pub async fn build_with(
        configuration: Settings,
        template_renderer: Arc<dyn TemplateRenderer>,
        github: Data<Arc<dyn BlogContentSource>>,
    ) -> Result<Self, anyhow::Error> {
        let address = format!(
            "{}:{}",
            configuration.application.host, configuration.application.port
        );
        let listener = TcpListener::bind(address)?;
        let port = listener.local_addr()?.port();
        let server = run(listener, template_renderer, configuration, github).await?;
        Ok(Self { port, server })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub async fn run_until_stopped(self) -> Result<(), std::io::Error> {
        self.server.await
    }
}

fn session_key_from_base64(encoded: &str) -> Result<Key, anyhow::Error> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| anyhow::Error::msg(e.to_string()))
        .and_then(|raw| match raw.len() {
            // ≥64: the cookie-session store derives per-purpose keys and
            // panics on shorter master keys at startup.
            n if n >= 64 => Ok(raw),
            other => Err(anyhow::Error::msg(format!(
                "auth.session_key must decode to at least 64 bytes, got {other}"
            ))),
        })?;
    Ok(Key::from(&raw))
}

async fn run(
    listener: TcpListener,
    template_renderer: Arc<dyn TemplateRenderer>,
    configuration: Settings,
    github: Data<Arc<dyn BlogContentSource>>,
) -> Result<Server, anyhow::Error> {
    let template_renderer = Data::from(template_renderer);

    let key = session_key_from_base64(&configuration.auth.session_key)?;
    let cookie_secure = configuration.auth.cookie_secure;

    let verifier: Arc<dyn PasswordVerifier> = Arc::new(Argon2Verifier::new(
        configuration.auth.password_hash.clone(),
    ));
    let rate_limiter = Data::new(LoginRateLimiter::new(
        configuration.auth.login_rate_per_sec,
        configuration.auth.login_burst,
    )?);

    let server = HttpServer::new(move || {
        App::new()
            .wrap(TracingLogger::default())
            // Errors on /admin routes render the themed error page instead
            // of actix's bare default. Status-based, so it also covers
            // errors actix generates itself (404s, internal errors).
            .wrap(frontend::admin_error_handlers())
            .wrap(
                SessionMiddleware::builder(CookieSessionStore::default(), key.clone())
                    .cookie_name("jmd_admin_session".to_owned())
                    .cookie_secure(cookie_secure)
                    .cookie_http_only(true)
                    .cookie_same_site(SameSite::Lax)
                    .session_lifecycle(PersistentSession::default().session_ttl(
                        actix_web::cookie::time::Duration::seconds(
                            configuration.auth.session_max_age_secs as i64,
                        ),
                    ))
                    .build(),
            )
            .route("/", web::get().to(frontend::get_index_page))
            .service(web::scope("/api/v1").route("/health_check", web::get().to(api::health_check)))
            .service(
                web::scope("/admin")
                    // Runs for login as well as the guarded panel: a cross-site
                    // POST to /admin/login is a login-CSRF attempt, and this
                    // also keeps forged requests out of the rate limiter.
                    .wrap(RequireSameOrigin)
                    .route("/login", web::get().to(get_login_page))
                    .route("/login", web::post().to(post_login))
                    .service(
                        // Guarded: the panel and logout require an admin session.
                        web::scope("")
                            .wrap(RequireAdmin)
                            .route("", web::get().to(frontend::get_admin_page))
                            // Creating: the collection and its /new page.
                            .route("/posts", web::post().to(frontend::post_new_post))
                            .route("/posts/new", web::get().to(frontend::get_new_post))
                            // The one-click draft toggle from the table.
                            .route(
                                "/posts/{filename}/draft",
                                web::post().to(frontend::post_toggle_draft),
                            )
                            // Deleting: a confirm page, then the act.
                            .route(
                                "/posts/{filename}/delete",
                                web::post().to(frontend::post_delete_post),
                            )
                            .route(
                                "/posts/{filename}/delete",
                                web::get().to(frontend::get_delete_post),
                            )
                            .route(
                                "/fragments/posts",
                                web::get().to(frontend::get_posts_fragment),
                            )
                            .route(
                                "/posts/{filename}/edit",
                                web::get().to(frontend::get_edit_post),
                            )
                            .route(
                                "/posts/{filename}",
                                web::post().to(frontend::post_edit_post),
                            )
                            .route("/logout", web::post().to(post_logout))
                            // Unknown /admin/... paths: resolve *inside*
                            // the guarded scope so anonymous visitors are
                            // redirected to login (consistent with the
                            // rest of the panel) and a logged-in admin
                            // gets the themed 404. Without this the app-
                            // level default answers before the guard runs.
                            .default_service(web::to(frontend::not_found_admin)),
                    ),
            )
            .service(
                Files::new("/static", configuration.application.static_dir.clone())
                    .prefer_utf8(true)
                    .default_handler(web::to(HttpResponse::NotFound)),
            )
            .default_service(web::to(frontend::not_found))
            .app_data(template_renderer.clone())
            .app_data(rate_limiter.clone())
            .app_data(Data::from(verifier.clone()))
            .app_data(github.clone())
    })
    .listen(listener)?
    .run();

    Ok(server)
}
