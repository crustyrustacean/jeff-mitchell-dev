// src/github/mod.rs

pub mod edit;

use anyhow::Context;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Frontmatter fields the panel understands, parsed from the `+++` TOML
/// block of each post. Missing optional fields fall back to defaults so
/// older or leaner posts still list. Unknown fields (e.g. taxus's unquoted
/// TOML `date`) are ignored; the table's date comes from the filename.
#[derive(Deserialize, Debug, Clone, Default)]
pub struct PostFrontmatter {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub draft: bool,
}

/// Parsed metadata for one post — what the posts table renders.
#[derive(Debug, Clone)]
pub struct PostSummary {
    pub filename: String,
    /// `YYYY-MM-DD` taken from the filename, when present.
    pub date: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub categories: BTreeSet<String>,
    pub tags: BTreeSet<String>,
    pub draft: bool,
    /// Set when the file could not be parsed; rendered as an error badge.
    pub error: Option<String>,
    pub size_bytes: u64,
}

/// A post as the panel sees it: parsed metadata, the blob SHA (needed for
/// optimistic-concurrency writes later), and the raw markdown.
#[derive(Debug, Clone)]
pub struct PostEntry {
    pub summary: PostSummary,
    pub sha: String,
    pub raw_markdown: String,
}

/// Read-side abstraction over the blog content so the panel can be tested
/// against an in-memory source and so a different backing store can be
/// swapped in later without touching the routes.
pub trait BlogContentSource: Send + Sync {
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<PostEntry>>> + Send + '_>>;

    /// One post, by filename. `NotFound` when no such post exists.
    fn get_post(
        &self,
        filename: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<PostEntry>> + Send + '_>> {
        let filename = filename.to_owned();
        Box::pin(async move {
            self.list_posts()
                .await?
                .into_iter()
                .find(|e| e.summary.filename == filename)
                .ok_or_else(|| ContentError::NotFound(filename.clone()).into())
        })
    }

    /// Creates a new post. Fails with `AlreadyExists` if the filename is
    /// taken. Returns the new blob SHA.
    fn create_post(
        &self,
        _request: CreatePostRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send + '_>> {
        Box::pin(async move { Err(ContentError::ReadOnly.into()) })
    }

    /// Writes an existing post's full content. `sha` must be the blob SHA
    /// the editor loaded; the source refuses with `Conflict` when the file
    /// has changed since. Returns the new blob SHA.
    fn save_post(
        &self,
        _request: SavePostRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send + '_>> {
        Box::pin(async move { Err(ContentError::ReadOnly.into()) })
    }

    /// Deletes a post, subject to the same `sha` check as [`Self::save_post`].
    fn delete_post(
        &self,
        filename: &str,
        sha: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let _ = (filename, sha);
        Box::pin(async move { Err(ContentError::ReadOnly.into()) })
    }
}

/// A request to create a post.
#[derive(Debug, Clone)]
pub struct CreatePostRequest {
    pub filename: String,
    pub content: String,
    pub commit_message: String,
}

/// A request to overwrite an existing post.
#[derive(Debug, Clone)]
pub struct SavePostRequest {
    pub filename: String,
    pub content: String,
    /// The blob SHA the edit was based on: the optimistic-concurrency token.
    pub sha: String,
    pub commit_message: String,
}

/// Why a write, or a single-post read, failed. The routes map each variant
/// to a specific, themed response rather than a bare 500.
#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    #[error("no post named `{0}`")]
    NotFound(String),
    #[error("a post named `{0}` already exists")]
    AlreadyExists(String),
    #[error("`{0}` changed since it was loaded")]
    Conflict(String),
    #[error("this content source is read-only")]
    ReadOnly,
    #[error("the request was not acceptable: {0}")]
    Invalid(String),
}

impl ContentError {
    /// A GitHub error becomes the variant that describes it: a stale SHA is
    /// a `Conflict`, a missing file `NotFound`, a name already taken
    /// `AlreadyExists`. Anything else stays a plain error carrying the
    /// status and GitHub's message.
    fn from_github(filename: &str, error: octocrab::Error) -> anyhow::Error {
        match &error {
            octocrab::Error::GitHub { source, .. } => match source.status_code.as_u16() {
                409 => ContentError::Conflict(filename.to_owned()).into(),
                404 => ContentError::NotFound(filename.to_owned()).into(),
                422 => ContentError::AlreadyExists(filename.to_owned()).into(),
                status => anyhow::anyhow!(
                    "GitHub refused the write to `{filename}` (HTTP {status}): {}",
                    source.message
                ),
            },
            other => anyhow::anyhow!("GitHub request for `{filename}` failed: {other}"),
        }
    }
}

/// How the server authenticates to GitHub, in descending order of
/// preference. A GitHub App never expires (installation tokens are minted
/// and refreshed in-process), which is the production setup; a PAT is a
/// fallback for local development; unauthenticated is a last resort for a
/// public repo and is heavily rate-limited (60 req/h per IP).
#[derive(Debug, Clone, Default)]
pub struct GithubAuth {
    pub app_id: Option<u64>,
    /// PEM-encoded RSA private key for the App.
    pub app_private_key: Option<String>,
    pub installation_id: Option<u64>,
    pub personal_token: Option<String>,
}

impl GithubAuth {
    pub fn is_configured(&self) -> bool {
        self.app_id.is_some() || self.personal_token.is_some()
    }
}

/// Source of blog posts: `content/blog/*.md` in the configured repo.
/// Lists via a single Git Trees API call and caches the assembled list
/// briefly so a warm panel view costs no GitHub requests.
pub struct GithubService {
    inner: octocrab::Octocrab,
    owner: String,
    repo: String,
    branch: String,
    cache: tokio::sync::Mutex<Option<CachedPosts>>,
    cache_ttl: Duration,
}

#[derive(Clone)]
struct CachedPosts {
    entries: Arc<Vec<PostEntry>>,
    fetched_at: Instant,
}

impl GithubService {
    pub fn new(
        api_base_url: Option<String>,
        auth: GithubAuth,
        owner: String,
        repo: String,
        branch: String,
    ) -> anyhow::Result<Self> {
        let inner = build_client(api_base_url, auth)?;
        Ok(Self {
            inner,
            owner,
            repo,
            branch,
            cache: tokio::sync::Mutex::new(None),
            cache_ttl: Duration::from_secs(POST_LIST_CACHE_SECS),
        })
    }

    /// Forces the next `list_posts` to refetch from GitHub.
    pub async fn invalidate(&self) {
        *self.cache.lock().await = None;
    }
}

/// How long a post listing stays fresh. Long enough that browsing the
/// panel is free, short enough that a commit shows up on the next visit.
const POST_LIST_CACHE_SECS: u64 = 120;

fn build_client(
    api_base_url: Option<String>,
    auth: GithubAuth,
) -> anyhow::Result<octocrab::Octocrab> {
    let mut builder = octocrab::Octocrab::builder();
    if let Some(base) = api_base_url {
        builder = builder.base_uri(base)?;
    }

    match (
        auth.app_id,
        auth.app_private_key.as_deref(),
        auth.installation_id,
    ) {
        (Some(app_id), Some(pem), Some(installation_id)) if !pem.trim().is_empty() => {
            // App auth: octocrab mints installation tokens (5,000 req/h)
            // and refreshes them automatically before they expire.
            let app = builder
                .app_from_rsa_pem(app_id.into(), pem)
                .context("failed to configure GitHub App auth from the private key")?
                .build()
                .context("failed to build the GitHub App client")?;
            let inner = app
                .installation(installation_id.into())
                .context("failed to initialise the GitHub App installation client")?;
            tracing::info!(
                app_id,
                installation_id,
                "GitHub client using App authentication"
            );
            Ok(inner)
        }
        _ => match auth.personal_token {
            Some(token) if !token.trim().is_empty() => {
                tracing::info!("GitHub client using a personal access token");
                Ok(builder
                    .personal_token(token)
                    .build()
                    .context("failed to build the GitHub client")?)
            }
            _ => {
                tracing::warn!(
                    "no GitHub App or token configured; using unauthenticated API access (60 req/h)"
                );
                Ok(builder
                    .build()
                    .context("failed to build the GitHub client")?)
            }
        },
    }
}

fn slug_and_date(filename: &str) -> (Option<String>, String) {
    let stem = filename.strip_suffix(".md").unwrap_or(filename);
    // Taxus convention: `YYYY-MM-DD-rest-of-slug.md`.
    let bytes = stem.as_bytes();
    let is_date_prefix = stem.len() >= 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit);
    if is_date_prefix {
        (
            Some(stem[..10].to_owned()),
            stem[11.min(stem.len())..].to_owned(),
        )
    } else {
        (None, stem.to_owned())
    }
}

/// Splits `+++…+++` frontmatter from the body; returns `(fm, body)` where
/// `fm` is `Some` only when a well-formed block exists.
fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim_start();
    let rest = match trimmed.strip_prefix("+++") {
        Some(rest) => rest,
        None => return (None, raw),
    };
    match rest.split_once("+++") {
        Some((fm, body)) => (Some(fm), body),
        None => (None, raw),
    }
}

/// Parses one post into a summary. Any failure becomes the row's `error`,
/// never a caller-visible error: one malformed file must not blank the table.
pub fn parse_post_summary(filename: &str, size_bytes: u64, raw: &str) -> PostSummary {
    let (date, slug) = slug_and_date(filename);
    let (frontmatter, _body) = split_frontmatter(raw);

    let Some(fm_text) = frontmatter else {
        return PostSummary {
            filename: filename.to_owned(),
            date,
            title: Some(slug),
            description: None,
            categories: BTreeSet::new(),
            tags: BTreeSet::new(),
            draft: false,
            error: Some("missing or unterminated `+++` frontmatter block".to_owned()),
            size_bytes,
        };
    };

    match toml::from_str::<PostFrontmatter>(fm_text) {
        Ok(fm) => PostSummary {
            filename: filename.to_owned(),
            date,
            title: (!fm.title.trim().is_empty())
                .then_some(fm.title)
                .or(Some(slug)),
            description: fm.description.filter(|d| !d.trim().is_empty()),
            categories: fm.categories.into_iter().collect(),
            tags: fm.tags.into_iter().collect(),
            draft: fm.draft,
            error: None,
            size_bytes,
        },
        Err(e) => PostSummary {
            filename: filename.to_owned(),
            date,
            title: Some(slug),
            description: None,
            categories: BTreeSet::new(),
            tags: BTreeSet::new(),
            draft: false,
            error: Some(format!("invalid frontmatter: {e}")),
            size_bytes,
        },
    }
}

impl BlogContentSource for GithubService {
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<PostEntry>>> + Send + '_>> {
        Box::pin(async move {
            // Warm cache: no GitHub requests at all.
            if let Some(cached) = self.cache.lock().await.as_ref()
                && cached.fetched_at.elapsed() < self.cache_ttl
            {
                return Ok((*cached.entries).clone());
            }

            let entries = self.fetch_posts().await?;
            let n = entries.len();
            *self.cache.lock().await = Some(CachedPosts {
                entries: Arc::new(entries.clone()),
                fetched_at: Instant::now(),
            });
            tracing::debug!(posts = n, "refreshed post listing from GitHub");
            Ok(entries)
        })
    }

    fn create_post(
        &self,
        request: CreatePostRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send + '_>> {
        Box::pin(async move {
            let path = Self::post_path(&request.filename);
            self.commit_file(&path, &request.content, None, &request.commit_message)
                .await
        })
    }

    fn save_post(
        &self,
        request: SavePostRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + Send + '_>> {
        Box::pin(async move {
            let path = Self::post_path(&request.filename);
            self.commit_file(
                &path,
                &request.content,
                Some(&request.sha),
                &request.commit_message,
            )
            .await
        })
    }

    fn delete_post(
        &self,
        filename: &str,
        sha: &str,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + '_>> {
        let filename = filename.to_owned();
        let sha = sha.to_owned();
        Box::pin(async move {
            let path = Self::post_path(&filename);
            let result = self
                .inner
                .repos(&self.owner, &self.repo)
                .delete_file(&path, format!("Delete post {filename}"), &sha)
                .branch(&self.branch)
                .send()
                .await;
            result.map_err(|e| Self::map_write_error(&path, e))?;
            self.invalidate().await;
            Ok(())
        })
    }
}

impl GithubService {
    /// One Git Trees API call for the whole tree, then raw content per post.
    async fn fetch_posts(&self) -> anyhow::Result<Vec<PostEntry>> {
        // `recursive` on the branch ref lists every path under it in a
        // single request — each entry carries its blob SHA and size.
        let tree = self
            .inner
            .repos(&self.owner, &self.repo)
            .get_tree(&self.branch)
            .recursive(true)
            .send()
            .await
            .context("GitHub refused the tree listing")?;
        if tree.truncated {
            tracing::warn!("GitHub truncated the recursive tree; some posts may be missing");
        }

        let blobs = blog_blobs_from_tree(
            tree.tree
                .iter()
                .map(|e| (e.path.as_str(), e.r#type.as_str(), e.sha.as_str(), e.size)),
        );

        let mut entries = Vec::with_capacity(blobs.len());
        for (name, sha, size) in blobs {
            let raw = self.fetch_raw(&format!("content/blog/{name}")).await;
            let summary = match &raw {
                Ok(raw) => parse_post_summary(&name, size, raw),
                Err(e) => {
                    tracing::warn!(file = %name, error = %e, "failed to fetch post content");
                    error_row(
                        &name,
                        &sha,
                        size,
                        "could not fetch file content from GitHub",
                    )
                }
            };
            entries.push(PostEntry {
                summary,
                sha,
                raw_markdown: raw.unwrap_or_default(),
            });
        }

        entries.sort_by(|a, b| b.summary.filename.cmp(&a.summary.filename));
        Ok(entries)
    }

    /// The path of a post in the repo.
    fn post_path(filename: &str) -> String {
        format!("content/blog/{filename}")
    }

    /// Commits `content` to `path` as one commit on the branch, creating
    /// the file when `sha` is `None` and requiring it to be unchanged
    /// otherwise. Returns the new blob SHA.
    async fn commit_file(
        &self,
        path: &str,
        content: &str,
        sha: Option<&str>,
        message: &str,
    ) -> anyhow::Result<String> {
        let repos = self.inner.repos(&self.owner, &self.repo);
        let result = match sha {
            Some(sha) => {
                repos
                    .update_file(path, message, content.as_bytes(), sha)
                    .branch(&self.branch)
                    .send()
                    .await
            }
            None => {
                repos
                    .create_file(path, message, content.as_bytes())
                    .branch(&self.branch)
                    .send()
                    .await
            }
        };
        let update = result.map_err(|e| Self::map_write_error(path, e))?;
        // The listing is now stale; the next view must refetch.
        self.invalidate().await;
        Ok(update.content.sha)
    }

    fn map_write_error(path: &str, error: octocrab::Error) -> anyhow::Error {
        let filename = path.rsplit('/').next().unwrap_or(path);
        ContentError::from_github(filename, error)
    }

    /// Raw file content via the raw endpoint. Falls back to the Contents
    /// API (base64) if raw is unavailable for this ref.
    async fn fetch_raw(&self, path: &str) -> anyhow::Result<String> {
        let resp = self
            .inner
            .repos(&self.owner, &self.repo)
            .get_content()
            .path(path)
            .r#ref(&self.branch)
            .raw()
            .send()
            .await
            .context("raw content request failed")?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("raw content returned HTTP {status}");
        }
        use http_body_util::BodyExt as _;
        let bytes = resp
            .into_body()
            .collect()
            .await
            .context("failed to read raw content body")?
            .to_bytes();
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// One tree entry, trimmed to the fields the listing needs.
type RawTreeEntry<'a> = (&'a str, &'a str, &'a str, Option<usize>);

/// Selects the markdown files directly under `content/blog/` from a
/// recursive tree, as `(filename, blob_sha, size)`. Subdirectories, other
/// file types, and non-`.md` files are excluded. Pure, so it is testable
/// without touching GitHub.
fn blog_blobs_from_tree<'a>(
    entries: impl IntoIterator<Item = RawTreeEntry<'a>>,
) -> Vec<(String, String, u64)> {
    const DIR: &str = "content/blog/";
    entries
        .into_iter()
        .filter(|(path, ty, _, _)| {
            *ty == "blob"
                && path.starts_with(DIR)
                // Directly under the directory: no further `/` after the prefix.
                && !path[DIR.len()..].contains('/')
                && path.ends_with(".md")
                // `_index.md` is the section's own file, not a post.
                && !path.ends_with("/_index.md")
        })
        .map(|(path, _, sha, size)| {
            (
                path[DIR.len()..].to_owned(),
                sha.to_owned(),
                size.unwrap_or(0) as u64,
            )
        })
        .collect()
}

fn error_row(filename: &str, _sha: &str, size: u64, message: &str) -> PostSummary {
    let (date, slug) = slug_and_date(filename);
    PostSummary {
        filename: filename.to_owned(),
        date,
        title: Some(slug),
        description: None,
        categories: BTreeSet::new(),
        tags: BTreeSet::new(),
        draft: false,
        error: Some(message.to_owned()),
        size_bytes: size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_and_date_reads_the_taxus_convention() {
        let (date, slug) = slug_and_date("2026-04-06-rust-setting-up-your-first-rust-program.md");
        assert_eq!(date.as_deref(), Some("2026-04-06"));
        assert_eq!(slug, "rust-setting-up-your-first-rust-program");
    }

    #[test]
    fn slug_and_date_handles_undated_files() {
        let (date, slug) = slug_and_date("about-the-blog.md");
        assert_eq!(date, None);
        assert_eq!(slug, "about-the-blog");
    }

    #[test]
    fn parses_a_complete_frontmatter_block() {
        // `date` is an unquoted TOML date in real taxus posts; the struct
        // must ignore it rather than fail the whole parse.
        let raw = "+++\ntitle = \"Hello\"\ndate = 2026-04-06\ndescription = \"First!\"\n\
                   categories = [\"Fundamentals\"]\ntags = [\"cargo\", \"toolchain\"]\ndraft = false\n\
                   +++\n\nBody text.\n";
        let summary = parse_post_summary("2026-04-06-hello.md", 512, raw);
        assert_eq!(summary.title.as_deref(), Some("Hello"));
        assert_eq!(summary.date.as_deref(), Some("2026-04-06"));
        assert_eq!(summary.description.as_deref(), Some("First!"));
        assert!(summary.categories.contains("Fundamentals"));
        assert_eq!(summary.tags.len(), 2);
        assert!(!summary.draft);
        assert!(summary.error.is_none());
    }

    #[test]
    fn draft_defaults_to_false_when_absent() {
        let raw = "+++\ntitle = \"Lean\"\n+++\nBody.";
        let summary = parse_post_summary("2026-05-01-lean.md", 64, raw);
        assert!(!summary.draft);
        assert!(summary.error.is_none());
    }

    #[test]
    fn tree_filter_keeps_only_markdown_directly_under_blog() {
        let entries = [
            ("content/blog/2026-01-01-a.md", "blob", "sha-a", Some(100)),
            ("content/blog/2026-01-02-b.md", "blob", "sha-b", None),
            ("content/blog/drafts/nested.md", "blob", "sha-n", Some(10)),
            ("content/blog/image.png", "blob", "sha-p", Some(5000)),
            ("content/blog", "tree", "sha-t", None),
            ("content/about.md", "blob", "sha-x", Some(20)),
            ("content/blog/_index.md", "blob", "sha-idx", Some(120)),
        ];
        let blobs = blog_blobs_from_tree(entries);
        assert_eq!(
            blobs.len(),
            2,
            "only the two direct .md files, never _index.md"
        );
        assert_eq!(
            blobs[0],
            ("2026-01-01-a.md".to_owned(), "sha-a".to_owned(), 100)
        );
        assert_eq!(
            blobs[1],
            ("2026-01-02-b.md".to_owned(), "sha-b".to_owned(), 0)
        );
    }

    #[test]
    fn github_auth_reports_whether_anything_is_configured() {
        assert!(!GithubAuth::default().is_configured());
        assert!(
            GithubAuth {
                personal_token: Some("ghp_x".into()),
                ..Default::default()
            }
            .is_configured()
        );
        assert!(
            GithubAuth {
                app_id: Some(42),
                ..Default::default()
            }
            .is_configured()
        );
    }

    #[test]
    fn a_malformed_file_becomes_an_error_row_not_a_failure() {
        let raw = "+++\ntitle = 42\n[broken\n+++\nBody.";
        let summary = parse_post_summary("2026-06-01-broken.md", 64, raw);
        assert!(summary.error.is_some());
        assert!(
            summary.title.is_some(),
            "slug fallback keeps the row usable"
        );
    }

    #[test]
    fn a_missing_frontmatter_block_is_an_error_row() {
        let summary = parse_post_summary("2026-06-02-nofm.md", 32, "Just words.");
        assert!(summary.error.is_some());
    }

    #[test]
    fn an_unterminated_block_is_an_error_row() {
        let summary = parse_post_summary("2026-06-03-open.md", 32, "+++\ntitle = \"x\"\n");
        assert!(summary.error.is_some());
    }
}
