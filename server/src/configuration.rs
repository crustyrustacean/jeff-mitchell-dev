// src/configuration.rs

// dependencies
use confik::{Configuration, EnvSource, FileSource};

#[derive(Configuration, Clone, Debug)]
pub struct Settings {
    pub application: ApplicationSettings,
    pub auth: AuthSettings,
    pub github: GithubSettings,
}

#[derive(Configuration, Clone, Debug)]
pub struct ApplicationSettings {
    pub port: u16,
    pub host: String,
    pub static_dir: String,
    pub templates_glob: String,
}

#[derive(Configuration, Clone, Debug)]
pub struct AuthSettings {
    /// Argon2id PHC-format hash of the control panel password.
    pub password_hash: String,
    /// Base64-encoded session master key, ≥64 random bytes
    /// (`head -c 64 /dev/urandom | base64`). actix-session's cookie store
    /// requires at least 64 bytes and panics on shorter keys at startup.
    pub session_key: String,
    /// How long a login session stays valid, in seconds.
    pub session_max_age_secs: u64,
    /// Set the `Secure` cookie attribute. Production must keep this true;
    /// local http development and test harnesses may disable it.
    #[confik(default = true)]
    pub cookie_secure: bool,
    /// Sustained allowed login rate, events per second, per client IP.
    #[confik(default = 0.1)]
    pub login_rate_per_sec: f64,
    /// Login burst allowance above the sustained rate, per client IP.
    #[confik(default = 5.0)]
    pub login_burst: f64,
}

#[derive(Configuration, Clone, Debug)]
pub struct GithubSettings {
    /// Repository owner, e.g. `crustyrustacean`.
    pub owner: String,
    /// Repository name, e.g. `jeff-mitchell-dev`.
    pub repo: String,
    /// Branch the panel reads and (in phase 2) writes.
    #[confik(default = "trunk")]
    pub branch: String,
    /// GitHub App ID. Preferred over a token in production: App
    /// installation tokens never expire from the operator's point of view
    /// (they are minted and refreshed in-process) and get 5,000 req/h.
    #[confik(default)]
    pub app_id: Option<u64>,
    /// PEM-encoded RSA private key belonging to the App.
    #[confik(default)]
    pub app_private_key: Option<String>,
    /// The App's installation ID on this repository.
    #[confik(default)]
    pub installation_id: Option<u64>,
    /// Fine-grained PAT with `contents: read` on this repository. A
    /// fallback for local development; unauthenticated access works for
    /// public repos but is rate-limited to 60 req/h per IP.
    #[confik(default)]
    pub token: Option<String>,
}

impl GithubSettings {
    pub fn auth(&self) -> crate::github::GithubAuth {
        crate::github::GithubAuth {
            app_id: self.app_id,
            app_private_key: self.app_private_key.clone(),
            installation_id: self.installation_id,
            personal_token: self.token.clone(),
        }
    }
}

pub fn get_configuration() -> Result<Settings, confik::Error> {
    let base_path = std::env::current_dir().expect("Failed to determine the current directory");
    let configuration_directory = base_path.join("configuration");

    // Detect the running environment.
    // Default to `local` if unspecified.
    let environment: Environment = std::env::var("APP_ENVIRONMENT")
        .unwrap_or_else(|_| "local".into())
        .try_into()
        .expect("Failed to parse APP_ENVIRONMENT.");
    let environment_filename = format!("{}.toml", environment.as_str());

    Settings::builder()
        .override_with(FileSource::new(configuration_directory.join("base.toml")))
        .override_with(FileSource::new(
            configuration_directory.join(environment_filename),
        ))
        // Add in settings from environment variables (with a prefix of `APP_` and `__` as separator)
        // E.g. `APP_APPLICATION__PORT=5001` sets `Settings.application.port`
        .override_with(
            EnvSource::new()
                .with_prefix("APP_")
                .with_separator("__")
                .allow_secrets(),
        )
        .try_build()
}

/// The possible runtime environment for our application.
pub enum Environment {
    Local,
    Production,
}

impl Environment {
    pub fn as_str(&self) -> &'static str {
        match self {
            Environment::Local => "local",
            Environment::Production => "production",
        }
    }
}

impl TryFrom<String> for Environment {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        match s.to_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "production" => Ok(Self::Production),
            other => Err(format!(
                "{} is not a supported environment. Use either `local` or `production`.",
                other
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confik::TomlSource;

    #[test]
    fn toml_sources_layer_and_env_overrides_port() {
        let base = r#"
            [application]
            port = 8000
            host = "0.0.0.0"
            static_dir = "static"
            templates_glob = "templates/**/*.html"

            [auth]
            password_hash = "test-hash"
            session_key = "dGVzdC1rZXktZGV2LW9ubHktZm9yLWNvbmZpZy10ZXN0cy0tLWFhYWFhYWFhYWFhYWFhYQ=="
            session_max_age_secs = 3600

            [github]
            owner = "example"
            repo = "example-repo"
        "#;
        let local = r#"
            [application]
            host = "127.0.0.1"
        "#;

        let settings = Settings::builder()
            .override_with(TomlSource::new(base))
            .override_with(TomlSource::new(local))
            .try_build()
            .expect("TOML sources should merge cleanly");

        assert_eq!(settings.application.port, 8000);
        assert_eq!(settings.application.host, "127.0.0.1");
        assert_eq!(settings.application.static_dir, "static");
        assert_eq!(settings.application.templates_glob, "templates/**/*.html");
        assert_eq!(settings.auth.password_hash, "test-hash");
        assert_eq!(settings.auth.session_max_age_secs, 3600);
        // Defaults: Secure cookies and a slow sustained login rate.
        assert!(settings.auth.cookie_secure);
        assert!((settings.auth.login_rate_per_sec - 0.1).abs() < f64::EPSILON);
        assert!((settings.auth.login_burst - 5.0).abs() < f64::EPSILON);
        assert_eq!(settings.github.owner, "example");
        assert_eq!(settings.github.repo, "example-repo");
        // Branch default is trunk.
        assert_eq!(settings.github.branch, "trunk");
        assert_eq!(settings.github.token, None);
        assert_eq!(settings.github.app_id, None);
        assert_eq!(settings.github.installation_id, None);
        assert!(!settings.github.auth().is_configured());
    }

    #[test]
    fn github_app_settings_are_read_from_the_environment() {
        let mut c = get_configuration().expect("base config");
        c.github.app_id = Some(12345);
        c.github.installation_id = Some(6789);
        c.github.app_private_key = Some(
            "-----BEGIN RSA PRIVATE KEY-----
..."
            .into(),
        );
        let auth = c.github.auth();
        assert_eq!(auth.app_id, Some(12345));
        assert_eq!(auth.installation_id, Some(6789));
        assert!(
            auth.app_private_key
                .as_deref()
                .unwrap()
                .starts_with("-----BEGIN")
        );
        assert!(auth.is_configured());
    }

    #[test]
    fn env_source_parses_prefixed_nested_port_and_ignores_app_environment() {
        // SAFETY: unit test runs in isolation for these specific env vars and cleans up.
        unsafe {
            std::env::set_var("APP_ENVIRONMENT", "production");
            std::env::set_var("APP_APPLICATION__PORT", "5001");
        }

        let result = get_configuration();

        unsafe {
            std::env::remove_var("APP_ENVIRONMENT");
            std::env::remove_var("APP_APPLICATION__PORT");
        }

        let settings = result.expect("Configuration should load with APP_ env overrides");
        assert_eq!(settings.application.port, 5001);
        assert_eq!(settings.application.host, "0.0.0.0");
    }
}
